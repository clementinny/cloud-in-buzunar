//! Backup și migrare, ca app/backup_admin.py și app/migration_admin.py: listele și descărcările
//! (etapa 7d), verificarea și restaurarea backup-urilor, exportul, importul și restaurarea
//! migrărilor (etapa 8f, cu backup.rs și migrate.rs).

use crate::files::{Files, blocking, disposition_as, error, find_user, float_mtime, open, refresh, send_file, wanted};
use crate::status::python_iso;
use axum::{
    Json,
    extract::Request,
    http::{HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use chrono::Utc;
use serde_json::{Map, Value, json};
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
    Verify(String),
    Restore(String),
    Export,
    Import,
    MigrationRestore(String),
}

fn parse(method: &Method, path: &str) -> Option<Route> {
    if *method == Method::POST {
        if path == "/api/admin/migrations" {
            return Some(Route::Export);
        }
        if path == "/api/admin/migrations/imports" {
            return Some(Route::Import);
        }
        let (prefix, rest) = if let Some(rest) = path.strip_prefix("/api/admin/backups/") {
            ("backups", rest)
        } else {
            ("migrations", path.strip_prefix("/api/admin/migrations/")?)
        };
        let (name, action) = rest.split_once('/')?;
        if name.is_empty() || name.contains('%') {
            return None;
        }
        return match (prefix, action) {
            ("backups", "verify") => Some(Route::Verify(name.to_owned())),
            ("backups", "restore") => Some(Route::Restore(name.to_owned())),
            ("migrations", "restore") => Some(Route::MigrationRestore(name.to_owned())),
            _ => None,
        };
    }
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
            // Arhivă coruptă după primul membru: excepție netratată în Python (500).
            Err(()) => return Some(crate::fallback::server_error()),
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
        return Err(error(StatusCode::BAD_REQUEST, "The migration name is invalid."));
    }
    let missing = || error(StatusCode::NOT_FOUND, "The migration archive does not exist.");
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
            return Some(error(StatusCode::NOT_FOUND, "The migration checksum is missing."));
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
    let user = blocking(move || find_user(&*open(&db, false).ok()?, user_id)?).await;
    if !user.is_some_and(|u| u.active && u.role == "admin") {
        return Err(req);
    }
    let Some(data) = files.uploads.parent().map(Path::to_path_buf) else {
        return Err(req);
    };
    let response = match route {
        Route::Verify(_) | Route::Restore(_) | Route::Export | Route::Import | Route::MigrationRestore(_) => {
            let mut response = write_route(&files, &data, route, req).await?;
            refresh(&files, &session, now, &mut response);
            return Ok(response);
        }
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

// ------------------------------------------------------------------ etapa 8f

/// `MIGRATION_LOCK`: o singură operație de migrare odată (ca în fiecare proces Gunicorn).
static MIGRATION_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn busy() -> Response {
    error(StatusCode::CONFLICT, "A migration operation is already in progress.")
}

/// `request.get_json(silent=True)`: `None` dacă tipul nu e JSON sau corpul nu se poate citi.
fn silent_json(headers: &axum::http::HeaderMap, body: &[u8]) -> Option<Value> {
    let mime = headers.get(header::CONTENT_TYPE)?.to_str().ok()?.split(';').next()?.trim().to_ascii_lowercase();
    if mime != "application/json" && !(mime.starts_with("application/") && mime.ends_with("+json")) {
        return None;
    }
    serde_json::from_slice(body).ok()
}

fn schedule_gunicorn_reload() {
    let project = std::env::current_dir().unwrap_or_default();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        let _ = tokio::task::spawn_blocking(move || crate::backup::reload_gunicorn(&project)).await;
    });
}

fn service_script() -> std::path::PathBuf {
    std::env::current_dir().unwrap_or_default().join("scripts").join("cloud-services.sh")
}

/// `run_service_command(command)`.
async fn service(command: &str) -> bool {
    let run = tokio::process::Command::new(service_script()).arg(command).stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).kill_on_drop(true).status();
    matches!(tokio::time::timeout(std::time::Duration::from_secs(30), run).await, Ok(Ok(status)) if status.success())
}

/// `schedule_migration_restart()`: proces separat, care supraviețuiește repornirii serverului.
fn schedule_migration_restart(data: &Path) {
    use std::os::unix::process::CommandExt;
    let log = data.join("logs").join("migration-admin.log");
    let _ = std::fs::create_dir_all(data.join("logs"));
    let Ok(output) = std::fs::OpenOptions::new().create(true).append(true).open(&log) else {
        return;
    };
    let Ok(errors) = output.try_clone() else {
        return;
    };
    let mut command = std::process::Command::new(service_script());
    command.arg("migration-restart").stdin(std::process::Stdio::null()).stdout(output).stderr(errors);
    unsafe {
        command.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    if let Ok(mut child) = command.spawn() {
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
}

fn backup_failure(failure: crate::backup::Failure) -> Option<Response> {
    use crate::backup::Failure;
    Some(match failure {
        Failure::NotFound(m) => error(StatusCode::NOT_FOUND, &m),
        Failure::Invalid(m) => error(StatusCode::BAD_REQUEST, &m),
        Failure::InProgress(m) => error(StatusCode::CONFLICT, &m),
        Failure::Restore(m) => error(StatusCode::INTERNAL_SERVER_ERROR, &m),
        Failure::Python => return None,
    })
}

/// `parse_export_options(payload)`.
fn export_options(payload: Option<Value>) -> Result<crate::migrate::Include, &'static str> {
    let map = match payload {
        None => Map::new(),
        Some(Value::Object(map)) => map,
        Some(_) => return Err("The request body must be JSON."),
    };
    if map.keys().any(|k| !matches!(k.as_str(), "models" | "media" | "recordings")) {
        return Err("The request contains unknown options.");
    }
    let flag = |name: &str| match map.get(name) {
        None => Ok(false),
        Some(Value::Bool(flag)) => Ok(*flag),
        Some(_) => Err("The migration options must be true or false."),
    };
    Ok(crate::migrate::include(flag("models")?, flag("media")?, flag("recordings")?))
}

/// Partea de scriere; `Err(req)`: răspunde Python (nimic scris).
async fn write_route(files: &Arc<Files>, data: &Path, route: Route, req: Request) -> Result<Response, Request> {
    if let Route::Import = route {
        return import(files, data, req).await;
    }
    let (parts, body) = crate::auth::buffer(req).await?;
    let back = |parts: axum::http::request::Parts, body: axum::body::Bytes| Err(Request::from_parts(parts, axum::body::Body::from(body)));
    let payload = silent_json(&parts.headers, &body);
    let data = data.to_path_buf();
    match route {
        Route::Verify(name) => {
            let outcome = blocking(move || Some(crate::backup::verify(&data, &name))).await;
            match outcome {
                Some(Ok(result)) => Ok(Json(json!({"status": "verified", "backup": result})).into_response()),
                Some(Err(failure)) => match backup_failure(failure) {
                    Some(response) => Ok(response),
                    None => back(parts, body),
                },
                None => back(parts, body),
            }
        }
        Route::Restore(name) => {
            let Some(Value::Object(payload)) = payload else {
                return Ok(error(StatusCode::BAD_REQUEST, "Expected JSON body"));
            };
            if payload.get("confirmation") != Some(&Value::String(name.clone())) {
                return Ok(error(StatusCode::BAD_REQUEST, "The confirmation does not match the backup name."));
            }
            let outcome = blocking(move || Some(crate::backup::restore(&data, &name, crate::backup::DEFAULT_KEEP))).await;
            match outcome {
                Some(Ok(result)) => {
                    schedule_gunicorn_reload();
                    let mut body = json!({"status": "restored", "restart_scheduled": true});
                    if let (Some(target), Value::Object(extra)) = (body.as_object_mut(), result) {
                        target.extend(extra);
                    }
                    Ok(Json(body).into_response())
                }
                Some(Err(failure)) => match backup_failure(failure) {
                    Some(response) => Ok(response),
                    None => back(parts, body),
                },
                None => back(parts, body),
            }
        }
        Route::Export => {
            let wanted = match export_options(payload) {
                Ok(wanted) => wanted,
                Err(message) => return Ok(error(StatusCode::BAD_REQUEST, message)),
            };
            let Ok(_guard) = MIGRATION_LOCK.try_lock() else {
                return Ok(busy());
            };
            let worker = data.clone();
            let outcome = blocking(move || {
                let output = crate::migrate::default_export_path(&worker, "cloud-in-buzunar-migration");
                Some(crate::migrate::create_export(&worker, &output, &wanted, false, false))
            })
            .await;
            match outcome {
                Some(Ok(result)) => {
                    let name = std::path::Path::new(result["archive"].as_str().unwrap_or("")).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    let record = resolve_migration(&data, &name).ok().and_then(|archive| migration_record(&archive));
                    match record {
                        Some(record) => Ok((StatusCode::CREATED, Json(json!({"status": "created", "migration": record}))).into_response()),
                        None => Ok(error(StatusCode::INTERNAL_SERVER_ERROR, "Export failed: The migration archive does not exist.")),
                    }
                }
                Some(Err(crate::migrate::Problem::Message(message))) => {
                    Ok(error(StatusCode::INTERNAL_SERVER_ERROR, &format!("Export failed: {message}")))
                }
                _ => Ok(error(StatusCode::INTERNAL_SERVER_ERROR, "Export failed: The archive cannot be opened safely.")),
            }
        }
        Route::MigrationRestore(name) => {
            let Some(Value::Object(payload)) = payload else {
                return Ok(error(StatusCode::BAD_REQUEST, "The request body must be JSON."));
            };
            if payload.get("confirmation") != Some(&Value::String(name.clone())) {
                return Ok(error(StatusCode::BAD_REQUEST, "The confirmation does not match the exact archive name."));
            }
            let archive = match resolve_migration(&data, &name) {
                Ok(archive) => archive,
                Err(response) => return Ok(response),
            };
            let Ok(_guard) = MIGRATION_LOCK.try_lock() else {
                return Ok(busy());
            };
            let watchdog_stopped = service("watchdog-stop").await;
            let worker = data.clone();
            let outcome = blocking(move || {
                let result = crate::migrate::restore_export(&worker, &archive, Some(&name), false);
                if result.is_ok() {
                    if let Err(problem) = crate::db_init::initialize(&worker) {
                        return Some(Err(crate::migrate::Problem::Message(problem)));
                    }
                    schedule_migration_restart(&worker);
                }
                Some(result)
            })
            .await;
            match outcome {
                Some(Ok(result)) => {
                    let safety = std::path::Path::new(result["safety_archive"].as_str().unwrap_or("")).file_name().map(|n| n.to_string_lossy().into_owned());
                    Ok(Json(json!({
                        "status": "restored",
                        "restart_scheduled": true,
                        "safety_archive": safety,
                        "application_safety_backup": result["application_safety_backup"],
                        "restored_backup": result["restored_backup"],
                    }))
                    .into_response())
                }
                failed => {
                    if watchdog_stopped {
                        service("watchdog-start").await;
                    }
                    let message = match failed {
                        Some(Err(crate::migrate::Problem::Message(message))) => message,
                        _ => "The archive cannot be opened safely.".into(),
                    };
                    Ok(error(StatusCode::INTERNAL_SERVER_ERROR, &format!("Restore failed: {message}")))
                }
            }
        }
        _ => back(parts, body),
    }
}

/// `POST /api/admin/migrations/imports`: încărcarea, verificarea și instalarea unei arhive.
async fn import(files: &Arc<Files>, data: &Path, req: Request) -> Result<Response, Request> {
    let headers = req.headers();
    let Some(boundary) = crate::files::multipart_boundary(headers) else {
        return Err(req);
    };
    const LIMIT: u64 = 8 * 1024 * 1024 * 1024 + 2 * 1024 * 1024;
    let length = match headers.get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()?.parse::<u64>().ok()) {
        Some(length) if length <= LIMIT && !headers.contains_key(header::TRANSFER_ENCODING) => length,
        _ => return Err(req),
    };
    let runtime = data.join("runtime");
    if std::fs::create_dir_all(&runtime).is_err() {
        return Err(req);
    }
    let spooled = crate::files::Spooled(runtime.join(format!("rust-migration-{}", crate::backup::random_hex(8))));
    let (parts, body) = req.into_parts();
    match crate::files::spool(body, &spooled.0, length).await {
        Some(true) => {}
        Some(false) => return Ok(error(StatusCode::BAD_REQUEST, "Bad Request")),
        None => return Ok(error(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error")),
    }
    let _ = files;
    let guard = MIGRATION_LOCK.try_lock();
    let reply = match guard {
        Err(_) => Some(busy()),
        Ok(_guard) => {
            let (worker, path) = (data.to_path_buf(), spooled.0.clone());
            blocking(move || import_reply(&worker, &path, &boundary, length)).await
        }
    };
    match reply {
        Some(response) => Ok(response),
        None => {
            let Ok(handle) = tokio::fs::File::open(&spooled.0).await else {
                return Ok(error(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error"));
            };
            drop(spooled);
            let body = axum::body::Body::from_stream(tokio_util::io::ReaderStream::with_capacity(handle, 256 * 1024));
            Err(Request::from_parts(parts, body))
        }
    }
}

fn import_reply(data: &Path, spooled: &Path, boundary: &[u8], length: u64) -> Option<Response> {
    use std::io::{Read, Seek, SeekFrom};
    let bad = |message: &str| Some(error(StatusCode::BAD_REQUEST, message));
    let (fields, file) = crate::files::parse_form(spooled, boundary, length, &[], "archive")?;
    let Some((filename, start, end)) = file else {
        return bad("Select the portable archive.");
    };
    if filename.contains('/') || !migration_name(&filename) {
        return bad("Select a CloudInBuzunar archive with its original name.");
    }
    let name = filename;
    let mut expected = None;
    let given = fields.get("sha256").map(String::as_str).unwrap_or("");
    if !given.is_empty() {
        let pieces: Vec<&str> = given.split(crate::html_text::is_space).filter(|p| !p.is_empty()).collect();
        if !(1..=2).contains(&pieces.len()) {
            return bad("The SHA-256 checksum has an invalid format.");
        }
        if pieces.len() == 2 && pieces[1].trim_start_matches('*') != name {
            return bad("The checksum belongs to another archive.");
        }
        let checksum = crate::html_text::lower(pieces[0]);
        if checksum.len() != 64 || !checksum.bytes().all(|b| b.is_ascii_hexdigit()) {
            return bad("The SHA-256 checksum must have 64 hexadecimal characters.");
        }
        expected = Some(checksum);
    }
    let size = end - start;
    if size > 8 * 1024 * 1024 * 1024 {
        return bad("The archive exceeds the 8 GB limit.");
    }
    if size == 0 {
        return bad("The uploaded archive is empty.");
    }
    let directory = crate::migrate::migrations_dir(data);
    std::fs::create_dir_all(&directory).ok()?;
    let _ = std::fs::set_permissions(&directory, std::os::unix::fs::PermissionsExt::from_mode(0o700));
    let temporary = directory.join(format!(".{name}.upload-{}", crate::backup::random_hex(16)));
    struct Remove(std::path::PathBuf);
    impl Drop for Remove {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let cleanup = Remove(temporary.clone());
    {
        let mut input = std::fs::File::open(spooled).ok()?;
        input.seek(SeekFrom::Start(start)).ok()?;
        let mut output = std::fs::OpenOptions::new().write(true).create_new(true).open(&temporary).ok()?;
        std::io::copy(&mut input.take(size), &mut output).ok()?;
    }
    let checksum = crate::backup::sha256_file(&temporary).ok()?;
    if expected.as_ref().is_some_and(|e| *e != checksum) {
        return bad("The SHA-256 checksum does not match the uploaded archive.");
    }
    let manifest = match crate::migrate::verify_archive(&temporary, None) {
        Ok(manifest) => manifest,
        Err(crate::migrate::Problem::Message(message)) => return bad(&format!("Archive verification failed: {message}")),
        Err(crate::migrate::Problem::Python) => return None,
    };
    // `install_verified_archive`.
    let destination = directory.join(&name);
    if let Ok(meta) = std::fs::symlink_metadata(&destination) {
        if meta.file_type().is_symlink() || !meta.is_file() {
            return bad("The archive destination is not safe.");
        }
        if crate::backup::sha256_file(&destination).ok()? != checksum {
            return Some(error(StatusCode::CONFLICT, "A different archive with the same name already exists."));
        }
    } else {
        std::fs::rename(&temporary, &destination).ok()?;
        let _ = std::fs::set_permissions(&destination, std::os::unix::fs::PermissionsExt::from_mode(0o600));
    }
    drop(cleanup);
    let checksum_path = std::path::PathBuf::from(format!("{}.sha256", destination.display()));
    std::fs::write(&checksum_path, format!("{checksum}  {name}\n")).ok()?;
    let _ = std::fs::set_permissions(&checksum_path, std::os::unix::fs::PermissionsExt::from_mode(0o600));
    let record = migration_record(&destination)?;
    Some(
        (
            StatusCode::CREATED,
            Json(json!({
                "status": "verified",
                "migration": record,
                "manifest": {
                    "created_at": manifest.get("created_at").cloned().unwrap_or(Value::Null),
                    "file_count": manifest.get("files").and_then(Value::as_array).map_or(0, Vec::len),
                    "optional_content": manifest.get("optional_content").cloned().unwrap_or(json!({})),
                },
            })),
        )
            .into_response(),
    )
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
        assert!(matches!(parse(&Method::POST, "/api/admin/migrations"), Some(Route::Export)));
        assert!(matches!(parse(&Method::POST, "/api/admin/backups/x/verify"), Some(Route::Verify(_))));
        assert!(matches!(parse(&Method::POST, "/api/admin/backups/x/restore"), Some(Route::Restore(_))));
        assert!(matches!(parse(&Method::POST, "/api/admin/migrations/imports"), Some(Route::Import)));
        assert!(matches!(parse(&Method::POST, "/api/admin/migrations/x/restore"), Some(Route::MigrationRestore(_))));
    }
}
