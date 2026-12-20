//! Backup și migrare, partea de citire (etapa 7d): lista backup-urilor (cu manifestul din
//! fiecare arhivă), lista migrărilor și descărcarea arhivei de migrare și a checksumului,
//! ca app/backup.py și app/migration_admin.py.
//!
//! Verificarea, restaurarea, exportul și importul rulează scripturi, înlocuiesc baza de date
//! și repornesc Gunicorn, deci rămân în Python.

use crate::files::{Files, blocking, disposition_as, error, find_user, float_mtime, open, refresh, send_file, wanted};
use crate::status::python_iso;
use axum::{
    Json,
    extract::Request,
    http::{HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use chrono::Utc;
use serde_json::{Value, json};
use std::{
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
};

enum Route {
    Backups,
    Migrations,
    Download(String),
    Checksum(String),
}

fn parse(method: &Method, path: &str) -> Option<Route> {
    if *method != Method::GET {
        return None;
    }
    if path == "/api/admin/backups" {
        return Some(Route::Backups);
    }
    if path == "/api/admin/migrations" {
        return Some(Route::Migrations);
    }
    let rest = path.strip_prefix("/api/admin/migrations/")?;
    let (name, action) = rest.split_once('/')?;
    if name.is_empty() || name.contains('%') {
        return None;
    }
    match action {
        "download" => Some(Route::Download(name.to_owned())),
        "checksum" => Some(Route::Checksum(name.to_owned())),
        _ => None,
    }
}

/// `^cloud-in-buzunar-migration-\d{8}T\d{6}Z\.tar\.gz$` (cifre ASCII).
fn migration_name(name: &str) -> bool {
    let Some(stamp) = name.strip_prefix("cloud-in-buzunar-migration-").and_then(|n| n.strip_suffix(".tar.gz")) else {
        return false;
    };
    let bytes = stamp.as_bytes();
    bytes.len() == 16
        && bytes[..8].iter().all(u8::is_ascii_digit)
        && bytes[8] == b'T'
        && bytes[9..15].iter().all(u8::is_ascii_digit)
        && bytes[15] == b'Z'
}

fn sorted_by_mtime(mut paths: Vec<(PathBuf, f64)>) -> Vec<PathBuf> {
    // `sort(key=mtime, reverse=True)`: stabil, deci egalitățile își păstrează ordinea din director.
    paths.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    paths.into_iter().map(|(path, _)| path).collect()
}

/// Truthiness din Python pentru `bool(manifest.get(...))`.
fn truthy(value: Option<&Value>) -> bool {
    value.is_some_and(crate::downloads::truthy)
}

/// Manifestul ca `tarfile.getmember("manifest.json")`: ultimul membru cu acest nume.
/// `Ok(None)`: manifest lipsă sau invalid (Python marchează `manifest_invalid`).
/// `Err(())`: arhiva nu poate fi citită sau manifestul nu e obiect. Python tratează diferit
/// tipurile de erori gzip/tar (unele ajung la 500, de exemplu `EOFError`), deci răspunde Python.
fn manifest(archive: &Path) -> Result<Option<serde_json::Map<String, Value>>, ()> {
    let file = std::fs::File::open(archive).map_err(|_| ())?;
    let mut reader = tar::Archive::new(flate2::read::GzDecoder::new(file));
    let entries = reader.entries().map_err(|_| ())?;
    let mut last: Option<Option<Vec<u8>>> = None;
    for entry in entries {
        let mut entry = entry.map_err(|_| ())?;
        let path = entry.path().map_err(|_| ())?;
        if path.as_os_str() != "manifest.json" {
            continue;
        }
        let kind = entry.header().entry_type();
        let regular = kind.is_file() || kind.is_contiguous() || kind == tar::EntryType::GNUSparse;
        let size = entry.header().size().unwrap_or(u64::MAX);
        if !regular || size > 1024 * 1024 {
            last = Some(None);
            continue;
        }
        let mut data = Vec::new();
        entry.read_to_end(&mut data).map_err(|_| ())?;
        last = Some(Some(data));
    }
    match last {
        Some(Some(data)) => match serde_json::from_slice::<Value>(&data) {
            Ok(Value::Object(map)) => Ok(Some(map)),
            Ok(_) => Err(()),
            Err(_) => Ok(None),
        },
        _ => Ok(None),
    }
}

/// `get_backup_records()`.
fn backups(data: &Path) -> Option<Response> {
    let directory = data.join("backups");
    let mut found = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&directory) {
        for entry in entries {
            let entry = entry.ok()?;
            let name = entry.file_name().into_string().ok()?;
            if name.starts_with("cloud-in-buzunar-") && name.ends_with(".tar.gz") {
                let meta = std::fs::metadata(entry.path()).ok()?;
                found.push((entry.path(), float_mtime(&meta)));
            }
        }
    }
    let mut records = Vec::new();
    for archive in sorted_by_mtime(found) {
        let meta = std::fs::metadata(&archive).ok()?;
        let name = archive.file_name()?.to_str()?.to_owned();
        let checksum = PathBuf::from(format!("{}.sha256", archive.to_str()?));
        let mut record = json!({
            "name": name, "size_bytes": meta.len(), "modified_at": python_iso(float_mtime(&meta))?,
            "checksum_available": std::fs::metadata(&checksum).is_ok_and(|m| m.is_file()),
            "created_at": null, "uploads_included": null, "message_encryption_key_included": null,
        });
        match manifest(&archive) {
            Ok(Some(manifest)) => {
                record["created_at"] = manifest.get("created_at").cloned().unwrap_or(Value::Null);
                record["uploads_included"] = json!(truthy(manifest.get("uploads_included")));
                record["message_encryption_key_included"] = json!(truthy(manifest.get("message_encryption_key_included")));
            }
            Ok(None) => record["manifest_invalid"] = json!(true),
            Err(()) => return None,
        }
        records.push(record);
    }
    Some(Json(json!({"count": records.len(), "backups": records})).into_response())
}

fn migrations_dir(data: &Path) -> Option<PathBuf> {
    Some(data.parent()?.join("cloud-in-buzunar-migrations"))
}

/// `migration_record(archive)`; `None`: checksum cu text invalid UTF-8 (Python ar da 500).
fn migration_record(archive: &Path) -> Option<Value> {
    let name = archive.file_name()?.to_str()?;
    let checksum_path = PathBuf::from(format!("{}.sha256", archive.to_str()?));
    let mut checksum = Value::Null;
    let plain_file = std::fs::symlink_metadata(&checksum_path).is_ok_and(|m| m.is_file());
    if plain_file {
        let text = String::from_utf8(std::fs::read(&checksum_path).ok()?).ok()?;
        let fields: Vec<&str> = text.split_whitespace().collect();
        if fields.len() == 2 && fields[1] == name && fields[0].len() == 64 && fields[0].bytes().all(|b| b.is_ascii_hexdigit()) {
            checksum = json!(fields[0].to_lowercase());
        }
    }
    let meta = std::fs::metadata(archive).ok()?;
    Some(json!({"name": name, "size_bytes": meta.len(), "created_at": python_iso(float_mtime(&meta))?, "sha256": checksum}))
}

fn migrations(data: &Path) -> Option<Response> {
    let directory = migrations_dir(data)?;
    let mut found = Vec::new();
    if std::fs::metadata(&directory).is_ok_and(|m| m.is_dir()) {
        for entry in std::fs::read_dir(&directory).ok()? {
            let entry = entry.ok()?;
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if !name.starts_with("cloud-in-buzunar-migration-") || !name.ends_with(".tar.gz") {
                continue;
            }
            if !name.is_ascii() {
                return None;
            }
            let plain = std::fs::symlink_metadata(entry.path()).is_ok_and(|m| m.is_file());
            if plain && migration_name(&name) {
                found.push((entry.path(), float_mtime(&std::fs::metadata(entry.path()).ok()?)));
            }
        }
    }
    let records = sorted_by_mtime(found).iter().map(|path| migration_record(path)).collect::<Option<Vec<_>>>()?;
    Some(Json(json!({"count": records.len(), "migrations": records})).into_response())
}

/// `resolve_migration_path(name)`.
fn resolve_migration(data: &Path, name: &str) -> Result<PathBuf, Response> {
    if !migration_name(name) {
        return Err(error(StatusCode::BAD_REQUEST, "Numele migrării este invalid."));
    }
    let missing = || error(StatusCode::NOT_FOUND, "Arhiva de migrare nu există.");
    let directory = migrations_dir(data).ok_or_else(missing)?;
    let candidate = directory.join(name);
    if std::fs::symlink_metadata(&candidate).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(missing());
    }
    let root = std::fs::canonicalize(&directory).map_err(|_| missing())?;
    let archive = std::fs::canonicalize(&candidate).map_err(|_| missing())?;
    if archive.parent() != Some(root.as_path()) || !std::fs::metadata(&archive).is_ok_and(|m| m.is_file()) {
        return Err(missing());
    }
    Ok(archive)
}

async fn download(data: &Path, name: &str, checksum: bool, headers: &axum::http::HeaderMap) -> Option<Response> {
    let archive = match resolve_migration(data, name) {
        Ok(archive) => archive,
        Err(response) => return Some(response),
    };
    let (path, mime) = if checksum {
        let path = PathBuf::from(format!("{}.sha256", archive.to_str()?));
        if !std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file()) {
            return Some(error(StatusCode::NOT_FOUND, "Checksumul migrării lipsește."));
        }
        (path, "text/plain; charset=utf-8")
    } else {
        (archive, "application/gzip")
    };
    let file_name = path.file_name()?.to_str()?.to_owned();
    let wanted = wanted(headers)?;
    let mut response = send_file(&path, path.to_str()?, mime, Some(&disposition_as("attachment", &file_name)), &wanted).await?;
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Some(response)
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
    let user = blocking(move || find_user(&open(&db, false).ok()?, user_id)?).await;
    if !user.is_some_and(|u| u.active && u.role == "admin") {
        return Err(req);
    }
    let Some(data) = files.uploads.parent().map(Path::to_path_buf) else {
        return Err(req);
    };
    let response = match route {
        Route::Backups => blocking(move || backups(&data)).await,
        Route::Migrations => blocking(move || migrations(&data)).await,
        Route::Download(name) => download(&data, &name, false, req.headers()).await,
        Route::Checksum(name) => download(&data, &name, true, req.headers()).await,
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
    fn names_and_routes() {
        assert!(migration_name("cloud-in-buzunar-migration-20260912T155030Z.tar.gz"));
        assert!(!migration_name("cloud-in-buzunar-migration-2026091T155030Z.tar.gz"));
        assert!(!migration_name("cloud-in-buzunar-migration-20260912T155030Z.tar"));
        assert!(matches!(parse(&Method::GET, "/api/admin/migrations/x/download"), Some(Route::Download(_))));
        assert!(matches!(parse(&Method::POST, "/api/admin/migrations"), None));
        assert!(matches!(parse(&Method::POST, "/api/admin/backups/x/verify"), None));
    }
}
