//! Descărcări (etapa 6b): lista aria2 + Transmission (cerută la 2,5 s de pagina Descărcări),
//! pauză, reluare și ștergere, cu aceleași reguli ca app/downloads.py.
//!
//! Adăugarea unei descărcări (URL sau .torrent) și pornirea/oprirea Transmission rămân în
//! Python. Orice răspuns RPC neașteptat la listă trece la Python (lista nu schimbă nimic).

use crate::files::{Files, User, blocking, error, find_user, open, refresh};
use axum::{
    Json,
    extract::Request,
    http::{Method, StatusCode},
    response::{IntoResponse, Response},
};
use chrono::Utc;
use serde_json::{Value, json};
use std::{path::Path, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};

const UNAVAILABLE: &str = "Download service is unavailable";
const TRANSMISSION_UNAVAILABLE: &str = "Transmission service is unavailable";

/// Portul RPC; variabila de mediu e folosită doar de testul de comparație.
pub(crate) fn port(variable: &str, default: u16) -> u16 {
    std::env::var(variable).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

struct Reply {
    status: u16,
    session: Option<String>,
    body: Vec<u8>,
}

pub(crate) fn decode_chunked(mut data: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let line_end = data.windows(2).position(|w| w == b"\r\n")?;
        let size_text = std::str::from_utf8(&data[..line_end]).ok()?.split(';').next()?.trim().to_owned();
        let size = usize::from_str_radix(&size_text, 16).ok()?;
        data = &data[line_end + 2..];
        if size == 0 {
            return Some(out);
        }
        out.extend_from_slice(data.get(..size)?);
        data = data.get(size + 2..)?;
    }
}

/// O cerere POST HTTP/1.1 către serviciul local, ca `urlopen(..., timeout=15)`.
async fn post(port: u16, path: &str, extra: &str, body: &[u8]) -> Option<Reply> {
    let exchange = async {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.ok()?;
        let head = format!(
            "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\n{extra}\
             Content-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(head.as_bytes()).await.ok()?;
        stream.write_all(body).await.ok()?;
        let mut response = Vec::new();
        stream.read_to_end(&mut response).await.ok()?;
        if response.len() > 32 << 20 {
            return None;
        }
        let end = response.windows(4).position(|w| w == b"\r\n\r\n")?;
        let head = String::from_utf8_lossy(&response[..end]).into_owned();
        let status = head.split_whitespace().nth(1)?.parse().ok()?;
        let header = |name: &str| {
            head.lines().skip(1).find_map(|line| {
                let (key, value) = line.split_once(':')?;
                key.trim().eq_ignore_ascii_case(name).then(|| value.trim().to_owned())
            })
        };
        let raw = &response[end + 4..];
        let body = if header("transfer-encoding").is_some_and(|v| v.eq_ignore_ascii_case("chunked")) {
            decode_chunked(raw)?
        } else if let Some(length) = header("content-length").and_then(|v| v.parse::<usize>().ok()) {
            raw.get(..length)?.to_vec()
        } else {
            raw.to_vec()
        };
        Some(Reply { status, session: header("x-transmission-session-id"), body })
    };
    timeout(Duration::from_secs(15), exchange).await.ok().flatten()
}

fn aria2_secret(data: &Path) -> Result<String, &'static str> {
    let text = std::fs::read_to_string(data.join("aria2").join("rpc-secret"))
        .map_err(|_| "Aria2 RPC secret cannot be read")?;
    let secret = text.trim();
    if secret.is_empty() {
        return Err("Aria2 RPC secret is empty");
    }
    Ok(secret.to_owned())
}

/// `aria2_call`: `Err(mesaj)` ca `Aria2Error`. `Ok(None)`: răspuns fără `result`.
async fn aria2(data: &Path, method: &str, params: Vec<Value>) -> Result<Option<Value>, String> {
    let secret = aria2_secret(data)?;
    let mut all = vec![json!(format!("token:{secret}"))];
    all.extend(params);
    let payload = json!({"jsonrpc": "2.0", "id": "cloud-in-buzunar", "method": format!("aria2.{method}"), "params": all});
    let reply = post(port("CLOUD_RUST_ARIA2_PORT", 6800), "/jsonrpc", "", payload.to_string().as_bytes())
        .await
        .ok_or(UNAVAILABLE)?;
    // `urlopen` ridică HTTPError pentru orice cod în afara 2xx (aria2 răspunde 400 la erori).
    if !(200..300).contains(&reply.status) {
        return Err(UNAVAILABLE.into());
    }
    let result: Value = serde_json::from_slice(&reply.body).map_err(|_| UNAVAILABLE)?;
    let Value::Object(result) = result else {
        return Err(UNAVAILABLE.into());
    };
    if let Some(error) = result.get("error") {
        let message = error.get("message").cloned().unwrap_or_else(|| json!("Unknown aria2 error"));
        return Err(match message {
            Value::String(text) => text,
            other => other.to_string(),
        });
    }
    Ok(result.get("result").cloned())
}

/// `transmission_call`: o încercare, iar la 409 încă una cu `X-Transmission-Session-Id`.
async fn transmission(method: &str, params: Value) -> Result<Value, String> {
    let payload = json!({"jsonrpc": "2.0", "id": "cloud-in-buzunar", "method": method, "params": params}).to_string();
    let mut session: Option<String> = None;
    for attempt in 0..2 {
        let extra = session.as_ref().map(|s| format!("X-Transmission-Session-Id: {s}\r\n")).unwrap_or_default();
        let reply = post(port("CLOUD_RUST_TRANSMISSION_PORT", 9091), "/transmission/rpc", &extra, payload.as_bytes())
            .await
            .ok_or(TRANSMISSION_UNAVAILABLE)?;
        if !(200..300).contains(&reply.status) {
            if reply.status == 409 && attempt == 0 && reply.session.as_ref().is_some_and(|s| !s.is_empty()) {
                session = reply.session;
                continue;
            }
            return Err(TRANSMISSION_UNAVAILABLE.into());
        }
        let result: Value = serde_json::from_slice(&reply.body).map_err(|_| TRANSMISSION_UNAVAILABLE)?;
        let Value::Object(result) = result else {
            return Err(TRANSMISSION_UNAVAILABLE.into());
        };
        if let Some(error) = result.get("error") {
            let message = match error {
                Value::Object(details) => {
                    let data = details.get("data").filter(|d| truthy(d));
                    let from_data = data.and_then(|d| d.get("error_string")).filter(|v| truthy(v));
                    from_data
                        .or_else(|| details.get("message").filter(|v| truthy(v)))
                        .map(|v| v.as_str().map(str::to_owned).unwrap_or_else(|| v.to_string()))
                        .unwrap_or_else(|| "Unknown Transmission error".into())
                }
                Value::String(text) => text.clone(),
                other => other.to_string(),
            };
            return Err(message);
        }
        return Ok(result.get("result").cloned().unwrap_or_else(|| json!({})));
    }
    Err("Transmission session could not be established".into())
}

pub(crate) fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// `int(valoare)` pentru numere JSON și text din cifre; `None`: altă formă (răspunde Python).
fn py_int(value: Option<&Value>, default: i64) -> Option<i64> {
    match value {
        None => Some(default),
        Some(Value::Number(n)) => n.as_i64().or_else(|| n.as_f64().filter(|f| f.is_finite() && f.abs() < 9e15).map(|f| f.trunc() as i64)),
        Some(Value::String(text)) => {
            let digits = text.strip_prefix('-').unwrap_or(text);
            (!digits.is_empty() && digits.len() <= 18 && digits.bytes().all(|b| b.is_ascii_digit()))
                .then(|| text.parse().ok())
                .flatten()
        }
        _ => None,
    }
}

fn py_float(value: Option<&Value>, default: f64) -> Option<f64> {
    match value {
        None => Some(default),
        Some(Value::Number(n)) => n.as_f64(),
        _ => None,
    }
}

/// `round(x, 1)` din Python: zecimala corect rotunjită a valorii binare exacte.
pub(crate) fn round1(value: f64) -> f64 {
    format!("{value:.1}").parse().unwrap_or(value)
}

/// `PurePosixPath(text).name`: ultimul segment, fără segmentele goale și `.`.
fn path_name(text: &str) -> String {
    text.split('/').filter(|part| !part.is_empty() && *part != ".").next_back().unwrap_or("").to_owned()
}

/// Calea dintr-un URI ca `urlsplit(uri).path`, pentru URI-uri ASCII simple; `None` altfel.
fn uri_path(uri: &str) -> Option<String> {
    if !uri.bytes().all(|b| b.is_ascii_graphic()) {
        return None;
    }
    let without_fragment = uri.split('#').next()?;
    let without_query = without_fragment.split('?').next()?;
    let rest = match without_query.split_once(':') {
        Some((scheme, rest))
            if !scheme.is_empty()
                && scheme.as_bytes()[0].is_ascii_alphabetic()
                && scheme.bytes().all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b)) =>
        {
            rest
        }
        _ => without_query,
    };
    if let Some(after) = rest.strip_prefix("//") {
        if after.contains(['[', ']']) {
            return None;
        }
        return Some(after.find('/').map_or(String::new(), |i| after[i..].to_owned()));
    }
    Some(rest.to_owned())
}

/// `get_download_name`.
fn download_name(download: &Value) -> Option<Value> {
    let bittorrent = download.get("bittorrent").filter(|v| truthy(v)).cloned().unwrap_or(json!({}));
    let info = bittorrent.get("info").filter(|v| truthy(v)).cloned().unwrap_or(json!({}));
    if let Some(name) = info.get("name").filter(|v| truthy(v)) {
        return Some(name.clone());
    }
    let files = download.get("files").filter(|v| truthy(v)).cloned().unwrap_or(json!([]));
    if let Some(first) = files.as_array()?.first() {
        if let Some(path) = first.get("path").filter(|v| truthy(v)) {
            return Some(json!(path_name(path.as_str()?)));
        }
        let uris = first.get("uris").filter(|v| truthy(v)).cloned().unwrap_or(json!([]));
        if let Some(uri) = uris.as_array()?.first() {
            let text = uri.get("uri").cloned().unwrap_or(json!(""));
            let path = uri_path(text.as_str()?)?;
            if !path.is_empty() {
                return Some(json!(path_name(&path)));
            }
        }
    }
    Some(download.get("gid").cloned().unwrap_or(json!("Download")))
}

/// `serialize_download` (aria2).
fn serialize_aria2(download: &Value) -> Option<Value> {
    let total = py_int(download.get("totalLength"), 0)?;
    let completed = py_int(download.get("completedLength"), 0)?;
    let progress = if total > 0 { json!(round1(completed as f64 / total as f64 * 100.0)) } else { json!(0) };
    Some(json!({
        "engine": "aria2", "gid": download.get("gid")?, "name": download_name(download)?,
        "status": download.get("status"), "total_bytes": total, "completed_bytes": completed,
        "download_speed": py_int(download.get("downloadSpeed"), 0)?,
        "upload_speed": py_int(download.get("uploadSpeed"), 0)?,
        "progress": progress, "error_message": download.get("errorMessage"),
    }))
}

/// `serialize_transmission_download`.
fn serialize_transmission(download: &Value) -> Option<Value> {
    let status_number = py_int(download.get("status"), 0)?;
    let error_number = py_int(download.get("error"), 0)?;
    let percent = py_float(download.get("percent_done"), 0.0)?;
    let mut status = match status_number {
        0 => "paused",
        2 => "checking",
        4 => "active",
        6 => "seeding",
        _ => "waiting",
    };
    if status_number == 0 && percent >= 1.0 {
        status = "seed-paused";
    }
    if error_number != 0 {
        status = "error";
    }
    let total_value = [download.get("size_when_done"), download.get("total_size")]
        .into_iter()
        .flatten()
        .find(|v| truthy(v))
        .cloned()
        .unwrap_or(json!(0));
    let total = py_int(Some(&total_value), 0)?;
    let remaining = py_int(download.get("left_until_done"), 0)?;
    Some(json!({
        "engine": "transmission", "gid": download.get("hash_string")?,
        "name": download.get("name").cloned().unwrap_or(json!("Torrent")), "status": status,
        "total_bytes": total, "completed_bytes": (total - remaining).max(0),
        "download_speed": py_int(download.get("rate_download"), 0)?,
        "upload_speed": py_int(download.get("rate_upload"), 0)?,
        "progress": round1(percent * 100.0),
        "error_message": if error_number != 0 { download.get("error_string").cloned().unwrap_or(Value::Null) } else { Value::Null },
        "upload_ratio": py_float(download.get("upload_ratio"), 0.0)?,
        "peers_connected": py_int(download.get("peers_connected"), 0)?,
    }))
}

/// `transmission_is_enabled()`: `START_TRANSMISSION=true|false` din autostart.conf, implicit true.
/// `None`: fișierul există, dar nu poate fi citit (Python ar da 500).
fn transmission_enabled(data: &Path) -> Option<bool> {
    let text = match std::fs::read_to_string(data.join("autostart.conf")) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(true),
        Err(_) => return None,
    };
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim().eq_ignore_ascii_case("START_TRANSMISSION") {
            match value.trim().to_ascii_lowercase().as_str() {
                "true" => return Some(true),
                "false" => return Some(false),
                _ => {}
            }
        }
    }
    Some(true)
}

const ARIA2_FIELDS: [&str; 9] =
    ["gid", "status", "totalLength", "completedLength", "downloadSpeed", "uploadSpeed", "errorMessage", "files", "bittorrent"];

const TRANSMISSION_FIELDS: [&str; 13] = [
    "hash_string", "name", "status", "total_size", "size_when_done", "left_until_done", "percent_done",
    "rate_download", "rate_upload", "error", "error_string", "upload_ratio", "peers_connected",
];

/// `list_downloads`; `None`: răspunde Python.
async fn list(data: &Path) -> Option<Response> {
    let mut downloads = Vec::new();
    let mut aria2_state = "connected";
    let mut all = Vec::new();
    let mut failed = false;
    for (method, params) in [
        ("tellActive", vec![json!(ARIA2_FIELDS)]),
        ("tellWaiting", vec![json!(0), json!(100), json!(ARIA2_FIELDS)]),
        ("tellStopped", vec![json!(0), json!(100), json!(ARIA2_FIELDS)]),
    ] {
        match aria2(data, method, params).await {
            Ok(Some(Value::Array(items))) => all.extend(items),
            Ok(_) => return None,
            Err(_) => {
                failed = true;
                break;
            }
        }
    }
    if failed {
        aria2_state = "unavailable";
    } else {
        for download in &all {
            downloads.push(serialize_aria2(download)?);
        }
    }
    let enabled = transmission_enabled(data)?;
    let transmission_state = if enabled {
        match transmission("torrent_get", json!({"fields": TRANSMISSION_FIELDS})).await {
            Ok(result) => {
                // `result.get(...)` pe altceva decât un obiect: Python ar da 500.
                if !result.is_object() {
                    return None;
                }
                let torrents = match result.get("torrents") {
                    None => json!([]),
                    Some(value) => value.clone(),
                };
                for torrent in torrents.as_array()? {
                    downloads.push(serialize_transmission(torrent)?);
                }
                "connected"
            }
            Err(_) => "unavailable",
        }
    } else {
        "stopped"
    };
    Some(
        Json(json!({
            "count": downloads.len(), "downloads": downloads,
            "services": {"aria2": aria2_state, "transmission": transmission_state},
            "transmission": {"enabled": enabled, "online": transmission_state == "connected"},
        }))
        .into_response(),
    )
}

enum Route {
    List,
    Aria2(String, &'static str),
    Torrent(String, &'static str),
}

fn parse(method: &Method, path: &str) -> Option<Route> {
    if *method == Method::GET {
        return (path == "/api/downloads").then_some(Route::List);
    }
    let rest = path.strip_prefix("/api/downloads/")?;
    if rest.contains('%') {
        return None;
    }
    let parts: Vec<&str> = rest.split('/').collect();
    match (method.as_str(), parts.as_slice()) {
        ("POST", ["transmission", hash, action @ ("pause" | "resume")]) if !hash.is_empty() => {
            Some(Route::Torrent(hash.to_string(), if *action == "pause" { "pause" } else { "resume" }))
        }
        ("DELETE", ["transmission", hash]) if !hash.is_empty() => Some(Route::Torrent(hash.to_string(), "remove")),
        ("POST", [gid, action @ ("pause" | "resume")]) if !gid.is_empty() => {
            Some(Route::Aria2(gid.to_string(), if *action == "pause" { "pause" } else { "resume" }))
        }
        ("DELETE", [gid]) if !gid.is_empty() && !matches!(*gid, "transmission" | "torrent") => {
            Some(Route::Aria2(gid.to_string(), "remove"))
        }
        _ => None,
    }
}

fn conflict(message: String) -> Response {
    error(StatusCode::CONFLICT, &message)
}

async fn aria2_action(data: &Path, gid: &str, action: &str) -> Option<Response> {
    if gid.len() != 16 || !gid.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return Some(error(StatusCode::BAD_REQUEST, "Invalid download ID"));
    }
    let outcome = match action {
        "pause" => aria2(data, "pause", vec![json!(gid)]).await.map(|_| json!({"gid": gid, "status": "paused"})),
        "resume" => aria2(data, "unpause", vec![json!(gid)]).await.map(|_| json!({"gid": gid, "status": "active"})),
        _ => match aria2(data, "tellStatus", vec![json!(gid), json!(["status"])]).await {
            Err(message) => Err(message),
            Ok(result) => {
                // `status["status"]` lipsă: Python ar da 500 (nimic schimbat încă).
                let state = result.as_ref()?.get("status")?.clone();
                let method = if matches!(state.as_str(), Some("active" | "waiting" | "paused")) {
                    "forceRemove"
                } else {
                    "removeDownloadResult"
                };
                aria2(data, method, vec![json!(gid)]).await.map(|_| json!({"removed": gid}))
            }
        },
    };
    Some(match outcome {
        Ok(body) => Json(body).into_response(),
        Err(message) => conflict(message),
    })
}

async fn torrent_action(hash: &str, action: &str) -> Option<Response> {
    let hash = hash.to_lowercase();
    if hash.chars().count() != 40 || !hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        // `str.lower()` din Python poate diferi de Rust pentru litere non-ASCII; acolo răspunde Python.
        if !hash.is_ascii() {
            return None;
        }
        return Some(error(StatusCode::BAD_REQUEST, "Invalid torrent hash"));
    }
    let (method, params, body) = match action {
        "pause" => ("torrent_stop", json!({"ids": [hash]}), json!({"gid": hash, "status": "paused"})),
        "resume" => ("torrent_start", json!({"ids": [hash]}), json!({"gid": hash, "status": "active"})),
        _ => ("torrent_remove", json!({"ids": [hash], "delete_local_data": false}), json!({"removed": hash})),
    };
    Some(match transmission(method, params).await {
        Ok(_) => Json(body).into_response(),
        Err(message) => conflict(message),
    })
}

/// `Err(req)`: cererea merge la Python, neschimbată.
pub async fn handle(files: Arc<Files>, req: Request) -> Result<Response, Request> {
    let Some(route) = parse(req.method(), req.uri().path()) else {
        return Err(req);
    };
    let now = Utc::now();
    let Some(session) = files.web.session(req.headers(), now) else {
        return Err(req);
    };
    let (db, user_id) = (files.db.clone(), session.user_id);
    let user: Option<User> = blocking(move || find_user(&open(&db, false).ok()?, user_id)?).await;
    if !user.is_some_and(|user| user.active && user.role == "admin") {
        return Err(req);
    }
    let Some(data) = files.uploads.parent().map(Path::to_path_buf) else {
        return Err(req);
    };
    let response = match route {
        Route::List => list(&data).await,
        Route::Aria2(gid, action) => aria2_action(&data, &gid, action).await,
        Route::Torrent(hash, action) => torrent_action(&hash, action).await,
    };
    let Some(mut response) = response else {
        return Err(req);
    };
    refresh(&files, &session, now, &mut response);
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_rules() {
        assert_eq!(round1(2.0 / 3.0 * 100.0), 66.7);
        assert_eq!(py_int(Some(&json!("1048576")), 0), Some(1_048_576));
        assert_eq!(py_int(Some(&json!(12.9)), 0), Some(12));
        assert_eq!(py_int(Some(&json!("x")), 0), None);
        assert_eq!(path_name("/sdcard/Download/a/film.mkv"), "film.mkv");
        assert_eq!(path_name("dir/sub/"), "sub");
        assert_eq!(path_name("a/."), "a");
        assert_eq!(path_name("/"), "");
        assert_eq!(uri_path("https://ex.com/a/b.iso?x=1").as_deref(), Some("/a/b.iso"));
        assert_eq!(uri_path("https://ex.com").as_deref(), Some(""));
        assert_eq!(decode_chunked(b"3\r\nabc\r\n2\r\nde\r\n0\r\n\r\n").as_deref(), Some(&b"abcde"[..]));
        assert!(matches!(parse(&Method::POST, "/api/downloads/transmission/abc/pause"), Some(Route::Torrent(_, "pause"))));
        assert!(matches!(parse(&Method::POST, "/api/downloads/0123456789abcdef/resume"), Some(Route::Aria2(_, "resume"))));
        assert!(matches!(parse(&Method::POST, "/api/downloads/transmission/service"), None));
        assert!(matches!(parse(&Method::POST, "/api/downloads"), None));
    }
}
