//! Biblioteca media (etapa 6a): listă, redare în flux, ștergere, încărcare simplă (multipart)
//! și încărcarea reluabilă pe bucăți (`/api/media/uploads`), cu aceleași reguli ca app/media.py.
//!
//! `owner_id` (doar administrator) alege biblioteca altui utilizator, ca
//! `get_requested_media_user`. Orice caz neobișnuit merge la Python înainte de orice scriere;
//! singura excepție e curățarea încărcărilor vechi, care e idempotentă (Python o repetă la fel).

use crate::files::{
    Files, Spooled, UPLOAD_LIMIT, User, blocking, content_type, disposition_as, error, find_user, float_mtime,
    guess_type_encoded, multipart_boundary, open, parse_multipart, percent_decode, query_param, refresh,
    relative_posix, resolve, send_file, spool, wanted,
};
use axum::{
    Json,
    body::{Body, to_bytes},
    extract::Request,
    http::{HeaderMap, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use chrono::Utc;
use serde_json::{Map, Value, json};
use std::{
    io::Write as _,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};

const MAX_FILE_SIZE: u64 = 50 * 1024 * 1024 * 1024;
const MAX_CHUNK_SIZE: u64 = 20 * 1024 * 1024;
pub(crate) const MINIMUM_FREE_SPACE: u64 = 512 * 1024 * 1024;
const STALE_UPLOAD_SECONDS: u64 = 7 * 24 * 60 * 60;
const EXISTS: &str = "A file with this name already exists.";
const NO_SPACE: &str = "There is not enough free space.";

/// `MEDIA_UPLOAD_LOCK`: o singură operație pe fișierele temporare odată.
static UPLOAD_LOCK: Mutex<()> = Mutex::new(());

enum Route {
    List,
    Stream(String),
    Delete(String),
    Upload,
    Init,
    Chunk(String),
    Complete(String),
}

fn parse(method: &Method, path: &str) -> Option<Route> {
    let entry = |rest: &str| percent_decode(rest, false);
    let upload_id = |rest: &str| (!rest.is_empty() && !rest.contains(['/', '%'])).then(|| rest.to_owned());
    match method.as_str() {
        "GET" if path == "/api/media" => Some(Route::List),
        "GET" => Some(Route::Stream(entry(path.strip_prefix("/api/media/")?)?)),
        "DELETE" => Some(Route::Delete(entry(path.strip_prefix("/api/media/")?)?)),
        "POST" if path == "/api/media" => Some(Route::Upload),
        "POST" if path == "/api/media/uploads" => Some(Route::Init),
        "POST" => {
            let rest = path.strip_prefix("/api/media/uploads/")?.strip_suffix("/complete")?;
            Some(Route::Complete(upload_id(rest)?))
        }
        "PUT" => Some(Route::Chunk(upload_id(path.strip_prefix("/api/media/uploads/")?)?)),
        _ => None,
    }
}

/// `validate_media_name`; `None`: caractere pe care `str.strip()` le tratează altfel.
pub(crate) fn validate_media_name(value: Option<&Value>) -> Option<Result<String, &'static str>> {
    let Some(Value::String(name)) = value else {
        return Some(Err("Invalid filename"));
    };
    let name = crate::html_text::strip(name);
    Some(if name.is_empty() {
        Err("Filename cannot be empty")
    } else if matches!(name, "." | "..") {
        Err("Invalid filename")
    } else if name.contains(['/', '\\', '\0']) {
        Err("Filename contains invalid characters")
    } else if name.len() > 200 {
        Err("Filename is too long")
    } else {
        Ok(name.to_owned())
    })
}

/// `detect_media_type(name)`: (tipul media, tipul MIME); `None` pentru nume cu `:`
/// (pe care `mimetypes` le citește ca URL-uri).
pub(crate) fn detect(name: &str) -> Option<(Option<&'static str>, Option<&'static str>)> {
    if name.contains(':') {
        return None;
    }
    let mime = guess_type_encoded(name).0;
    let kind = mime.and_then(|m| {
        ["image", "audio", "video"].into_iter().find(|kind| m.starts_with(&format!("{kind}/")))
    });
    Some((kind, mime))
}

fn serialize(path: &Path, root: &Path) -> Option<Value> {
    let name = path.file_name()?.to_str()?;
    let (kind, mime) = detect(name)?;
    let meta = std::fs::metadata(path).ok()?;
    Some(json!({
        "name": name, "path": relative_posix(root, path)?, "media_type": kind, "mime_type": mime,
        "size_bytes": meta.len(), "modified_at": float_mtime(&meta),
    }))
}

fn media_dir(files: &Files) -> Option<PathBuf> {
    Some(files.uploads.parent()?.join("media"))
}

/// `get_user_media_dir(user).resolve()` (dosarul se creează, ca în Python).
pub(crate) fn user_root(files: &Files, user: i64) -> Option<PathBuf> {
    let root = media_dir(files)?.join(user.to_string());
    std::fs::create_dir_all(&root).ok()?;
    std::fs::canonicalize(root).ok()
}

/// `get_user_upload_temp_dir(user)`.
pub(crate) fn temp_dir(files: &Files, user: i64) -> Option<PathBuf> {
    let dir = media_dir(files)?.join(".uploads").join(user.to_string());
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

/// Spațiul liber ca `shutil.disk_usage(path).free`.
pub(crate) fn free_bytes(path: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let c_path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    (unsafe { libc::statvfs(c_path.as_ptr(), &mut stat) } == 0).then(|| stat.f_bavail as u64 * stat.f_frsize as u64)
}

pub(crate) fn enough_space(path: &Path, required: u64) -> Option<bool> {
    Some(free_bytes(path)? >= required.saturating_add(MINIMUM_FREE_SPACE))
}

/// `json.dumps(text, ensure_ascii=False)`.
fn py_json_text(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn valid_upload_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// `get_requested_media_user()`; `Err(răspuns)` ca `MediaOwnerError`.
pub(crate) fn requested(db: &Path, query: Option<&str>, current: &User) -> Option<Result<User, Response>> {
    let owner = match query_param(query, "owner_id")? {
        None => return Some(Ok(current.clone())),
        Some(owner) if owner.is_empty() => return Some(Ok(current.clone())),
        Some(owner) => owner,
    };
    if current.role != "admin" {
        return Some(Err(error(StatusCode::FORBIDDEN, "Administrator access required")));
    }
    // `int(requested_owner_id)`; `ValueError` → 400.
    let Ok(owner) = crate::multipart::python_int(Some(&owner)) else {
        return Some(Err(error(StatusCode::BAD_REQUEST, "Invalid owner ID")));
    };
    match find_user(&*open(db, false).ok()?, owner)? {
        Some(user) => Some(Ok(user)),
        None => Some(Err(error(StatusCode::NOT_FOUND, "User not found"))),
    }
}

fn list(files: &Files, user: &User) -> Option<Response> {
    let root = user_root(files, user.id)?;
    let mut found = Vec::new();
    for entry in std::fs::read_dir(&root).ok()? {
        let entry = entry.ok()?;
        let kind = entry.file_type().ok()?;
        if kind.is_symlink() || !kind.is_file() {
            continue;
        }
        let name = entry.file_name().into_string().ok()?;
        if detect(&name)?.0.is_none() {
            continue;
        }
        found.push(serialize(&entry.path(), &root)?);
    }
    // `sort(key=modified_at, reverse=True)` e stabil: egalitățile își păstrează ordinea.
    found.sort_by(|a, b| {
        let (a, b) = (a["modified_at"].as_f64().unwrap_or(0.0), b["modified_at"].as_f64().unwrap_or(0.0));
        b.partial_cmp(&a).unwrap_or(std::cmp::Ordering::Equal)
    });
    Some(Json(json!({"count": found.len(), "files": found})).into_response())
}

async fn stream(files: &Files, user: &User, path: &str, query: Option<&str>, headers: &HeaderMap) -> Option<Response> {
    let root = user_root(files, user.id)?;
    let Ok(target) = resolve(&root, path) else {
        return Some(error(StatusCode::BAD_REQUEST, "Invalid media path"));
    };
    if !target.is_file() {
        return Some(error(StatusCode::NOT_FOUND, "Media file not found"));
    }
    let name = target.file_name()?.to_str()?.to_owned();
    if detect(&name)?.0.is_none() {
        return Some(error(StatusCode::UNSUPPORTED_MEDIA_TYPE, "Unsupported media file"));
    }
    let download = query_param(query, "download")?.as_deref() == Some("1");
    let wanted = wanted(headers)?;
    let etag_path = format!("{}/{name}", target.parent()?.to_str()?);
    let kind = if download { "attachment" } else { "inline" };
    let mut response = send_file(&target, &etag_path, &content_type(&name), Some(&disposition_as(kind, &name)), &wanted).await?;
    // Cu codificare (`.gz` etc.) și fără descărcare, werkzeug adaugă `Content-Encoding`.
    if let (Some(encoding), false) = (crate::files::guess_encoding(&name), download) {
        if response.status().is_success() {
            response.headers_mut().insert(header::CONTENT_ENCODING, axum::http::HeaderValue::from_static(encoding));
        }
    }
    Some(response)
}

fn delete(files: &Files, user: &User, path: &str) -> Option<Response> {
    let root = user_root(files, user.id)?;
    let Ok(target) = resolve(&root, path) else {
        return Some(error(StatusCode::BAD_REQUEST, "Invalid media path"));
    };
    if !target.is_file() {
        return Some(error(StatusCode::NOT_FOUND, "Media file not found"));
    }
    let name = target.file_name()?.to_str()?.to_owned();
    crate::thumbs::forget(files, &target);
    if std::fs::remove_file(&target).is_err() {
        return Some(crate::fallback::server_error());
    }
    Some(Json(json!({"deleted": name})).into_response())
}

/// `cleanup_stale_uploads(user)`: șterge încărcările neatinse de 7 zile.
fn cleanup(dir: &Path) -> Option<()> {
    let cutoff = SystemTime::now().checked_sub(Duration::from_secs(STALE_UPLOAD_SECONDS))?;
    let mut ids = std::collections::BTreeSet::new();
    for entry in std::fs::read_dir(dir).ok()? {
        let name = entry.ok()?.file_name().into_string().ok()?;
        for suffix in [".part", ".json"] {
            if let Some(stem) = name.strip_suffix(suffix).filter(|stem| !stem.is_empty() && !stem.contains('.')) {
                ids.insert(stem.to_owned());
            }
        }
    }
    let _guard = UPLOAD_LOCK.lock().ok()?;
    for id in ids {
        let paths = [dir.join(format!("{id}.part")), dir.join(format!("{id}.json"))];
        let latest = paths.iter().filter_map(|p| std::fs::metadata(p).ok()?.modified().ok()).max();
        if latest.is_some_and(|latest| latest < cutoff) {
            for path in &paths {
                let _ = std::fs::remove_file(path);
            }
        }
    }
    Some(())
}

/// Dimensiunea cerută: `Ok(n)` întreg pozitiv; `Err(răspuns)` ca în Python; `None`: răspunde Python.
fn file_size(value: Option<&Value>) -> Option<Result<u64, Response>> {
    let invalid = || Some(Err(error(StatusCode::BAD_REQUEST, "Invalid file size")));
    let Some(Value::Number(number)) = value else {
        return invalid();
    };
    let size = match (number.as_u64(), number.as_i64(), number.as_f64()) {
        (Some(size), _, _) => size,
        (None, Some(_), _) => return invalid(),
        // Un întreg uriaș pe care serde îl citește ca număr real: răspunde Python.
        (None, None, Some(real)) if real.fract() == 0.0 && real.abs() >= 9.0e15 => return None,
        _ => return invalid(),
    };
    if size == 0 {
        return invalid();
    }
    if size > MAX_FILE_SIZE {
        return Some(Err(error(StatusCode::PAYLOAD_TOO_LARGE, "The file exceeds the 50 GB limit.")));
    }
    Some(Ok(size))
}

fn same_number(value: Option<&Value>, expected: u64) -> bool {
    match value {
        Some(Value::Number(n)) => n.as_u64() == Some(expected) || n.as_f64() == Some(expected as f64),
        _ => false,
    }
}

fn init(files: &Files, user: &User, payload: &Map<String, Value>) -> Option<Response> {
    let filename = match validate_media_name(payload.get("filename"))? {
        Ok(name) => name,
        Err(message) => return Some(error(StatusCode::BAD_REQUEST, message)),
    };
    let size = match file_size(payload.get("size"))? {
        Ok(size) => size,
        Err(response) => return Some(response),
    };
    let fingerprint = match payload.get("fingerprint") {
        Some(Value::String(text)) if !text.is_empty() && text.chars().count() <= 500 => text.clone(),
        _ => return Some(error(StatusCode::BAD_REQUEST, "Invalid file fingerprint")),
    };
    let (kind, mime) = detect(&filename)?;
    let Some(kind) = kind else {
        return Some(error(StatusCode::UNSUPPORTED_MEDIA_TYPE, "Unsupported media file"));
    };
    let root = user_root(files, user.id)?;
    if std::fs::metadata(root.join(&filename)).is_ok() {
        return Some(error(StatusCode::CONFLICT, EXISTS));
    }
    let dir = temp_dir(files, user.id)?;
    let _guard = UPLOAD_LOCK.lock().ok()?;
    // Întâi o trecere fără efecte: un fișier JSON care nu e obiect ar opri Python cu 500.
    let mut candidates = Vec::new();
    for entry in std::fs::read_dir(&dir).ok()? {
        let name = entry.ok()?.file_name().into_string().ok()?;
        let Some(stem) = name.strip_suffix(".json") else {
            continue;
        };
        if !valid_upload_id(stem) {
            return None;
        }
        let Ok(text) = std::fs::read_to_string(dir.join(&name)) else {
            continue;
        };
        match serde_json::from_str::<Value>(&text) {
            Ok(Value::Object(meta)) => candidates.push((stem.to_owned(), meta)),
            Ok(_) => return None,
            Err(_) => continue,
        }
    }
    for (id, meta) in candidates {
        if meta.get("filename") != Some(&Value::String(filename.clone()))
            || !same_number(meta.get("size"), size)
            || meta.get("fingerprint") != Some(&Value::String(fingerprint.clone()))
        {
            continue;
        }
        let (part, meta_path) = (dir.join(format!("{id}.part")), dir.join(format!("{id}.json")));
        if !std::fs::metadata(&part).is_ok_and(|m| m.is_file()) {
            let _ = std::fs::remove_file(&meta_path);
            continue;
        }
        let received = std::fs::metadata(&part).ok()?.len();
        if received > size {
            let _ = std::fs::remove_file(&part);
            let _ = std::fs::remove_file(&meta_path);
            continue;
        }
        if !enough_space(&root, size - received)? {
            return Some(error(StatusCode::INSUFFICIENT_STORAGE, NO_SPACE));
        }
        return Some(
            Json(json!({"upload_id": id, "received_bytes": received, "size": size, "resumed": true})).into_response(),
        );
    }
    if !enough_space(&root, size)? {
        return Some(error(StatusCode::INSUFFICIENT_STORAGE, NO_SPACE));
    }
    let mut random = [0u8; 16];
    std::io::Read::read_exact(&mut std::fs::File::open("/dev/urandom").ok()?, &mut random).ok()?;
    let id: String = random.iter().map(|b| format!("{b:02x}")).collect();
    let (part, meta_path) = (dir.join(format!("{id}.part")), dir.join(format!("{id}.json")));
    let failed = || Some(error(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error"));
    use std::os::unix::fs::OpenOptionsExt;
    if std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&part).is_err() {
        return None;
    }
    let metadata = format!(
        "{{\"filename\": {}, \"size\": {size}, \"fingerprint\": {}, \"media_type\": \"{kind}\", \"mime_type\": {}}}",
        py_json_text(&filename),
        py_json_text(&fingerprint),
        py_json_text(mime?)
    );
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&meta_path)
        .and_then(|mut f| f.write_all(metadata.as_bytes()));
    if written.is_err() {
        return failed();
    }
    Some((StatusCode::CREATED, Json(json!({"upload_id": id, "received_bytes": 0, "size": size, "resumed": false}))).into_response())
}

/// `read_upload_metadata`: (metadate, fișierul parțial, fișierul JSON) sau răspunsul de eroare.
fn read_upload(files: &Files, user: &User, id: &str) -> Option<Result<(Map<String, Value>, PathBuf, PathBuf), Response>> {
    if !valid_upload_id(id) {
        return Some(Err(error(StatusCode::BAD_REQUEST, "Invalid upload ID")));
    }
    let dir = temp_dir(files, user.id)?;
    let (part, meta_path) = (dir.join(format!("{id}.part")), dir.join(format!("{id}.json")));
    let is_file = |p: &Path| std::fs::metadata(p).is_ok_and(|m| m.is_file());
    if !is_file(&part) || !is_file(&meta_path) {
        return Some(Err(error(StatusCode::NOT_FOUND, "Upload not found")));
    }
    let Ok(text) = std::fs::read_to_string(&meta_path) else {
        return Some(Err(error(StatusCode::BAD_REQUEST, "Invalid upload metadata")));
    };
    match serde_json::from_str::<Value>(&text) {
        Ok(Value::Object(meta)) => Some(Ok((meta, part, meta_path))),
        Ok(_) => None,
        Err(_) => Some(Err(error(StatusCode::BAD_REQUEST, "Invalid upload metadata"))),
    }
}

fn chunk(files: &Files, user: &User, id: &str, offset: u64, data: &[u8]) -> Option<Response> {
    let (meta, part, _) = match read_upload(files, user, id)? {
        Ok(found) => found,
        Err(response) => return Some(response),
    };
    let total = meta.get("size")?.as_u64()?;
    let _guard = UPLOAD_LOCK.lock().ok()?;
    let current = std::fs::metadata(&part).ok()?.len();
    if offset != current {
        return Some(
            (StatusCode::CONFLICT, Json(json!({"error": "Upload offset mismatch", "expected_offset": current})))
                .into_response(),
        );
    }
    if current + data.len() as u64 > total {
        return Some(error(StatusCode::BAD_REQUEST, "Upload exceeds file size"));
    }
    if !enough_space(part.parent()?, data.len() as u64)? {
        return Some(error(StatusCode::INSUFFICIENT_STORAGE, NO_SPACE));
    }
    let appended = std::fs::OpenOptions::new()
        .append(true)
        .open(&part)
        .and_then(|mut f| f.write_all(data).and_then(|_| f.flush()));
    if appended.is_err() {
        return Some(error(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error"));
    }
    let received = std::fs::metadata(&part).ok()?.len();
    Some(Json(json!({"upload_id": id, "received_bytes": received, "size": meta.get("size")})).into_response())
}

fn complete(files: &Files, user: &User, id: &str) -> Option<Response> {
    let (meta, part, meta_path) = match read_upload(files, user, id)? {
        Ok(found) => found,
        Err(response) => return Some(response),
    };
    let expected = meta.get("size")?.as_u64()?;
    let filename = match validate_media_name(meta.get("filename"))? {
        Ok(name) if Some(&Value::String(name.clone())) == meta.get("filename") => name,
        _ => return None,
    };
    detect(&filename)?;
    let _guard = UPLOAD_LOCK.lock().ok()?;
    let received = std::fs::metadata(&part).ok()?.len();
    if received != expected {
        return Some(
            (
                StatusCode::CONFLICT,
                Json(json!({"error": "Upload is incomplete", "received_bytes": received, "expected_bytes": expected})),
            )
                .into_response(),
        );
    }
    let root = user_root(files, user.id)?;
    let destination = root.join(&filename);
    if std::fs::metadata(&destination).is_ok() {
        return Some(error(StatusCode::CONFLICT, EXISTS));
    }
    if std::fs::rename(&part, &destination).is_err() {
        return None;
    }
    let _ = std::fs::remove_file(&meta_path);
    Some(match serialize(&destination, &root) {
        Some(value) => (StatusCode::CREATED, Json(value)).into_response(),
        None => error(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error"),
    })
}

/// `upload_media` după ce corpul multipart a fost scris pe disc; `None`: răspunde Python.
fn store(files: &Files, user: &User, spooled: &Path, boundary: &[u8], length: u64) -> Option<Response> {
    use std::io::{Read, Seek, SeekFrom};
    let upload = parse_multipart(spooled, boundary, length)?;
    let Some((filename, start, end)) = upload.file.clone() else {
        return Some(error(StatusCode::BAD_REQUEST, "Missing form field: file"));
    };
    let filename = match validate_media_name(Some(&Value::String(filename)))? {
        Ok(name) => name,
        Err(message) => return Some(error(StatusCode::BAD_REQUEST, message)),
    };
    let (kind, mime) = detect(&filename)?;
    if kind.is_none() {
        return Some(error(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "Only photos, audio files and video files are accepted.",
        ));
    }
    let root = user_root(files, user.id)?;
    let destination = root.join(&filename);
    if destination.exists() {
        return Some(error(StatusCode::CONFLICT, EXISTS));
    }
    let mut source = std::fs::File::open(spooled).ok()?;
    source.seek(SeekFrom::Start(start)).ok()?;
    let mut output = match std::fs::OpenOptions::new().write(true).create(true).truncate(true).open(&destination) {
        Ok(output) => output,
        Err(_) => return Some(crate::fallback::server_error()),
    };
    let copied = std::io::copy(&mut source.take(end - start), &mut output);
    drop(output);
    if copied.is_err() {
        let _ = std::fs::remove_file(&destination);
        return Some(error(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error"));
    }
    let mut result = serialize(&destination, &root)?;
    result["mime_type"] = json!(mime);
    Some((StatusCode::CREATED, Json(result)).into_response())
}

/// Corpul unei bucăți (cel mult 20 MiB); `Err(req)` pentru Python, cu corpul intact.
async fn chunk_body(req: Request) -> Result<(axum::http::request::Parts, axum::body::Bytes), Result<Response, Request>> {
    let length = match req.headers().get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()?.parse::<u64>().ok()) {
        Some(length) if length <= MAX_CHUNK_SIZE && !req.headers().contains_key(header::TRANSFER_ENCODING) => length,
        _ => return Err(Err(req)),
    };
    let (parts, body) = req.into_parts();
    match tokio::time::timeout(Duration::from_secs(120), to_bytes(body, MAX_CHUNK_SIZE as usize)).await {
        Ok(Ok(bytes)) if bytes.len() as u64 == length => Ok((parts, bytes)),
        // Corpul s-a întrerupt și nu mai poate fi retrimis intact.
        _ => Err(Ok(error(StatusCode::BAD_REQUEST, "Bad Request"))),
    }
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
    let query = req.uri().query().map(str::to_owned);
    let (db, user_id, owner_query) = (files.db.clone(), session.user_id, query.clone());
    let owner = blocking(move || {
        let current = find_user(&*open(&db, false).ok()?, user_id)??;
        if !current.active {
            return None;
        }
        Some(requested(&db, owner_query.as_deref(), &current))
    })
    .await;
    let user = match owner {
        Some(Some(Ok(user))) => user,
        Some(Some(Err(mut response))) => {
            refresh(&files, &session, now, &mut response);
            return Ok(response);
        }
        _ => return Err(req),
    };
    let response = match route {
        Route::Stream(path) => match stream(&files, &user, &path, query.as_deref(), req.headers()).await {
            Some(response) => response,
            None => return Err(req),
        },
        Route::List | Route::Delete(_) | Route::Complete(_) => {
            let worker = files.clone();
            let result = blocking(move || match route {
                Route::List => list(&worker, &user),
                Route::Delete(path) => delete(&worker, &user, &path),
                Route::Complete(id) => complete(&worker, &user, &id),
                _ => None,
            })
            .await;
            match result {
                Some(response) => response,
                None => return Err(req),
            }
        }
        Route::Init => {
            let (parts, body) = crate::auth::buffer(req).await?;
            let worker = files.clone();
            let (payload, user_copy) = (crate::auth::json_object(&parts.headers, &body), user.clone());
            let result = blocking(move || {
                cleanup(&temp_dir(&worker, user_copy.id)?)?;
                init(&worker, &user_copy, &payload?)
            })
            .await;
            match result {
                Some(response) => response,
                None => return Err(Request::from_parts(parts, Body::from(body))),
            }
        }
        Route::Chunk(id) => {
            // `int(request.headers.get("X-Upload-Offset", ""))`; negativ: nepotrivit mai departe.
            let offset = match req.headers().get("x-upload-offset").map(|v| v.to_str()) {
                Some(Ok(text)) => crate::multipart::python_int(Some(text)).ok().map(|n| u64::try_from(n).unwrap_or(u64::MAX)),
                _ => None,
            };
            let Some(offset) = offset else {
                let mut response = error(StatusCode::BAD_REQUEST, "Invalid upload offset");
                refresh(&files, &session, now, &mut response);
                return Ok(response);
            };
            let (parts, body) = match chunk_body(req).await {
                Ok(found) => found,
                Err(Ok(response)) => return Ok(response),
                Err(Err(req)) => return Err(req),
            };
            let reply = if body.is_empty() {
                Some(error(StatusCode::BAD_REQUEST, "Empty upload chunk"))
            } else {
                let (worker, data) = (files.clone(), body.clone());
                blocking(move || chunk(&worker, &user, &id, offset, &data)).await
            };
            match reply {
                Some(response) => response,
                None => return Err(Request::from_parts(parts, Body::from(body))),
            }
        }
        Route::Upload => {
            let headers = req.headers();
            let Some(boundary) = multipart_boundary(headers) else {
                return Err(req);
            };
            let length = match headers.get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()?.parse::<u64>().ok()) {
                Some(length) if length <= UPLOAD_LIMIT && !headers.contains_key(header::TRANSFER_ENCODING) => length,
                _ => return Err(req),
            };
            let Some(runtime) = files.uploads.parent().map(|data| data.join("runtime")) else {
                return Err(req);
            };
            let mut random = [0u8; 8];
            if std::fs::create_dir_all(&runtime).is_err()
                || std::fs::File::open("/dev/urandom").and_then(|mut f| std::io::Read::read_exact(&mut f, &mut random)).is_err()
            {
                return Err(req);
            }
            let name: String = random.iter().map(|b| format!("{b:02x}")).collect();
            let spooled = Spooled(runtime.join(format!("rust-media-{name}")));
            let (parts, body) = req.into_parts();
            match spool(body, &spooled.0, length).await {
                Some(true) => {}
                Some(false) => return Ok(error(StatusCode::BAD_REQUEST, "Bad Request")),
                None => return Ok(error(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error")),
            }
            let (worker, path) = (files.clone(), spooled.0.clone());
            let stored = blocking(move || store(&worker, &user, &path, &boundary, length)).await;
            match stored {
                Some(response) => response,
                None => {
                    let Ok(handle) = tokio::fs::File::open(&spooled.0).await else {
                        return Ok(error(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error"));
                    };
                    drop(spooled);
                    let body = Body::from_stream(tokio_util::io::ReaderStream::with_capacity(handle, 256 * 1024));
                    return Err(Request::from_parts(parts, body));
                }
            }
        }
    };
    let mut response = response;
    refresh(&files, &session, now, &mut response);
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_rules() {
        assert_eq!(detect("film.MP4"), Some((Some("video"), Some("video/mp4"))));
        assert_eq!(detect("nota.txt"), Some((None, Some("text/plain"))));
        assert_eq!(detect("a:b.mp4"), None);
        assert_eq!(validate_media_name(Some(&json!(" x.mp4 "))), Some(Ok("x.mp4".into())));
        assert_eq!(validate_media_name(Some(&json!(5))), Some(Err("Invalid filename")));
        assert_eq!(py_json_text("Ședință \"1\"\n"), "\"Ședință \\\"1\\\"\\n\"");
        assert!(valid_upload_id(&"a".repeat(32)) && !valid_upload_id(&"A".repeat(32)));
        assert!(matches!(parse(&Method::PUT, "/api/media/uploads/abc"), Some(Route::Chunk(_))));
        assert!(matches!(parse(&Method::POST, "/api/media/uploads/abc/complete"), Some(Route::Complete(_))));
        assert!(matches!(parse(&Method::GET, "/api/media/x%20y.mp4"), Some(Route::Stream(p)) if p == "x y.mp4"));
    }
}
