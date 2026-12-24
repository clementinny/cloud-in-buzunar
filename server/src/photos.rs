//! Photos sent by the paired phone's own app, into its owner's media library.
//!
//! `GET /api/system/photos`: may this phone send photos, and at which addresses is the server
//! reachable (at home it also answers without the VPN). `POST /api/system/photos`: one photo, raw,
//! with its name and capture time in headers. Sending the same photo again changes nothing, so an
//! interrupted upload can always be repeated.

use crate::{
    files::{Files, Spooled, blocking, error, open, percent_decode, spool},
    media,
};
use axum::{
    Json,
    extract::Request,
    http::{HeaderMap, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const PATH: &str = "/api/system/photos";
const MAX_PHOTO: u64 = 200 * 1024 * 1024;
/// Only formats that every browser treats as a plain picture: never SVG, which can carry scripts.
const FORMATS: [&str; 8] = ["jpg", "jpeg", "png", "webp", "gif", "avif", "heic", "heif"];
const MAX_COPIES: usize = 200;

static STORE_LOCK: Mutex<()> = Mutex::new(());

/// The owner of the paired phone that signed this request.
fn owner(files: &Files, headers: &HeaderMap) -> Option<Option<i64>> {
    let db = open(&files.db, false).ok()?;
    let Some((device, _)) = crate::push::device(&db, headers) else {
        return Some(None);
    };
    db.query_row("SELECT user_id FROM monitor_devices WHERE id = ?1", params![device], |r| r.get(0)).optional().ok()
}

/// The HTTPS addresses from the proxy configuration (written by `configure-https.sh` with `%q`).
fn addresses(config: &str) -> Vec<String> {
    let value = |name: &str| {
        config
            .lines()
            .find_map(|line| line.trim().strip_prefix(name)?.strip_prefix('='))
            .map(|v| v.replace(['\\', '\'', '"'], ""))
            .unwrap_or_default()
    };
    let port = value("HTTPS_PORT").parse::<u16>().unwrap_or(8443);
    let hosts = format!("{} {}", value("HTTPS_HOST"), value("HTTPS_ADDITIONAL_HOSTS"));
    let mut found: Vec<String> = Vec::new();
    for host in hosts.split_whitespace() {
        let plain = host.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'));
        let address = format!("https://{host}:{port}");
        if plain && !host.starts_with("127.") && host != "localhost" && !found.contains(&address) {
            found.push(address);
        }
    }
    found
}

fn photo_name(headers: &HeaderMap) -> Result<String, &'static str> {
    let text = headers.get("x-photo-name").and_then(|v| v.to_str().ok()).unwrap_or_default();
    let decoded = percent_decode(text, false).ok_or("Invalid filename")?;
    let name = media::validate_media_name(Some(&Value::String(decoded))).unwrap_or(Err("Invalid filename"))?;
    if name.starts_with('.') || name.chars().any(|c| c.is_control() || c == ':') {
        return Err("Invalid filename");
    }
    Ok(name)
}

fn taken(headers: &HeaderMap) -> Option<SystemTime> {
    let millis: u64 = headers.get("x-photo-taken")?.to_str().ok()?.parse().ok()?;
    let time = UNIX_EPOCH + Duration::from_millis(millis);
    // 2000-01-01 up to tomorrow; anything else is a wrong clock.
    (millis > 946_684_800_000 && time < SystemTime::now() + Duration::from_secs(86_400)).then_some(time)
}

fn digest(path: &Path) -> std::io::Result<[u8; 32]> {
    let mut hash = Sha256::new();
    std::io::copy(&mut std::fs::File::open(path)?, &mut hash)?;
    Ok(hash.finalize().into())
}

/// Moves the photo into the library. An identical one is kept as it is; a different one with the
/// same name gets a number. `Ok(None)`: it was already there.
fn keep(temporary: &Path, root: &Path, name: &str, taken: Option<SystemTime>) -> std::io::Result<Option<String>> {
    let _guard = STORE_LOCK.lock().map_err(|_| std::io::Error::other("lock"))?;
    let size = std::fs::metadata(temporary)?.len();
    let (stem, extension) = name.rsplit_once('.').unwrap_or((name, ""));
    let mut own = None;
    for copy in 1..=MAX_COPIES {
        let candidate = if copy == 1 { name.to_owned() } else { format!("{stem} ({copy}).{extension}") };
        let destination = root.join(&candidate);
        match std::fs::symlink_metadata(&destination) {
            Err(problem) if problem.kind() == std::io::ErrorKind::NotFound => {
                if let Some(taken) = taken {
                    let _ = std::fs::OpenOptions::new().write(true).open(temporary)?.set_modified(taken);
                }
                std::fs::rename(temporary, &destination)?;
                return Ok(Some(candidate));
            }
            Err(problem) => return Err(problem),
            Ok(existing) if existing.is_file() && existing.len() == size => {
                let own = match own {
                    Some(own) => own,
                    None => *own.insert(digest(temporary)?),
                };
                if digest(&destination)? == own {
                    return Ok(None);
                }
            }
            Ok(_) => {}
        }
    }
    Err(std::io::ErrorKind::AlreadyExists.into())
}

async fn receive(files: Arc<Files>, req: Request, user: i64) -> Response {
    let headers = req.headers();
    let name = match photo_name(headers) {
        Ok(name) => name,
        Err(message) => return error(StatusCode::BAD_REQUEST, message),
    };
    let extension = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    if !FORMATS.contains(&extension.as_str()) {
        return error(StatusCode::UNSUPPORTED_MEDIA_TYPE, "This picture format is not accepted.");
    }
    let length = headers.get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()?.parse::<u64>().ok());
    let length = match length {
        Some(0) => return error(StatusCode::BAD_REQUEST, "The photo is empty."),
        Some(length) if length <= MAX_PHOTO => length,
        Some(_) => return error(StatusCode::PAYLOAD_TOO_LARGE, "The photo exceeds the 200 MB limit."),
        None => return error(StatusCode::LENGTH_REQUIRED, "The photo size is missing."),
    };
    let taken = taken(headers);
    let worker = files.clone();
    let prepared = blocking(move || {
        let (root, temporary) = (media::user_root(&worker, user)?, media::temp_dir(&worker, user)?);
        let space = media::enough_space(&temporary, length)?;
        Some((root, temporary, space))
    })
    .await;
    let (root, folder): (PathBuf, PathBuf) = match prepared {
        Some((_, _, false)) => return error(StatusCode::INSUFFICIENT_STORAGE, "There is not enough free space."),
        Some((root, folder, true)) => (root, folder),
        None => return error(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error"),
    };
    let spooled = Spooled(folder.join(format!("phone-{}.tmp", crate::backup::random_hex(8))));
    match spool(req.into_body(), &spooled.0, length).await {
        Some(true) => {}
        Some(false) => return error(StatusCode::BAD_REQUEST, "The upload was interrupted."),
        None => return error(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error"),
    }
    match blocking(move || Some(keep(&spooled.0, &root, &name, taken))).await {
        Some(Ok(Some(name))) => (StatusCode::CREATED, Json(json!({"saved": true, "name": name}))).into_response(),
        Some(Ok(None)) => Json(json!({"saved": false})).into_response(),
        _ => error(StatusCode::INTERNAL_SERVER_ERROR, "The photo could not be saved."),
    }
}

pub async fn handle(files: Arc<Files>, req: Request) -> Result<Response, Request> {
    if req.uri().path() != PATH || !matches!(*req.method(), Method::GET | Method::POST) {
        return Err(req);
    }
    let (worker, headers) = (files.clone(), req.headers().clone());
    let user = match blocking(move || owner(&worker, &headers)).await {
        Some(Some(user)) => user,
        Some(None) => return Ok(error(StatusCode::UNAUTHORIZED, "Monitor device authentication required")),
        None => return Ok(error(StatusCode::SERVICE_UNAVAILABLE, "The database is not responding.")),
    };
    if *req.method() == Method::POST {
        return Ok(receive(files, req, user).await);
    }
    let config = files.db.with_file_name("caddy").join("proxy.conf");
    let config = blocking(move || std::fs::read_to_string(config).ok()).await.unwrap_or_default();
    Ok(Json(json!({"enabled": true, "max_bytes": MAX_PHOTO, "addresses": addresses(&config)})).into_response())
}

/// Leftovers of uploads interrupted by a restart.
pub fn clean_up(data: &Path) {
    for user in std::fs::read_dir(data.join("media/.uploads")).into_iter().flatten().flatten() {
        for entry in std::fs::read_dir(user.path()).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if (name.starts_with("phone-") || name.starts_with("drive-")) && name.ends_with(".tmp") {
                let _ = std::fs::remove_file(entry.path());
                // A folder that was being copied on the network drive.
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_come_from_the_proxy_configuration() {
        let config = "HTTPS_HOST=192.0.2.10\nHTTPS_ADDITIONAL_HOSTS=100.64.0.9\\ 127.0.0.1\\ server.lan\nHTTPS_PORT=8443\n";
        assert_eq!(addresses(config), ["https://192.0.2.10:8443", "https://100.64.0.9:8443", "https://server.lan:8443"]);
        assert!(addresses("").is_empty());
        assert!(addresses("HTTPS_HOST=a/b\n").is_empty());
    }

    #[test]
    fn names_and_times_are_checked() {
        let headers = |name: &str, time: &str| {
            let mut headers = HeaderMap::new();
            headers.insert("x-photo-name", name.parse().unwrap());
            headers.insert("x-photo-taken", time.parse().unwrap());
            headers
        };
        assert_eq!(photo_name(&headers("20261223_%C8%99.jpg", "0")).unwrap(), "20261223_ș.jpg");
        for bad in ["", "..%2Fx.jpg", ".hidden.jpg", "a%0Ab.jpg", "a:b.jpg", "%"] {
            assert!(photo_name(&headers(bad, "0")).is_err(), "{bad}");
        }
        assert!(taken(&headers("a", "1798000000000")).is_none_or(|t| t < SystemTime::now() + Duration::from_secs(86_400)));
        assert!(taken(&headers("a", "5")).is_none() && taken(&headers("a", "99999999999999")).is_none());
    }
}
