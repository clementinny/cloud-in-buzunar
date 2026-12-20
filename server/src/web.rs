//! Rute web citite cu sesiunea Flask existentă (etapa 2 din docs/rust-migration.md).
//!
//! Rust răspunde doar când cookie-ul `cloud_in_buzunar_session` are semnătură
//! validă, nu a expirat și utilizatorul activ are dreptul la rută. Orice alt caz
//! (fără cookie, semnătură greșită, utilizator inactiv, parametri neobișnuiți,
//! eroare SQLite) merge la Python, care păstrează răspunsurile 4xx și ștergerea
//! sesiunii. Ca Flask, fiecare răspuns re-semnează sesiunea permanentă.

use axum::{
    Json,
    body::Bytes,
    http::{HeaderMap, HeaderValue, Method, header},
    response::{Html, IntoResponse, Response},
};
use chrono::{DateTime, Duration as Span, SecondsFormat, Utc};
use hmac::{Hmac, Mac};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, types::ValueRef};
use serde_json::{Map, Value, json};
use sha1::Sha1;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::sync::Semaphore;

const COOKIE: &str = "cloud_in_buzunar_session";
/// `PERMANENT_SESSION_LIFETIME` din app/main.py.
const LIFETIME_SECONDS: i64 = 12 * 3600;

type HmacSha1 = Hmac<Sha1>;

/// Semnătura sesiunii Flask: itsdangerous, sare `cookie-session`, HMAC-SHA1.
pub struct Sessions {
    key: Vec<u8>,
}

#[derive(Debug, PartialEq)]
pub struct Session {
    pub(crate) payload: String,
    pub(crate) user_id: i64,
    pub(crate) permanent: bool,
}

impl Sessions {
    pub fn new(secret: &str) -> Option<Self> {
        let secret = secret.trim();
        if secret.is_empty() {
            return None;
        }
        let mut mac = HmacSha1::new_from_slice(secret.as_bytes()).ok()?;
        mac.update(b"cookie-session");
        Some(Self {
            key: mac.finalize().into_bytes().to_vec(),
        })
    }

    fn mac(&self) -> HmacSha1 {
        HmacSha1::new_from_slice(&self.key).expect("HMAC acceptă orice cheie")
    }

    pub fn open(&self, value: &str, now: i64) -> Option<Session> {
        let (signed, signature) = value.rsplit_once('.')?;
        let mut mac = self.mac();
        mac.update(signed.as_bytes());
        mac.verify_slice(&b64_decode(signature)?).ok()?;
        let (payload, stamp) = signed.rsplit_once('.')?;
        let stamp = b64_decode(stamp)?;
        if stamp.is_empty() || stamp.len() > 6 {
            return None;
        }
        let stamp = stamp.iter().fold(0i64, |n, b| (n << 8) | i64::from(*b));
        let age = now - stamp;
        if !(0..=LIFETIME_SECONDS).contains(&age) {
            return None;
        }
        // Sesiunile comprimate (prefix '.') nu apar la conținutul de acum; le lasă lui Python.
        if payload.starts_with('.') {
            return None;
        }
        let data: Value = serde_json::from_slice(&b64_decode(payload)?).ok()?;
        let user_id = data.get("user_id")?.as_i64()?;
        Some(Session {
            payload: payload.to_owned(),
            user_id,
            permanent: data.get("_permanent") == Some(&Value::Bool(true)),
        })
    }

    pub fn sign(&self, payload: &str, now: i64) -> String {
        let bytes = now.to_be_bytes();
        let first = bytes.iter().position(|b| *b != 0).unwrap_or(bytes.len());
        let signed = format!("{payload}.{}", b64_encode(&bytes[first..]));
        let mut mac = self.mac();
        mac.update(signed.as_bytes());
        format!("{signed}.{}", b64_encode(&mac.finalize().into_bytes()))
    }
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

pub(crate) fn b64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, b)| n | u32::from(*b) << (16 - 8 * i));
        for i in 0..=chunk.len() {
            out.push(B64[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    out
}

pub(crate) fn b64_decode(text: &str) -> Option<Vec<u8>> {
    if text.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    for chunk in text.as_bytes().chunks(4) {
        let mut n = 0u32;
        for (i, c) in chunk.iter().enumerate() {
            let v = B64.iter().position(|b| b == c)? as u32;
            n |= v << (18 - 6 * i);
        }
        for i in 0..chunk.len() - 1 {
            out.push((n >> (16 - 8 * i)) as u8);
        }
    }
    Some(out)
}

/// Valoarea cookie-ului de sesiune; mai multe cookie-uri cu același nume rămân la Python.
pub fn session_cookie(headers: &HeaderMap) -> Option<String> {
    let mut found = None;
    for value in headers.get_all(header::COOKIE) {
        for part in value.to_str().ok()?.split(';') {
            let (name, value) = part.trim().split_once('=').unwrap_or((part.trim(), ""));
            if name == COOKIE {
                if found.is_some() || value.starts_with('"') {
                    return None;
                }
                found = Some(value.to_owned());
            }
        }
    }
    found
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Route {
    Me,
    Unread,
    MonitorStatus,
    History(i64),
    Alerts(i64),
    StatusPage,
    MessagesPage,
    SystemStatus,
    AiStatus,
    Registrations,
}

/// Primul parametru cu acest nume; valorile codate (`%`, `+`) rămân la Python.
fn query_number(query: Option<&str>, name: &str, default: i64) -> Option<i64> {
    let query = query.unwrap_or("");
    if query.contains(['%', '+']) {
        return None;
    }
    for pair in query.split('&') {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        if key == name {
            if value.is_empty() || value.len() > 4 || !value.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            return value.parse().ok();
        }
    }
    Some(default)
}

impl Route {
    pub fn parse(method: &Method, path: &str, query: Option<&str>) -> Option<Self> {
        if method != Method::GET {
            return None;
        }
        Some(match path {
            "/api/auth/me" => Self::Me,
            "/api/messages/unread" => Self::Unread,
            "/api/monitor/status" => Self::MonitorStatus,
            "/api/system/history" => {
                Self::History(Some(query_number(query, "hours", 24)?).filter(|h| [6, 24, 48, 168].contains(h))?)
            }
            "/api/system/alerts" => {
                Self::Alerts(Some(query_number(query, "limit", 100)?).filter(|l| (1..=500).contains(l))?)
            }
            "/api/system/status" => Self::SystemStatus,
            "/api/ai/status" => Self::AiStatus,
            "/api/admin/registrations" => Self::Registrations,
            "/status" => Self::StatusPage,
            "/messages" => Self::MessagesPage,
            _ => return None,
        })
    }

    fn admin_only(self) -> bool {
        matches!(
            self,
            Self::MonitorStatus | Self::History(_) | Self::Alerts(_) | Self::StatusPage | Self::SystemStatus | Self::Registrations
        )
    }
}

pub struct Web {
    data: PathBuf,
    sessions: Sessions,
    status_page: Bytes,
    messages_page: Bytes,
}

impl Web {
    /// Sesiunea validă din cererea curentă.
    pub(crate) fn session(&self, headers: &HeaderMap, now: DateTime<Utc>) -> Option<Session> {
        self.sessions.open(&session_cookie(headers)?, now.timestamp())
    }

    /// `Set-Cookie` ca Flask pentru o sesiune permanentă.
    pub(crate) fn cookie(&self, payload: &str, now: DateTime<Utc>) -> Option<HeaderValue> {
        let expires = (now + Span::seconds(LIFETIME_SECONDS)).format("%a, %d %b %Y %H:%M:%S GMT");
        HeaderValue::from_str(&format!(
            "{COOKIE}={}; Expires={expires}; HttpOnly; Path=/; SameSite=Lax",
            self.sessions.sign(payload, now.timestamp())
        ))
        .ok()
    }

    /// Conținutul sesiunii după login: `{"_permanent":true,"user_id":N}`, cheile sortate ca în Flask.
    pub(crate) fn login_payload(user_id: i64) -> String {
        b64_encode(format!("{{\"_permanent\":true,\"user_id\":{user_id}}}").as_bytes())
    }

    pub fn load(data: &Path, status_page: String, messages_page: String) -> Option<Self> {
        let secret = std::fs::read_to_string(data.join("flask-secret-key")).ok()?;
        Some(Self {
            data: data.to_owned(),
            sessions: Sessions::new(&secret)?,
            status_page: status_page.into(),
            messages_page: messages_page.into(),
        })
    }
}

enum Reply {
    Json(Value),
    Status,
    Messages,
    SystemStatus,
    AiStatus { admin: bool },
}

/// `None` înseamnă: răspunde Python.
pub async fn handle(
    web: Arc<Web>,
    db: PathBuf,
    slots: Arc<Semaphore>,
    route: Route,
    cookie: String,
) -> Option<Response> {
    let now = Utc::now();
    let session = web.sessions.open(&cookie, now.timestamp())?;
    let slot = tokio::time::timeout(Duration::from_secs(2), slots.acquire_owned())
        .await
        .ok()?
        .ok()?;
    let user_id = session.user_id;
    let database = db.clone();
    let reply = tokio::task::spawn_blocking(move || {
        let _slot = slot;
        answer(&db, route, user_id)
    })
    .await
    .ok()?;
    let reply = match reply {
        Ok(reply) => reply?,
        Err(e) => {
            eprintln!("web sqlite error: {:?}", e.sqlite_error_code());
            return None;
        }
    };
    let mut response = match reply {
        Reply::Json(value) => Json(value).into_response(),
        Reply::Status => Html(web.status_page.clone()).into_response(),
        Reply::Messages => Html(web.messages_page.clone()).into_response(),
        Reply::SystemStatus => Json(crate::status::system_status(web.data.clone(), database).await?).into_response(),
        Reply::AiStatus { admin } => {
            let mut status = crate::status::ai_runtime(&web.data).await?;
            let object = status.as_object_mut()?;
            object.insert("can_manage".into(), Value::Bool(admin));
            object.insert("available_models".into(), crate::status::model_profiles());
            Json(status).into_response()
        }
    };
    let headers = response.headers_mut();
    headers.insert(header::VARY, HeaderValue::from_static("Cookie"));
    if session.permanent {
        headers.insert(header::SET_COOKIE, web.cookie(&session.payload, now)?);
    }
    Some(response)
}

fn iso(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::Micros, false)
}

fn answer(path: &Path, route: Route, user_id: i64) -> rusqlite::Result<Option<Reply>> {
    let flags = if route == Route::MonitorStatus {
        OpenFlags::SQLITE_OPEN_READ_WRITE
    } else {
        OpenFlags::SQLITE_OPEN_READ_ONLY
    };
    let mut db = Connection::open_with_flags(path, flags)?;
    db.busy_timeout(Duration::from_secs(3))?;
    let user = db
        .query_row(
            "SELECT id, username, role, is_active FROM users WHERE id = ?1",
            [user_id],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<i64>>(3)?,
                ))
            },
        )
        .optional()?;
    let Some((id, username, role, Some(active))) = user else {
        return Ok(None);
    };
    if active == 0 || (route.admin_only() && role != "admin") {
        return Ok(None);
    }
    Ok(Some(match route {
        Route::Me => Reply::Json(json!({"user": {"id": id, "username": username, "role": role}})),
        Route::Unread => {
            let count: i64 = db.query_row(
                "SELECT COUNT(*) FROM private_messages WHERE recipient_id = ?1 AND read_at IS NULL",
                [id],
                |r| r.get(0),
            )?;
            Reply::Json(json!({"unread_count": count}))
        }
        Route::MonitorStatus => match monitor_status(&mut db)? {
            Some(value) => Reply::Json(value),
            None => return Ok(None),
        },
        Route::History(hours) => {
            let cutoff = iso(Utc::now() - Span::hours(hours));
            let metrics = objects(
                &db,
                "SELECT recorded_at, cpu_usage_percent, gpu_usage_percent, battery_temperature_c,
                        cpu_temperature_c, gpu_temperature_c, skin_temperature_c, thermal_severity,
                        battery_percent, voltage_v, current_a, power_w
                 FROM system_metrics WHERE recorded_at >= ?1 ORDER BY recorded_at ASC, id ASC",
                [cutoff],
            )?;
            Reply::Json(json!({"hours": hours, "metrics": downsample(metrics, 3000)}))
        }
        Route::Alerts(limit) => {
            let mut settings = objects(
                &db,
                "SELECT enabled, alert_server, alert_charger, alert_battery, alert_thermal,
                        alert_storage, alert_services, battery_low_percent, storage_warning_percent,
                        thermal_warning_c, cooldown_minutes, updated_at
                 FROM system_alert_settings WHERE id = 1",
                [],
            )?;
            let Some(Value::Object(mut settings)) = settings.pop() else {
                return Ok(None);
            };
            for field in [
                "enabled",
                "alert_server",
                "alert_charger",
                "alert_battery",
                "alert_thermal",
                "alert_storage",
                "alert_services",
            ] {
                let on = settings
                    .get(field)
                    .is_some_and(|v| v.as_f64().is_some_and(|n| n != 0.0));
                settings.insert(field.into(), Value::Bool(on));
            }
            let active = objects(
                &db,
                "SELECT alert_key, category, severity, title, message, first_seen_at, last_seen_at,
                        last_alerted_at
                 FROM system_alert_states WHERE is_active = 1 ORDER BY first_seen_at DESC",
                [],
            )?;
            let mut events = objects(
                &db,
                "SELECT id, alert_key, category, severity, title, message, event_type, created_at
                 FROM system_alert_events ORDER BY id DESC LIMIT ?1",
                [limit],
            )?;
            events.reverse();
            Reply::Json(json!({"settings": settings, "active_alerts": active, "alerts": events}))
        }
        Route::StatusPage => Reply::Status,
        Route::MessagesPage => Reply::Messages,
        Route::SystemStatus => Reply::SystemStatus,
        Route::Registrations => {
            let registrations = objects(
                &db,
                "SELECT id, username, created_at FROM registration_requests ORDER BY created_at ASC, id ASC",
                [],
            )?;
            Reply::Json(json!({"count": registrations.len(), "registrations": registrations}))
        }
        Route::AiStatus => Reply::AiStatus { admin: role == "admin" },
    }))
}

fn cell(value: ValueRef<'_>) -> Value {
    match value {
        ValueRef::Integer(n) => json!(n),
        ValueRef::Real(n) => json!(n),
        ValueRef::Text(t) => Value::String(String::from_utf8_lossy(t).into_owned()),
        ValueRef::Null | ValueRef::Blob(_) => Value::Null,
    }
}

fn objects<P: rusqlite::Params>(db: &Connection, sql: &str, params: P) -> rusqlite::Result<Vec<Value>> {
    let mut statement = db.prepare(sql)?;
    let names: Vec<String> = statement.column_names().into_iter().map(String::from).collect();
    let rows = statement.query_map(params, |row| {
        let mut object = Map::new();
        for (i, name) in names.iter().enumerate() {
            object.insert(name.clone(), cell(row.get_ref(i)?));
        }
        Ok(Value::Object(object))
    })?;
    rows.collect()
}

/// Aceeași selecție ca `list_system_metrics`: indici rotunjiți cu `round()` din Python.
fn downsample<T: Clone>(rows: Vec<T>, limit: usize) -> Vec<T> {
    if rows.len() <= limit {
        return rows;
    }
    let last = (rows.len() - 1) as f64;
    let mut picked: Vec<usize> = (0..limit)
        .map(|i| (i as f64 * last / (limit - 1) as f64).round_ties_even() as usize)
        .collect();
    picked.dedup();
    picked.into_iter().map(|i| rows[i].clone()).collect()
}

fn description(text: Option<String>) -> Value {
    text.and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .filter(Value::is_object)
        .unwrap_or(Value::Null)
}

/// `monitor_status` din app/monitor.py, cu aceleași ștergeri ale surselor și sesiunilor vechi.
fn monitor_status(db: &mut Connection) -> rusqlite::Result<Option<Value>> {
    let now = Utc::now();
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute(
        "DELETE FROM monitor_sources WHERE last_seen_at < ?1",
        [iso(now - Span::seconds(30))],
    )?;
    let source = tx
        .query_row(
            "SELECT monitor_sources.user_id, monitor_sources.desired_state,
                    monitor_sources.actual_state, monitor_sources.camera_facing,
                    monitor_sources.speaker_supported, monitor_sources.speaker_only,
                    monitor_sources.error_message, monitor_sources.last_seen_at, users.username
             FROM monitor_sources JOIN users ON users.id = monitor_sources.user_id
             ORDER BY monitor_sources.created_at DESC LIMIT 1",
            [],
            |r| {
                Ok(json!({
                    "source_state": cell(r.get_ref(2)?),
                    "desired_state": cell(r.get_ref(1)?),
                    "source_error": cell(r.get_ref(6)?),
                    "source": {"id": cell(r.get_ref(0)?), "username": cell(r.get_ref(8)?)},
                    "camera_facing": cell(r.get_ref(3)?),
                    "speaker_supported": r.get::<_, Option<i64>>(4)?.is_some_and(|v| v != 0),
                    "speaker_only": r.get::<_, Option<i64>>(5)?.is_some_and(|v| v != 0),
                    "source_updated_at": cell(r.get_ref(7)?),
                }))
            },
        )
        .optional()?;
    if source.is_none() {
        tx.execute("DELETE FROM monitor_sessions", [])?;
    }
    tx.execute(
        "DELETE FROM monitor_sessions WHERE source_updated_at < ?1",
        [iso(Utc::now() - Span::seconds(15))],
    )?;
    let session = tx
        .query_row(
            "SELECT monitor_sessions.session_id, monitor_sessions.offer_json,
                    monitor_sessions.answer_json, monitor_sessions.source_updated_at
             FROM monitor_sessions JOIN users ON users.id = monitor_sessions.source_user_id
             ORDER BY monitor_sessions.created_at DESC LIMIT 1",
            [],
            |r| {
                Ok(json!({
                    "session_id": cell(r.get_ref(0)?),
                    "offer": description(r.get(1)?),
                    "viewer_connected": !matches!(r.get_ref(2)?, ValueRef::Null),
                    "updated_at": cell(r.get_ref(3)?),
                }))
            },
        )
        .optional()?;
    let recording = tx
        .query_row(
            "SELECT desired_mode, actual_mode, retention_hours, camera_facing
             FROM monitor_recording_settings WHERE id = 1",
            [],
            |r| {
                Ok(json!({
                    "desired_mode": cell(r.get_ref(0)?),
                    "actual_mode": cell(r.get_ref(1)?),
                    "retention_hours": cell(r.get_ref(2)?),
                    "camera_facing": cell(r.get_ref(3)?),
                }))
            },
        )
        .optional()?;
    tx.commit()?;
    let Some(recording) = recording else {
        return Ok(None);
    };
    let mut response = json!({
        "armed": source.is_some(),
        "active": session.is_some(),
        "source_state": null,
        "source_error": null,
        "recording": recording,
    });
    let object = response.as_object_mut().expect("obiect JSON");
    for part in [source, session].into_iter().flatten() {
        if let Value::Object(part) = part {
            object.extend(part);
        }
    }
    Ok(Some(response))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Generat cu Flask 3.1.3 / itsdangerous 2.2.0: secret "test-secret", time.time() = 1800000000.25.
    const VECTOR: &str = "eyJfcGVybWFuZW50Ijp0cnVlLCJ1c2VyX2lkIjo3fQ.a0nSAA.A5Lq1Sa_JyTqLZdklEY7ivkBAnk";
    const STAMP: i64 = 1_800_000_000;

    #[test]
    fn login_payload_matches_flask() {
        // Același conținut ca vectorul generat de Flask pentru user_id 7.
        assert_eq!(Web::login_payload(7), VECTOR.split('.').next().unwrap());
    }

    #[test]
    fn flask_cookie_is_read_and_signed_identically() {
        let sessions = Sessions::new("test-secret\n").unwrap();
        let session = sessions.open(VECTOR, STAMP + 60).unwrap();
        assert_eq!(session.user_id, 7);
        assert!(session.permanent);
        assert_eq!(sessions.sign(&session.payload, STAMP), VECTOR);
    }

    #[test]
    fn bad_or_expired_cookies_are_rejected() {
        let sessions = Sessions::new("test-secret").unwrap();
        assert!(sessions.open(VECTOR, STAMP + LIFETIME_SECONDS).is_some());
        assert!(sessions.open(VECTOR, STAMP + LIFETIME_SECONDS + 1).is_none());
        assert!(sessions.open(VECTOR, STAMP - 1).is_none());
        assert!(Sessions::new("other").unwrap().open(VECTOR, STAMP).is_none());
        let tampered = VECTOR.replacen("eyJf", "eyJg", 1);
        assert!(sessions.open(&tampered, STAMP).is_none());
        assert!(sessions.open("abc", STAMP).is_none());
        assert!(Sessions::new("  ").is_none());
    }

    #[test]
    fn base64_round_trips() {
        for n in 0..40u8 {
            let data: Vec<u8> = (0..n).map(|i| i.wrapping_mul(37)).collect();
            assert_eq!(b64_decode(&b64_encode(&data)).unwrap(), data);
        }
        assert!(b64_decode("a").is_none());
        assert!(b64_decode("ab=c").is_none());
    }

    #[test]
    fn cookie_header_and_routes() {
        let mut headers = HeaderMap::new();
        headers.insert(header::COOKIE, HeaderValue::from_static("a=1; cloud_in_buzunar_session=x.y.z"));
        assert_eq!(session_cookie(&headers).as_deref(), Some("x.y.z"));
        headers.append(header::COOKIE, HeaderValue::from_static("cloud_in_buzunar_session=q"));
        assert_eq!(session_cookie(&headers), None);

        let get = Method::GET;
        assert_eq!(Route::parse(&get, "/api/system/history", None), Some(Route::History(24)));
        assert_eq!(Route::parse(&get, "/api/system/history", Some("hours=168")), Some(Route::History(168)));
        assert_eq!(Route::parse(&get, "/api/system/history", Some("hours=7")), None);
        assert_eq!(Route::parse(&get, "/api/system/history", Some("hours=%32%34")), None);
        assert_eq!(Route::parse(&get, "/api/system/alerts", Some("limit=100")), Some(Route::Alerts(100)));
        assert_eq!(Route::parse(&get, "/api/system/alerts", Some("limit=0")), None);
        assert_eq!(Route::parse(&get, "/api/system/alerts", Some("limit=")), None);
        assert_eq!(Route::parse(&Method::POST, "/api/auth/me", None), None);
        assert_eq!(Route::parse(&get, "/api/auth/me", Some("x=1")), Some(Route::Me));
    }

    #[test]
    fn downsample_matches_python_round() {
        // Python: sorted({round(i * 10 / 3) for i in range(4)}) == [0, 3, 7, 10]
        let rows: Vec<usize> = (0..11).collect();
        assert_eq!(downsample(rows.clone(), 4), vec![0, 3, 7, 10]);
        // round(2.5) == 2 în Python: i=1, last=5, limit=3 -> 2.5
        assert_eq!(downsample((0..6).collect::<Vec<usize>>(), 3), vec![0, 2, 5]);
        assert_eq!(downsample(rows.clone(), 20), rows);
    }
}
