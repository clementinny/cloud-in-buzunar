//! Monitorul din browser (etapa 5): control, semnalizare WebRTC din partea vizitatorului,
//! asocierea dispozitivelor și înregistrările (redare și ștergere).
//!
//! Aceleași reguli ca app/monitor.py și funcțiile din app/database.py. Rutele dispozitivului
//! (token `Bearer`) sunt în device.rs, iar lista, încărcarea, setările și analiza vorbirii în
//! recordings.rs. Orice caz neobișnuit merge la Python înainte de orice scriere.

use crate::files::{
    Files, User, Wanted, blocking, error, find_user, id, isoformat, open, query_param, refresh, send_file, sha256_hex,
    wanted,
};
use axum::{
    Json,
    body::Body,
    extract::Request,
    http::{HeaderMap, Method, StatusCode},
    response::{IntoResponse, Response},
};
use chrono::{Duration as Span, Utc};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde_json::{Map, Value, json};
use std::{path::PathBuf, sync::Arc};

enum Route {
    Control,
    Answer,
    ViewerHeartbeat,
    Stop(String),
    PairingCode,
    Pair,
    Play(i64),
    Delete(i64),
}

fn parse(method: &Method, path: &str) -> Option<Route> {
    match (method.as_str(), path) {
        ("POST", "/api/monitor/control") => Some(Route::Control),
        ("POST", "/api/monitor/answer") => Some(Route::Answer),
        ("POST", "/api/monitor/viewer/heartbeat") => Some(Route::ViewerHeartbeat),
        ("POST", "/api/monitor/devices/pairing-code") => Some(Route::PairingCode),
        ("POST", "/api/monitor/devices/pair") => Some(Route::Pair),
        ("DELETE", p) => {
            if let Some(rest) = p.strip_prefix("/api/monitor/session/") {
                return (!rest.is_empty() && !rest.contains(['/', '%'])).then(|| Route::Stop(rest.to_owned()));
            }
            Some(Route::Delete(id(p.strip_prefix("/api/monitor/recordings/")?)?))
        }
        ("GET", p) => Some(Route::Play(id(p.strip_prefix("/api/monitor/recordings/")?)?)),
        _ => None,
    }
}

/// `SESSION_ID_PATTERN = ^[A-Za-z0-9_-]{16,128}$`.
fn session_id(value: Option<&Value>) -> Option<String> {
    let Some(Value::String(text)) = value else {
        return None;
    };
    ((16..=128).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'))
        .then(|| text.clone())
}

/// `str.strip()` gol în Python: doar spații albe, inclusiv \x1c–\x1f.
fn py_blank(text: &str) -> bool {
    text.chars().all(|c| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
}

/// `json.dumps(text)` cu `ensure_ascii=True`.
fn py_json_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            ' '..='~' => out.push(c),
            _ => {
                let mut units = [0u16; 2];
                for unit in c.encode_utf16(&mut units) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
        }
    }
    out.push('"');
    out
}

/// `validate_description(value, "answer")`; `Err(mesaj)` ca în Python.
fn answer_description(value: Option<&Value>) -> Result<String, &'static str> {
    let Some(Value::Object(description)) = value else {
        return Err("Invalid WebRTC description");
    };
    if description.get("type") != Some(&Value::String("answer".into())) {
        return Err("WebRTC description must be answer");
    }
    let Some(Value::String(sdp)) = description.get("sdp") else {
        return Err("WebRTC SDP cannot be empty");
    };
    if py_blank(sdp) {
        return Err("WebRTC SDP cannot be empty");
    }
    if sdp.chars().count() > 200_000 {
        return Err("WebRTC SDP is too large");
    }
    Ok(format!("{{\"type\": \"answer\", \"sdp\": {}}}", py_json_string(sdp)))
}

struct Source {
    source_id: String,
    camera_facing: String,
}

/// `get_active_monitor_source()`: șterge sursele tăcute de peste 30 s, apoi ia cea mai nouă.
fn active_source(db: &Connection) -> rusqlite::Result<Option<Source>> {
    let cutoff = isoformat(Utc::now() - Span::seconds(30));
    db.execute("DELETE FROM monitor_sources WHERE last_seen_at < ?1", [&cutoff])?;
    let source = db
        .query_row(
            "SELECT monitor_sources.source_id, monitor_sources.camera_facing
             FROM monitor_sources JOIN users ON users.id = monitor_sources.user_id
             ORDER BY monitor_sources.created_at DESC LIMIT 1",
            [],
            |r| Ok(Source { source_id: r.get(0)?, camera_facing: r.get(1)? }),
        )
        .optional()?;
    if source.is_none() {
        db.execute("DELETE FROM monitor_sessions", [])?;
    }
    Ok(source)
}

fn write_db(files: &Files) -> rusqlite::Result<Connection> {
    let db = open(&files.db, true)?;
    db.pragma_update(None, "foreign_keys", true)?;
    Ok(db)
}

/// Valoare text din mulțimea dată; `Some(None)`: altceva comparabil (400 în Python);
/// `None`: listă sau obiect (TypeError în Python), răspunde Python.
fn choice<'a>(value: Option<&'a Value>, allowed: &[&str]) -> Option<Option<&'a str>> {
    match value {
        Some(Value::Array(_) | Value::Object(_)) => None,
        Some(Value::String(text)) if allowed.contains(&text.as_str()) => Some(Some(text.as_str())),
        _ => Some(None),
    }
}

fn control(files: &Files, payload: &Map<String, Value>) -> Option<Response> {
    // Listă sau obiect: `TypeError` în Python, deci 500.
    let Some(state) = (match choice(payload.get("state"), &["armed", "live"]) {
        Some(found) => found,
        None => return Some(crate::fallback::server_error()),
    }) else {
        return Some(error(StatusCode::BAD_REQUEST, "Invalid desired state"));
    };
    let camera = match payload.get("camera_facing") {
        None | Some(Value::Null) => None,
        value => match choice(value, &["environment", "user"]).unwrap_or(Some("\u{0}")) {
            Some("\u{0}") => return Some(crate::fallback::server_error()),
            Some(camera) => Some(camera.to_owned()),
            None => return Some(error(StatusCode::BAD_REQUEST, "Invalid camera selection")),
        },
    };
    let speaker_only = match payload.get("speaker_only") {
        None => false,
        Some(Value::Bool(flag)) if !*flag || state == "live" => *flag,
        _ => return Some(error(StatusCode::BAD_REQUEST, "Invalid speaker mode")),
    };
    let mut db = write_db(files).ok()?;
    let outcome = (|| -> rusqlite::Result<Response> {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(source) = active_source(&tx)? else {
            tx.commit()?;
            return Ok(error(StatusCode::NOT_FOUND, "No armed source available"));
        };
        let camera = camera.unwrap_or(source.camera_facing);
        let changed = tx.execute(
            "UPDATE monitor_sources SET desired_state = ?1, camera_facing = ?2, speaker_only = ?3
             WHERE source_id = ?4
               AND (?1 = 'armed' OR desired_state = 'armed' OR (speaker_only = 0 AND ?3 = 0))
               AND (?3 = 0 OR speaker_supported = 1)",
            params![state, camera, speaker_only as i64, source.source_id],
        )?;
        if state == "armed" {
            tx.execute("DELETE FROM monitor_sessions", [])?;
        }
        let reply = if changed == 0 {
            if active_source(&tx)?.is_some() {
                error(
                    StatusCode::CONFLICT,
                    "Stop the current session and check that the app on the A70 is up to date.",
                )
            } else {
                error(StatusCode::NOT_FOUND, "No armed source available")
            }
        } else {
            Json(json!({"armed": true, "desired_state": state, "camera_facing": camera})).into_response()
        };
        tx.commit()?;
        Ok(reply)
    })();
    // Baza nu a răspuns: tranzacția a fost anulată, deci Python poate relua cererea.
    outcome.ok()
}

fn answer(files: &Files, payload: &Map<String, Value>, user: &User) -> Option<Response> {
    let Some(session) = session_id(payload.get("session_id")) else {
        return Some(error(StatusCode::BAD_REQUEST, "Invalid monitor session ID"));
    };
    let answer = match answer_description(payload.get("answer")) {
        Ok(answer) => answer,
        Err(message) => return Some(error(StatusCode::BAD_REQUEST, message)),
    };
    let db = write_db(files).ok()?;
    let changed = db
        .execute(
            "UPDATE monitor_sessions SET viewer_user_id = ?1, answer_json = ?2, viewer_updated_at = ?3
             WHERE session_id = ?4",
            params![user.id, answer, isoformat(Utc::now()), session],
        )
        .ok()?;
    Some(if changed == 0 {
        error(StatusCode::NOT_FOUND, "Monitor session is no longer active")
    } else {
        Json(json!({"active": true, "session_id": session})).into_response()
    })
}

fn viewer_heartbeat(files: &Files, payload: &Map<String, Value>, user: &User) -> Option<Response> {
    let Some(session) = session_id(payload.get("session_id")) else {
        return Some(error(StatusCode::BAD_REQUEST, "Invalid monitor session ID"));
    };
    let db = write_db(files).ok()?;
    let changed = db
        .execute(
            "UPDATE monitor_sessions SET viewer_updated_at = ?1
             WHERE session_id = ?2 AND viewer_user_id = ?3 AND answer_json IS NOT NULL",
            params![isoformat(Utc::now()), session, user.id],
        )
        .ok()?;
    Some(Json(json!({"active": changed > 0})).into_response())
}

fn stop(files: &Files, session: &str, query: Option<&str>, user: &User) -> Option<Response> {
    let Some(session) = session_id(Some(&Value::String(session.to_owned()))) else {
        return Some(error(StatusCode::BAD_REQUEST, "Invalid monitor session ID"));
    };
    let speaker = match query_param(query, "speaker_source_id")? {
        None => None,
        Some(value) => match session_id(Some(&Value::String(value))) {
            Some(valid) => Some(valid),
            None => return Some(error(StatusCode::BAD_REQUEST, "Invalid monitor session ID")),
        },
    };
    let mut db = write_db(files).ok()?;
    let deleted = (|| -> rusqlite::Result<usize> {
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let deleted =
            tx.execute("DELETE FROM monitor_sessions WHERE session_id = ?1 AND source_user_id = ?2", params![session, user.id])?;
        if let Some(speaker) = speaker {
            tx.execute(
                "UPDATE monitor_sources SET desired_state = 'armed', speaker_only = 0
                 WHERE source_id = ?1 AND user_id = ?2 AND speaker_only = 1
                   AND NOT EXISTS (SELECT 1 FROM monitor_sessions)",
                params![speaker, user.id],
            )?;
        }
        tx.commit()?;
        Ok(deleted)
    })()
    .ok()?;
    Some(Json(json!({"active": false, "stopped": deleted > 0})).into_response())
}

fn random_bytes<const N: usize>() -> Option<[u8; N]> {
    let mut bytes = [0u8; N];
    std::io::Read::read_exact(&mut std::fs::File::open("/dev/urandom").ok()?, &mut bytes).ok()?;
    Some(bytes)
}

const PAIRING_ALPHABET: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

fn pairing_code(files: &Files, user: &User) -> Option<Response> {
    // 32 de simboluri: un octet modulo 32 e uniform, ca `secrets.choice`.
    let code: String = random_bytes::<8>()?.iter().map(|b| PAIRING_ALPHABET[(b % 32) as usize] as char).collect();
    let now = Utc::now();
    let expires_at = isoformat(now + Span::seconds(300));
    let mut db = write_db(files).ok()?;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).ok()?;
    tx.execute(
        "DELETE FROM monitor_pairing_codes WHERE user_id = ?1 OR expires_at < ?2",
        params![user.id, isoformat(now)],
    )
    .ok()?;
    tx.execute(
        "INSERT INTO monitor_pairing_codes (code_hash, user_id, expires_at, created_at) VALUES (?1, ?2, ?3, ?4)",
        params![sha256_hex(&code), user.id, expires_at, isoformat(now)],
    )
    .ok()?;
    tx.commit().ok()?;
    Some(
        (
            StatusCode::CREATED,
            Json(json!({"code": format!("{}-{}", &code[..4], &code[4..]), "expires_at": expires_at,
                        "expires_in_seconds": 300})),
        )
            .into_response(),
    )
}

fn pair(files: &Files, payload: &Map<String, Value>) -> Option<Response> {
    let Some(Value::String(code)) = payload.get("code") else {
        return Some(error(StatusCode::BAD_REQUEST, "Invalid pairing code"));
    };
    let normalized: String = code.chars().filter(char::is_ascii_alphanumeric).map(|c| c.to_ascii_uppercase()).collect();
    if normalized.len() != 8 {
        return Some(error(StatusCode::BAD_REQUEST, "Invalid pairing code"));
    }
    let Some(Value::String(name)) = payload.get("device_name") else {
        return Some(error(StatusCode::BAD_REQUEST, "Invalid device name"));
    };
    if name.chars().any(|c| ('\u{1c}'..='\u{1f}').contains(&c)) {
        return None;
    }
    let name: String = name.trim().chars().take(80).collect();
    if name.is_empty() {
        return Some(error(StatusCode::BAD_REQUEST, "Invalid device name"));
    }
    let token = crate::web::b64_encode(&random_bytes::<32>()?);
    let code_hash = sha256_hex(&normalized);
    let now = isoformat(Utc::now());
    let mut db = write_db(files).ok()?;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).ok()?;
    let owner = tx
        .query_row(
            "SELECT monitor_pairing_codes.user_id, users.username, users.role, users.is_active
             FROM monitor_pairing_codes JOIN users ON users.id = monitor_pairing_codes.user_id
             WHERE monitor_pairing_codes.code_hash = ?1 AND monitor_pairing_codes.expires_at >= ?2",
            params![code_hash, now],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, Option<i64>>(3)?)),
        )
        .optional()
        .ok()?;
    let reply = match owner {
        Some((user_id, username, role, active)) if active.is_some_and(|v| v != 0) && role == "admin" => {
            tx.execute("DELETE FROM monitor_pairing_codes WHERE code_hash = ?1", [&code_hash]).ok()?;
            tx.execute(
                "INSERT INTO monitor_devices (user_id, device_name, token_hash, created_at, last_seen_at)
                 VALUES (?1, ?2, ?3, ?4, ?4)",
                params![user_id, name, sha256_hex(&token), now],
            )
            .ok()?;
            let device = json!({"id": tx.last_insert_rowid(), "user_id": user_id, "username": username,
                                "device_name": name});
            (StatusCode::CREATED, Json(json!({"token": token, "device": device}))).into_response()
        }
        _ => {
            tx.execute("DELETE FROM monitor_pairing_codes WHERE expires_at < ?1", [&now]).ok()?;
            error(StatusCode::UNAUTHORIZED, "Pairing code is invalid or expired")
        }
    };
    tx.commit().ok()?;
    Some(reply)
}

fn recordings_dir(files: &Files) -> Option<PathBuf> {
    Some(files.uploads.parent()?.join("monitor-recordings"))
}

async fn play(files: &Arc<Files>, recording: i64, query: Option<&str>, headers: &HeaderMap) -> Option<Response> {
    // `request.args.get("browser") == "1"`: audio convertit pentru browser (etapa 8d).
    let browser = query_param(query, "browser")?.as_deref() == Some("1");
    let wanted: Wanted = wanted(headers)?;
    let db = files.db.clone();
    let row = blocking(move || {
        open(&db, false)
            .ok()?
            .query_row("SELECT mode, container, file_name FROM monitor_recordings WHERE id = ?1", [recording], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))
            })
            .optional()
            .ok()
    })
    .await?;
    let Some((mode, container, file_name)) = row else {
        return Some(error(StatusCode::NOT_FOUND, "Recording not found"));
    };
    if file_name.is_empty() || file_name.contains(['/', '\0']) || matches!(file_name.as_str(), "." | "..") {
        return None;
    }
    let path = recordings_dir(files)?.join(&file_name);
    if !tokio::fs::metadata(&path).await.is_ok_and(|meta| meta.is_file()) {
        return Some(error(StatusCode::NOT_FOUND, "Recording file not found"));
    }
    if browser && mode == "audio" {
        let data = files.uploads.parent()?;
        let playback = match crate::recordings::browser_audio(data, recording, &container, &path).await {
            Ok(playback) => playback,
            Err(problem) => return Some(error(StatusCode::SERVICE_UNAVAILABLE, problem)),
        };
        let name = playback.file_name()?.to_str()?.to_owned();
        let inline = crate::files::disposition_as("inline", &name);
        let mut response = send_file(&playback, playback.to_str()?, "audio/webm", Some(&inline), &wanted).await?;
        response.headers_mut().insert(axum::http::header::CACHE_CONTROL, axum::http::HeaderValue::from_static("private, no-store"));
        return Some(response);
    }
    let mime = format!("{mode}/{container}");
    if !mime.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'/' || b == b'-') {
        return None;
    }
    // `send_file(path)` folosește numele fișierului: `inline; filename=…`.
    let inline = crate::files::disposition_as("inline", &file_name);
    send_file(&path, path.to_str()?, &mime, Some(&inline), &wanted).await
}

fn delete(files: &Files, recording: i64) -> Option<Response> {
    let mut db = write_db(files).ok()?;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).ok()?;
    let file_name = tx
        .query_row("SELECT file_name FROM monitor_recordings WHERE id = ?1", [recording], |r| r.get::<_, String>(0))
        .optional()
        .ok()?;
    let Some(file_name) = file_name else {
        return Some(error(StatusCode::NOT_FOUND, "Recording not found"));
    };
    if file_name.is_empty() || file_name.contains(['/', '\0']) || matches!(file_name.as_str(), "." | "..") {
        return None;
    }
    tx.execute("DELETE FROM monitor_recordings WHERE id = ?1", [recording]).ok()?;
    tx.commit().ok()?;
    let data = files.uploads.parent()?;
    let mut failed = false;
    for path in [data.join("monitor-recordings").join(&file_name), data.join("monitor-browser-audio").join(format!("{recording}.webm"))] {
        if let Err(e) = std::fs::remove_file(&path) {
            failed |= e.kind() != std::io::ErrorKind::NotFound;
        }
    }
    Some(if failed {
        error(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error")
    } else {
        Json(json!({"deleted": recording})).into_response()
    })
}

/// `Err(req)`: cererea merge la Python, neschimbată.
pub async fn handle(files: Arc<Files>, req: Request) -> Result<Response, Request> {
    let Some(route) = parse(req.method(), req.uri().path()) else {
        return Err(req);
    };
    let now = Utc::now();
    let session = files.web.session(req.headers(), now);
    // Asocierea e publică; restul cer administrator (sau, la oprire, și dispozitivul, în device.rs).
    let user = match (&route, &session) {
        (Route::Pair, _) => None,
        (_, None) => return Err(req),
        (_, Some(session)) => {
            let (db, user_id) = (files.db.clone(), session.user_id);
            match blocking(move || find_user(&open(&db, false).ok()?, user_id)?).await {
                Some(user) if user.active && user.role == "admin" => Some(user),
                _ => return Err(req),
            }
        }
    };
    let query = req.uri().query().map(str::to_owned);
    let response = match route {
        Route::Play(recording) => match play(&files, recording, query.as_deref(), req.headers()).await {
            Some(response) => response,
            None => return Err(req),
        },
        Route::Control | Route::Answer | Route::ViewerHeartbeat | Route::Pair => {
            let (parts, body) = crate::auth::buffer(req).await?;
            let Some(payload) = crate::auth::json_object(&parts.headers, &body) else {
                return Err(Request::from_parts(parts, Body::from(body)));
            };
            let (worker, user_copy) = (files.clone(), user.clone());
            let result = blocking(move || match route {
                Route::Control => control(&worker, &payload),
                Route::Answer => answer(&worker, &payload, user_copy.as_ref()?),
                Route::ViewerHeartbeat => viewer_heartbeat(&worker, &payload, user_copy.as_ref()?),
                _ => pair(&worker, &payload),
            })
            .await;
            match result {
                Some(response) => response,
                None => return Err(Request::from_parts(parts, Body::from(body))),
            }
        }
        route => {
            let worker = files.clone();
            let user = user.clone();
            let result = blocking(move || match route {
                Route::Stop(session) => stop(&worker, &session, query.as_deref(), user.as_ref()?),
                Route::PairingCode => pairing_code(&worker, user.as_ref()?),
                Route::Delete(recording) => delete(&worker, recording),
                _ => None,
            })
            .await;
            match result {
                Some(response) => response,
                None => return Err(req),
            }
        }
    };
    let mut response = response;
    if let Some(session) = &session {
        if user.is_some() {
            refresh(&files, session, now, &mut response);
        }
    }
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_json_and_validation() {
        assert_eq!(py_json_string("a\"b\\c\nş\u{1F600}\u{7f}"), "\"a\\\"b\\\\c\\n\\u015f\\ud83d\\ude00\\u007f\"");
        let answer = json!({"type": "answer", "sdp": "v=0\r\n"});
        assert_eq!(answer_description(Some(&answer)).unwrap(), "{\"type\": \"answer\", \"sdp\": \"v=0\\r\\n\"}");
        assert_eq!(answer_description(Some(&json!({"type": "offer", "sdp": "x"}))), Err("WebRTC description must be answer"));
        assert_eq!(answer_description(Some(&json!({"type": "answer", "sdp": "\u{1c} "}))), Err("WebRTC SDP cannot be empty"));
        assert_eq!(session_id(Some(&json!("abcdefgh_ijkl-mnop"))).as_deref(), Some("abcdefgh_ijkl-mnop"));
        assert_eq!(session_id(Some(&json!("scurt"))), None);
        assert!(matches!(parse(&Method::DELETE, "/api/monitor/recordings/7"), Some(Route::Delete(7))));
        assert!(matches!(parse(&Method::GET, "/api/monitor/recordings"), None));
    }
}
