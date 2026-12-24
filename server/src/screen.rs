//! Someone is touching the phone: the monitor phone reports that its screen was turned on, and adds
//! a picture to that alert or to a movement alert. The alert is sent first, so a slow camera never
//! delays it. Pictures stay on the phone, readable by administrators only, for at most 30 days.

use crate::{
    files::{Files, blocking, error, find_user, isoformat, open, refresh},
    push::device,
};
use axum::{
    Json,
    body::to_bytes,
    extract::Request,
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use chrono::{Duration as Span, Utc};
use rusqlite::params;
use serde_json::json;
use std::{
    io::Write as _,
    os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime},
};

const MAX_PHOTO: usize = 1024 * 1024;
const KEEP_PHOTOS: usize = 200;
const KEEP: Duration = Duration::from_secs(30 * 24 * 3600);
/// The app already waits between reports; this also holds for a misbehaving one.
const MIN_SECONDS: i64 = 20;

fn folder(files: &Files) -> PathBuf {
    files.db.with_file_name("screen-photos")
}

pub(crate) fn has_photo(files: &Files, event: i64) -> bool {
    folder(files).join(format!("{event}.jpg")).is_file()
}

fn store(folder: &Path, event: i64, photo: &[u8]) -> std::io::Result<()> {
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(folder)?;
    let path = folder.join(format!("{event}.jpg"));
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path)?;
    file.write_all(photo)
}

/// Keeps the newest pictures, at most 200 and at most 30 days old.
fn prune(folder: &Path) {
    let mut photos: Vec<(SystemTime, PathBuf)> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.path().extension().is_some_and(|e| e == "jpg"))
        .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
        .collect();
    photos.sort_by(|a, b| b.cmp(a));
    for (position, (modified, path)) in photos.into_iter().enumerate() {
        if position >= KEEP_PHOTOS || modified.elapsed().is_ok_and(|age| age > KEEP) {
            let _ = std::fs::remove_file(path);
        }
    }
}

async fn report(files: Arc<Files>, headers: HeaderMap) -> Response {
    let saved = blocking(move || {
        let db = open(&files.db, true).ok()?;
        let Some((id, name)) = device(&db, &headers) else {
            return Some(Err(()));
        };
        // The administrator lit it, from the browser.
        if crate::mirror::watching() {
            return Some(Ok(None));
        }
        let now = Utc::now();
        let key = format!("device:{id}:screen");
        let recent: bool = db
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM system_alert_events WHERE alert_key = ?1 AND created_at > ?2)",
                params![key, isoformat(now - Span::seconds(MIN_SECONDS))],
                |r| r.get(0),
            )
            .ok()?;
        if recent {
            return Some(Ok(None));
        }
        db.execute(
            "INSERT INTO system_alert_events (alert_key, category, severity, title, message, event_type, created_at)
             VALUES (?1, 'device', 'warning', 'The phone screen was turned on', ?2, 'triggered', ?3)",
            params![key, format!("Someone turned on the screen of {name}."), isoformat(now)],
        )
        .ok()?;
        Some(Ok(Some(db.last_insert_rowid())))
    })
    .await;
    match saved {
        Some(Ok(Some(event))) => (StatusCode::CREATED, Json(json!({"id": event}))).into_response(),
        Some(Ok(None)) => Json(json!({"id": null})).into_response(),
        Some(Err(())) => error(StatusCode::UNAUTHORIZED, "Monitor device authentication required"),
        None => error(StatusCode::SERVICE_UNAVAILABLE, "The database is not responding."),
    }
}

/// A phone may add one picture to its own alert, within two minutes.
async fn attach(files: Arc<Files>, req: Request, event: i64) -> Response {
    let (parts, body) = req.into_parts();
    let worker = files.clone();
    let owned = blocking(move || {
        let db = open(&worker.db, false).ok()?;
        let Some((id, _)) = device(&db, &parts.headers) else {
            return Some(None);
        };
        db.query_row(
            "SELECT EXISTS (SELECT 1 FROM system_alert_events WHERE id = ?1 AND created_at > ?2
                            AND alert_key IN (?3, ?4))",
            params![
                event,
                isoformat(Utc::now() - Span::minutes(2)),
                format!("device:{id}:screen"),
                format!("device:{id}:movement")
            ],
            |r| r.get::<_, bool>(0),
        )
        .ok()
        .map(Some)
    })
    .await;
    match owned {
        None => return error(StatusCode::SERVICE_UNAVAILABLE, "The database is not responding."),
        Some(None) => return error(StatusCode::UNAUTHORIZED, "Monitor device authentication required"),
        Some(Some(false)) => return error(StatusCode::NOT_FOUND, "This alert cannot receive a picture."),
        Some(Some(true)) => {}
    }
    let Ok(Ok(photo)) = tokio::time::timeout(Duration::from_secs(20), to_bytes(body, MAX_PHOTO)).await else {
        return error(StatusCode::PAYLOAD_TOO_LARGE, "The picture is too large.");
    };
    if !photo.starts_with(&[0xff, 0xd8, 0xff]) {
        return error(StatusCode::BAD_REQUEST, "The picture is not a JPEG file.");
    }
    let saved = blocking(move || {
        let folder = folder(&files);
        let result = store(&folder, event, &photo);
        prune(&folder);
        Some(result)
    })
    .await;
    match saved {
        Some(Ok(())) => (StatusCode::CREATED, Json(json!({"saved": true}))).into_response(),
        Some(Err(problem)) if problem.kind() == std::io::ErrorKind::AlreadyExists => {
            error(StatusCode::CONFLICT, "This alert already has a picture.")
        }
        _ => error(StatusCode::INSUFFICIENT_STORAGE, "The picture could not be saved."),
    }
}

async fn photo(files: Arc<Files>, req: Request, event: i64) -> Response {
    let now = Utc::now();
    let Some(session) = files.web.session(req.headers(), now) else {
        return error(StatusCode::UNAUTHORIZED, "Authentication required");
    };
    let (worker, user_id) = (files.clone(), session.user_id);
    let found = blocking(move || {
        let user = find_user(&*open(&worker.db, false).ok()?, user_id)?.filter(|u| u.active)?;
        let admin = user.role == "admin";
        Some((admin, admin.then(|| std::fs::read(folder(&worker).join(format!("{event}.jpg"))).ok()).flatten()))
    })
    .await;
    let mut response = match found {
        None => return error(StatusCode::UNAUTHORIZED, "Authentication required"),
        Some((false, _)) => error(StatusCode::FORBIDDEN, "Administrator access required"),
        Some((true, None)) => error(StatusCode::NOT_FOUND, "There is no picture for this alert."),
        Some((true, Some(bytes))) => ([(header::CONTENT_TYPE, "image/jpeg")], bytes).into_response(),
    };
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    refresh(&files, &session, now, &mut response);
    response
}

/// `POST /api/system/alerts/screen` and `POST /api/system/alerts/<id>/photo` for the paired phone,
/// `GET /api/system/alerts/<id>/photo` for administrators.
pub async fn handle(files: Arc<Files>, req: Request) -> Result<Response, Request> {
    let path = req.uri().path();
    if req.method() == Method::POST && path == "/api/system/alerts/screen" {
        return Ok(report(files, req.headers().clone()).await);
    }
    let event = path
        .strip_prefix("/api/system/alerts/")
        .and_then(|rest| rest.strip_suffix("/photo"))
        .filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|id| id.parse().ok());
    match (event, req.method().as_str()) {
        (Some(event), "GET") => Ok(photo(files, req, event).await),
        (Some(event), "POST") => Ok(attach(files, req, event).await),
        _ => Err(req),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_and_extra_pictures_are_removed() {
        let folder = std::env::temp_dir().join(format!("cloud-screen-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        for id in 0..(KEEP_PHOTOS as i64 + 3) {
            store(&folder, id, b"\xff\xd8\xff").unwrap();
        }
        let old = std::fs::File::options().write(true).open(folder.join("7.jpg")).unwrap();
        old.set_modified(SystemTime::now() - KEEP - Duration::from_secs(60)).unwrap();
        prune(&folder);
        assert!(!folder.join("7.jpg").exists());
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), KEEP_PHOTOS);
        std::fs::remove_dir_all(folder).unwrap();
    }
}
