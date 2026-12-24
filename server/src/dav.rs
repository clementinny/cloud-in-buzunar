//! The server as a network drive: WebDAV at `/dav/`, with the classes 1 and 2 (locks) that
//! Windows needs for writing. Every user sees two folders: `Files` (the vault) and `Media`.
//!
//! A drive signs in with the account name and a drive key made on the dashboard, never with
//! the account password: Windows keeps what it is given, and a key can be removed on its own.
//!
//! Paths are walked one component at a time and a symbolic link is treated as missing, so
//! nothing outside the two folders can be reached. A file is written next to the library
//! first and then renamed over the old one: an interrupted copy changes nothing.

use crate::{
    files::{
        Files, Spooled, User, blocking, content_type, disposition_as, error, find_user, id, isoformat, open,
        percent_decode, send_file, sha256_hex, spool, spool_unknown, wanted,
    },
    media,
};
use axum::{
    Json,
    body::{Body, to_bytes},
    extract::Request,
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime},
};

const PREFIX: &str = "/dav";
const KEYS: &str = "/api/drive/keys";
/// `Files` is copied whole into every daily backup, so large files belong in `Media`.
const MAX_VAULT_FILE: u64 = 500 * 1024 * 1024;
const MAX_MEDIA_FILE: u64 = 50 * 1024 * 1024 * 1024;
const MAX_KEYS: i64 = 10;
const MAX_LOCK: Duration = Duration::from_secs(3600);
const MAX_LOCKS: usize = 2000;
const ALLOWED: &str = "OPTIONS, GET, HEAD, PUT, DELETE, MKCOL, COPY, MOVE, PROPFIND, PROPPATCH, LOCK, UNLOCK";
/// Without 0, 1, i, l, o and u: nothing to confuse when a key is typed by hand.
const ALPHABET: &[u8; 32] = b"23456789abcdefghjkmnpqrstvwxyz-+";

const TABLE: &str = "CREATE TABLE IF NOT EXISTS drive_keys (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    key_hash TEXT NOT NULL UNIQUE,
    created_at TEXT NOT NULL,
    last_used_at TEXT
)";

pub fn start(data: &Path) {
    if let Err(problem) = open(&data.join("cloud-in-buzunar.sqlite3"), true).and_then(|db| db.execute_batch(TABLE)) {
        eprintln!("network drive: {problem}");
    }
}

// ---------------------------------------------------------------- keys

fn new_key() -> std::io::Result<String> {
    let mut found = String::new();
    let mut source = std::fs::File::open("/dev/urandom")?;
    while found.len() < 29 {
        let mut byte = [0u8; 1];
        std::io::Read::read_exact(&mut source, &mut byte)?;
        // Only the 30 characters before the two fillers; anything else is drawn again.
        let index = (byte[0] & 31) as usize;
        if index < 30 {
            if found.len() % 6 == 5 {
                found.push('-');
            }
            found.push(ALPHABET[index] as char);
        }
    }
    Ok(found)
}

fn key_hash(key: &str) -> String {
    let plain: String = key.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    sha256_hex(&format!("drive:{}", plain.to_ascii_lowercase()))
}

/// The user behind `Authorization: Basic`, by drive key.
fn signed_in(db_path: &Path, headers: &HeaderMap) -> Option<User> {
    let encoded = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, encoded) = encoded.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("basic") {
        return None;
    }
    // The shared decoder expects the URL alphabet without padding.
    let encoded: String = encoded.trim().trim_end_matches('=').replace('+', "-").replace('/', "_");
    let decoded = String::from_utf8(crate::web::b64_decode(&encoded)?).ok()?;
    let (name, key) = decoded.split_once(':')?;
    // Windows may add the name of the computer: `PC\name`.
    let name = name.rsplit('\\').next()?;
    if key.len() < 20 || key.len() > 60 {
        return None;
    }
    let db = open(db_path, false).ok()?;
    let (key_id, owner, used): (i64, i64, Option<String>) = db
        .query_row("SELECT id, user_id, last_used_at FROM drive_keys WHERE key_hash = ?1", [key_hash(key)], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .optional()
        .ok()??;
    let user = find_user(&db, owner)?.filter(|u| u.active && u.username.eq_ignore_ascii_case(name))?;
    let now = Utc::now();
    let recent = used.and_then(|t| DateTime::parse_from_rfc3339(&t).ok()).is_some_and(|t| (now - t.to_utc()).num_minutes() < 10);
    if !recent {
        if let Ok(db) = open(db_path, true) {
            let _ = db.execute("UPDATE drive_keys SET last_used_at = ?1 WHERE id = ?2", params![isoformat(now), key_id]);
        }
    }
    Some(user)
}

fn list_keys(db: &Connection, user: i64) -> rusqlite::Result<Vec<Value>> {
    db.prepare("SELECT id, name, created_at, last_used_at FROM drive_keys WHERE user_id = ?1 ORDER BY id DESC")?
        .query_map([user], |r| {
            Ok(json!({"id": r.get::<_, i64>(0)?, "name": r.get::<_, String>(1)?, "created_at": r.get::<_, String>(2)?,
                      "last_used_at": r.get::<_, Option<String>>(3)?}))
        })?
        .collect()
}

/// `GET`/`POST /api/drive/keys`, `DELETE /api/drive/keys/<id>`: the signed-in user's own keys.
pub async fn keys(files: Arc<Files>, req: Request) -> Result<Response, Request> {
    let path = req.uri().path();
    let number = path.strip_prefix(KEYS).and_then(|rest| rest.strip_prefix('/')).and_then(id);
    if path != KEYS && number.is_none() {
        return Err(req);
    }
    let method = req.method().clone();
    let now = Utc::now();
    let Some(session) = files.web.session(req.headers(), now) else {
        return Ok(error(StatusCode::UNAUTHORIZED, "Authentication required"));
    };
    let headers = req.headers().clone();
    let Ok(body) = to_bytes(req.into_body(), 4096).await else {
        return Ok(error(StatusCode::PAYLOAD_TOO_LARGE, "The request is too large."));
    };
    let db_path = files.db.clone();
    let answer = blocking(move || {
        let db = open(&db_path, true).ok()?;
        let Some(user) = find_user(&db, session.user_id)?.filter(|u| u.active) else {
            return Some(error(StatusCode::UNAUTHORIZED, "Authentication required"));
        };
        Some(match (&method, number) {
            (&Method::GET, None) => Json(json!({"username": user.username, "keys": list_keys(&db, user.id).ok()?})).into_response(),
            (&Method::POST, None) => {
                let payload = crate::auth::json_object(&headers, &body).unwrap_or_default();
                let name = payload.get("name").and_then(Value::as_str).unwrap_or_default().trim();
                if name.is_empty() || name.chars().count() > 60 || name.chars().any(char::is_control) {
                    return Some(error(StatusCode::BAD_REQUEST, "Give the computer a name of at most 60 characters."));
                }
                let count: i64 = db.query_row("SELECT count(*) FROM drive_keys WHERE user_id = ?1", [user.id], |r| r.get(0)).ok()?;
                if count >= MAX_KEYS {
                    return Some(error(StatusCode::CONFLICT, "Remove a key you no longer use first."));
                }
                let key = new_key().ok()?;
                db.execute(
                    "INSERT INTO drive_keys (user_id, name, key_hash, created_at) VALUES (?1, ?2, ?3, ?4)",
                    params![user.id, name, key_hash(&key), isoformat(now)],
                )
                .ok()?;
                let made = json!({"id": db.last_insert_rowid(), "name": name, "username": user.username, "key": key});
                (StatusCode::CREATED, Json(made)).into_response()
            }
            (&Method::DELETE, Some(number)) => {
                match db.execute("DELETE FROM drive_keys WHERE id = ?1 AND user_id = ?2", [number, user.id]).ok()? {
                    0 => error(StatusCode::NOT_FOUND, "Key not found"),
                    _ => Json(json!({"deleted": number})).into_response(),
                }
            }
            _ => error(StatusCode::METHOD_NOT_ALLOWED, "Method not allowed"),
        })
    })
    .await;
    let mut response = answer.unwrap_or_else(|| error(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error"));
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

// --------------------------------------------------------------- paths

#[derive(Clone, Copy, PartialEq, Debug)]
enum Area {
    Files,
    Media,
}

/// Where a request points: the drive itself, or something in one of its two folders.
#[derive(Clone, PartialEq, Debug)]
enum Place {
    Root,
    In(Area, Vec<String>),
}

/// `None`: not a path this drive can have.
fn place(path: &str) -> Option<Place> {
    let decoded = percent_decode(path, false)?;
    let rest = decoded.strip_prefix(PREFIX)?;
    if !rest.is_empty() && !rest.starts_with('/') {
        return None;
    }
    let mut parts = rest.trim_matches('/').split('/').map(str::to_owned).collect::<Vec<_>>();
    if parts == [""] {
        return Some(Place::Root);
    }
    let bad = |p: &String| p.is_empty() || p == "." || p == ".." || p.len() > 200 || p.contains('\\') || p.chars().any(char::is_control);
    if parts.iter().any(bad) {
        return None;
    }
    let area = match parts.remove(0).to_ascii_lowercase().as_str() {
        "files" => Area::Files,
        "media" => Area::Media,
        _ => return None,
    };
    Some(Place::In(area, parts))
}

fn encode(name: &str) -> String {
    name.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn address(place: &Place, folder: bool) -> String {
    let mut text = format!("{PREFIX}/");
    if let Place::In(area, parts) = place {
        text.push_str(if *area == Area::Files { "Files" } else { "Media" });
        for part in parts {
            text.push('/');
            text.push_str(&encode(part));
        }
        if folder {
            text.push('/');
        }
    }
    text
}

fn area_root(files: &Files, user: i64, area: Area) -> Option<PathBuf> {
    match area {
        Area::Media => media::user_root(files, user),
        Area::Files => {
            let root = files.uploads.join(user.to_string());
            std::fs::create_dir_all(&root).ok()?;
            std::fs::canonicalize(root).ok()
        }
    }
}

/// The real path; `Err(404)` if a link stands in the way, `Err(409)` if a parent is missing.
/// The last component may be missing.
fn locate(root: &Path, parts: &[String]) -> Result<PathBuf, StatusCode> {
    let mut path = root.to_owned();
    for (index, part) in parts.iter().enumerate() {
        path.push(part);
        let last = index + 1 == parts.len();
        match std::fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_symlink() => return Err(StatusCode::NOT_FOUND),
            Ok(meta) if !last && !meta.is_dir() => return Err(StatusCode::CONFLICT),
            Ok(_) => {}
            Err(_) if last => {}
            Err(_) => return Err(StatusCode::CONFLICT),
        }
    }
    Ok(path)
}

fn etag(meta: &std::fs::Metadata) -> String {
    use std::os::unix::fs::MetadataExt;
    format!("\"{:x}-{:x}-{:x}\"", meta.mtime(), meta.mtime_nsec(), meta.len())
}

// --------------------------------------------------------------- locks

struct Lock {
    token: String,
    user: i64,
    place: Place,
    deep: bool,
    until: Instant,
    owner: String,
}

static LOCKS: Mutex<Vec<Lock>> = Mutex::new(Vec::new());

fn covers(folder: &Place, inner: &Place) -> bool {
    match (folder, inner) {
        (Place::Root, _) => true,
        (Place::In(a, outer), Place::In(b, parts)) => a == b && parts.starts_with(outer),
        _ => false,
    }
}

fn sent_tokens(headers: &HeaderMap) -> String {
    ["if", "lock-token"].iter().filter_map(|n| headers.get(*n)?.to_str().ok()).collect::<Vec<_>>().join(" ")
}

/// May this request change `target`? With `tree`, also everything inside it.
fn unlocked(user: i64, target: &Place, tree: bool, tokens: &str) -> bool {
    let mut locks = LOCKS.lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    locks.retain(|l| l.until > now);
    locks.iter().filter(|l| l.user == user).all(|l| {
        let concerned = l.place == *target || (l.deep && covers(&l.place, target)) || (tree && covers(target, &l.place));
        !concerned || tokens.contains(&l.token)
    })
}

fn release(user: i64, target: &Place) {
    if let Ok(mut locks) = LOCKS.lock() {
        locks.retain(|l| l.user != user || !covers(target, &l.place));
    }
}

fn lock_timeout(headers: &HeaderMap) -> Duration {
    let asked = headers
        .get("timeout")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(',').find_map(|p| p.trim().strip_prefix("Second-")?.parse::<u64>().ok()))
        .map_or(Duration::from_secs(600), Duration::from_secs);
    asked.clamp(Duration::from_secs(30), MAX_LOCK)
}

fn active_lock(lock: &Lock, folder: bool) -> String {
    format!(
        "<D:activelock><D:locktype><D:write/></D:locktype><D:lockscope><D:exclusive/></D:lockscope><D:depth>{}</D:depth>\
         <D:owner>{}</D:owner><D:timeout>Second-{}</D:timeout><D:locktoken><D:href>{}</D:href></D:locktoken>\
         <D:lockroot><D:href>{}</D:href></D:lockroot></D:activelock>",
        if lock.deep { "infinity" } else { "0" },
        escape(&lock.owner),
        lock.until.saturating_duration_since(Instant::now()).as_secs(),
        lock.token,
        address(&lock.place, folder),
    )
}

// ----------------------------------------------------------------- XML

fn escape(text: &str) -> String {
    text.chars().filter(|c| !c.is_control() || matches!(c, '\n' | '\t')).fold(String::new(), |mut out, c| {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c => out.push(c),
        }
        out
    })
}

/// The elements of a small XML document: `(namespace, name, depth, text)`, in order.
/// Enough for the bodies WebDAV clients send; `None` for anything malformed or with a DTD.
fn elements(text: &str) -> Option<Vec<(String, String, usize, String)>> {
    let mut found: Vec<(String, String, usize, String)> = Vec::new();
    let mut open: Vec<(String, usize, HashMap<String, String>)> = Vec::new();
    let mut rest = text.trim_start_matches('\u{feff}').trim();
    while let Some(start) = rest.find('<') {
        if let Some((_, index, _)) = open.last() {
            found[*index].3.push_str(rest[..start].trim());
        }
        rest = &rest[start + 1..];
        if let Some(comment) = rest.strip_prefix("!--") {
            rest = &comment[comment.find("-->")? + 3..];
            continue;
        }
        if rest.starts_with('!') {
            return None;
        }
        let end = rest.find('>')?;
        let tag = &rest[..end];
        rest = &rest[end + 1..];
        if tag.starts_with('?') {
            continue;
        }
        if let Some(name) = tag.strip_prefix('/') {
            if open.pop()?.0 != name.trim() {
                return None;
            }
            continue;
        }
        let (tag, closed) = tag.strip_suffix('/').map_or((tag, false), |t| (t, true));
        let (name, mut attributes) = tag.split_once(char::is_whitespace).unwrap_or((tag, ""));
        let mut spaces = open.last().map(|(.., s)| s.clone()).unwrap_or_default();
        while let Some((key, tail)) = attributes.split_once('=') {
            let tail = tail.trim_start();
            let quote = tail.chars().next().filter(|c| matches!(c, '"' | '\''))?;
            let (value, after) = tail[1..].split_once(quote)?;
            let key = key.trim();
            if key == "xmlns" {
                spaces.insert(String::new(), value.to_owned());
            } else if let Some(prefix) = key.strip_prefix("xmlns:") {
                spaces.insert(prefix.to_owned(), value.to_owned());
            }
            attributes = after;
        }
        let (prefix, local) = name.split_once(':').unwrap_or(("", name));
        if local.is_empty() || !local.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.')) || open.len() > 20 || found.len() > 500 {
            return None;
        }
        found.push((spaces.get(prefix).cloned().unwrap_or_default(), local.to_owned(), open.len(), String::new()));
        if !closed {
            open.push((name.to_owned(), found.len() - 1, spaces));
        }
    }
    open.is_empty().then_some(found)
}

fn http_date(time: SystemTime) -> String {
    DateTime::<Utc>::from(time).format("%a, %d %b %Y %H:%M:%S GMT").to_string()
}

fn entry(place: &Place, meta: Option<&std::fs::Metadata>, extra: &str) -> String {
    let folder = meta.is_none_or(|m| m.is_dir());
    let name = match place {
        Place::Root => "CloudInBuzunar",
        Place::In(area, parts) => match parts.last() {
            Some(name) => name.as_str(),
            None if *area == Area::Files => "Files",
            None => "Media",
        },
    };
    let mut text = format!("<D:response><D:href>{}</D:href><D:propstat><D:prop>", address(place, folder));
    text.push_str(&format!("<D:displayname>{}</D:displayname>", escape(name)));
    if let Some(changed) = meta.and_then(|m| m.modified().ok()) {
        text.push_str(&format!(
            "<D:creationdate>{}</D:creationdate><D:getlastmodified>{}</D:getlastmodified>",
            DateTime::<Utc>::from(changed).format("%Y-%m-%dT%H:%M:%SZ"),
            http_date(changed)
        ));
    }
    match meta.filter(|_| !folder) {
        Some(meta) => text.push_str(&format!(
            "<D:resourcetype/><D:getcontentlength>{}</D:getcontentlength><D:getcontenttype>{}</D:getcontenttype><D:getetag>{}</D:getetag>",
            meta.len(),
            escape(&content_type(name)),
            escape(&etag(meta))
        )),
        None => text.push_str("<D:resourcetype><D:collection/></D:resourcetype>"),
    }
    text.push_str(extra);
    text.push_str("</D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>");
    text
}

fn xml(status: StatusCode, body: String) -> Response {
    let mut response = (status, format!("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n{body}")).into_response();
    response.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/xml; charset=utf-8"));
    response
}

fn multistatus(entries: String) -> Response {
    xml(StatusCode::MULTI_STATUS, format!("<D:multistatus xmlns:D=\"DAV:\">{entries}</D:multistatus>"))
}

// ------------------------------------------------------------- answers

type Answer = Result<Response, StatusCode>;

fn quota(files: &Files) -> String {
    let free = files.uploads.parent().and_then(media::free_bytes).unwrap_or(0).saturating_sub(media::MINIMUM_FREE_SPACE);
    format!("<D:quota-available-bytes>{free}</D:quota-available-bytes>")
}

fn propfind(files: &Files, user: i64, target: &Place, deep: bool) -> Answer {
    let lock_entry = "<D:supportedlock><D:lockentry><D:lockscope><D:exclusive/></D:lockscope><D:locktype><D:write/></D:locktype></D:lockentry></D:supportedlock>";
    let locks = |folder| {
        let locks = LOCKS.lock().unwrap_or_else(|e| e.into_inner());
        let active: String =
            locks.iter().filter(|l| l.user == user && l.place == *target && l.until > Instant::now()).map(|l| active_lock(l, folder)).collect();
        format!("<D:lockdiscovery>{active}</D:lockdiscovery>{lock_entry}")
    };
    let Place::In(area, parts) = target else {
        let mut text = entry(target, None, &quota(files));
        if deep {
            for area in [Area::Files, Area::Media] {
                let root = area_root(files, user, area).ok_or(StatusCode::INTERNAL_SERVER_ERROR)?;
                let meta = std::fs::metadata(&root).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
                text.push_str(&entry(&Place::In(area, Vec::new()), Some(&meta), ""));
            }
        }
        return Ok(multistatus(text));
    };
    let root = area_root(files, user, *area).ok_or(StatusCode::INTERNAL_SERVER_ERROR)?;
    let path = locate(&root, parts).map_err(|_| StatusCode::NOT_FOUND)?;
    let meta = std::fs::metadata(&path).map_err(|_| StatusCode::NOT_FOUND)?;
    let folder = meta.is_dir();
    let mut text = entry(target, Some(&meta), &format!("{}{}", locks(folder), if folder { quota(files) } else { String::new() }));
    if deep && folder {
        let mut children: Vec<(String, std::fs::Metadata)> = std::fs::read_dir(&path)
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
            .flatten()
            .filter_map(|e| Some((e.file_name().into_string().ok()?, e.metadata().ok()?)))
            .filter(|(_, m)| m.is_file() || (m.is_dir() && *area == Area::Files))
            .collect();
        children.sort_by(|a, b| a.0.cmp(&b.0));
        for (name, meta) in children {
            let child = Place::In(*area, parts.iter().cloned().chain([name]).collect());
            text.push_str(&entry(&child, Some(&meta), ""));
        }
    }
    Ok(multistatus(text))
}

/// Windows sets the dates of a copied file this way; the other properties are only acknowledged.
fn proppatch(path: &Path, folder: bool, target: &Place, body: &str) -> Answer {
    const WINDOWS: &str = "urn:schemas-microsoft-com:";
    let found = elements(body).ok_or(StatusCode::BAD_REQUEST)?;
    let (mut accepted, mut refused) = (String::new(), String::new());
    let mut inside = None;
    for (space, name, depth, text) in &found {
        if inside.is_some_and(|d| *depth <= d) {
            inside = None;
        }
        if inside.is_none() {
            if space == "DAV:" && name == "prop" {
                inside = Some(*depth);
            }
            continue;
        }
        if inside != Some(depth - 1) {
            continue;
        }
        let known = space == WINDOWS && name.starts_with("Win32");
        if known && name == "Win32LastModifiedTime" && !folder {
            if let Ok(time) = DateTime::parse_from_rfc2822(text) {
                let file = std::fs::OpenOptions::new().write(true).open(path);
                let _ = file.and_then(|f| f.set_modified(SystemTime::from(time)));
            }
        }
        let list = if known { &mut accepted } else { &mut refused };
        list.push_str(&format!("<Z:{name} xmlns:Z=\"{}\"/>", escape(space)));
    }
    let block = |list: &str, status: &str| {
        if list.is_empty() {
            return String::new();
        }
        format!("<D:propstat><D:prop>{list}</D:prop><D:status>HTTP/1.1 {status}</D:status></D:propstat>")
    };
    Ok(multistatus(format!(
        "<D:response><D:href>{}</D:href>{}{}</D:response>",
        address(target, folder),
        block(&accepted, "200 OK"),
        block(&refused, "403 Forbidden")
    )))
}

fn forget_thumbnails(files: &Files, area: Area, path: &Path) {
    if area == Area::Media {
        crate::thumbs::forget(files, path);
    }
}

fn remove(files: &Files, area: Area, path: &Path) -> Result<(), StatusCode> {
    let meta = std::fs::symlink_metadata(path).map_err(|_| StatusCode::NOT_FOUND)?;
    if meta.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        forget_thumbnails(files, area, path);
        std::fs::remove_file(path)
    }
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

/// Bytes of a tree, or `None` when it holds something other than files and folders.
fn tree_size(path: &Path, depth: usize) -> Option<(u64, u64)> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if meta.is_file() {
        return Some((meta.len(), meta.len()));
    }
    if !meta.is_dir() || depth > 60 {
        return None;
    }
    std::fs::read_dir(path).ok()?.try_fold((0, 0), |(sum, largest), entry| {
        let (size, biggest) = tree_size(&entry.ok()?.path(), depth + 1)?;
        Some((sum + size, largest.max(biggest)))
    })
}

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    let meta = std::fs::symlink_metadata(from)?;
    if meta.is_dir() {
        std::fs::create_dir(to)?;
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            copy_tree(&entry.path(), &to.join(entry.file_name()))?;
        }
        return Ok(());
    }
    std::fs::copy(from, to)?;
    std::fs::OpenOptions::new().write(true).open(to)?.set_modified(meta.modified()?)
}

fn largest_file(area: Area) -> u64 {
    if area == Area::Files { MAX_VAULT_FILE } else { MAX_MEDIA_FILE }
}

/// `Destination`: a full address of this same server, or only its path.
fn destination(headers: &HeaderMap) -> Result<Place, StatusCode> {
    let text = headers.get("destination").and_then(|v| v.to_str().ok()).ok_or(StatusCode::BAD_REQUEST)?;
    let path = match text.split_once("://") {
        None => text,
        Some((_, rest)) => {
            let (host, _) = rest.split_once('/').ok_or(StatusCode::BAD_REQUEST)?;
            let own = headers.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or_default();
            if !host.eq_ignore_ascii_case(own) {
                return Err(StatusCode::BAD_GATEWAY);
            }
            &rest[host.len()..]
        }
    };
    place(path).ok_or(StatusCode::FORBIDDEN)
}

fn transfer(files: &Files, user: i64, source: &Place, headers: &HeaderMap, moving: bool) -> Answer {
    let target = destination(headers)?;
    let tokens = sent_tokens(headers);
    let (Place::In(from_area, from_parts), Place::In(to_area, to_parts)) = (source, &target) else {
        return Err(StatusCode::FORBIDDEN);
    };
    // The two folders themselves stay; a folder cannot go inside itself.
    if from_parts.is_empty() || to_parts.is_empty() || covers(source, &target) {
        return Err(StatusCode::FORBIDDEN);
    }
    if (moving && !unlocked(user, source, true, &tokens)) || !unlocked(user, &target, true, &tokens) {
        return Err(StatusCode::LOCKED);
    }
    let from_root = area_root(files, user, *from_area).ok_or(StatusCode::INTERNAL_SERVER_ERROR)?;
    let to_root = area_root(files, user, *to_area).ok_or(StatusCode::INTERNAL_SERVER_ERROR)?;
    let from = locate(&from_root, from_parts).map_err(|_| StatusCode::NOT_FOUND)?;
    let to = locate(&to_root, to_parts)?;
    let meta = std::fs::symlink_metadata(&from).map_err(|_| StatusCode::NOT_FOUND)?;
    if *to_area == Area::Media && (meta.is_dir() || to_parts.len() != 1) {
        return Err(StatusCode::FORBIDDEN);
    }
    let existing = std::fs::symlink_metadata(&to).ok();
    if let Some(existing) = &existing {
        if headers.get("overwrite").is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"F")) {
            return Err(StatusCode::PRECONDITION_FAILED);
        }
        // Never a whole folder lost through a rename.
        if existing.is_dir() || meta.is_dir() {
            return Err(StatusCode::FORBIDDEN);
        }
        forget_thumbnails(files, *to_area, &to);
    }
    let shallow = headers.get("depth").is_some_and(|v| v == "0");
    if meta.is_dir() && shallow && !moving {
        std::fs::create_dir(&to).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
        return Ok(StatusCode::CREATED.into_response());
    }
    let (size, largest) = tree_size(&from, 0).ok_or(StatusCode::FORBIDDEN)?;
    if largest > largest_file(*to_area) && (!moving || from_area != to_area) {
        return Err(StatusCode::INSUFFICIENT_STORAGE);
    }
    if moving {
        forget_thumbnails(files, *from_area, &from);
        std::fs::rename(&from, &to).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
        release(user, source);
    } else {
        // Made aside and put in place when complete.
        let work = media::temp_dir(files, user).ok_or(StatusCode::INTERNAL_SERVER_ERROR)?;
        if media::enough_space(&work, size) != Some(true) {
            return Err(StatusCode::INSUFFICIENT_STORAGE);
        }
        let aside = work.join(format!("drive-{}.tmp", crate::backup::random_hex(8)));
        if copy_tree(&from, &aside).and_then(|_| std::fs::rename(&aside, &to)).is_err() {
            let _ = std::fs::remove_dir_all(&aside);
            let _ = std::fs::remove_file(&aside);
            return Err(StatusCode::INTERNAL_SERVER_ERROR);
        }
    }
    Ok(if existing.is_some() { StatusCode::NO_CONTENT } else { StatusCode::CREATED }.into_response())
}

fn conditions(headers: &HeaderMap, existing: Option<&std::fs::Metadata>) -> bool {
    let list = |name: header::HeaderName| headers.get(name).and_then(|v| v.to_str().ok()).map(str::to_owned);
    let matches = |list: &str| existing.is_some_and(|m| list.trim() == "*" || list.split(',').any(|t| t.trim() == etag(m)));
    list(header::IF_MATCH).is_none_or(|l| matches(&l)) && list(header::IF_NONE_MATCH).is_none_or(|l| !matches(&l))
}

async fn put(files: Arc<Files>, user: i64, target: Place, req: Request) -> Answer {
    let Place::In(area, parts) = target.clone() else { return Err(StatusCode::METHOD_NOT_ALLOWED) };
    if parts.is_empty() || req.headers().contains_key(header::CONTENT_RANGE) {
        return Err(if parts.is_empty() { StatusCode::METHOD_NOT_ALLOWED } else { StatusCode::BAD_REQUEST });
    }
    if area == Area::Media && parts.len() != 1 {
        return Err(StatusCode::FORBIDDEN);
    }
    let headers = req.headers().clone();
    let length = match headers.get(header::CONTENT_LENGTH) {
        Some(value) => Some(value.to_str().ok().and_then(|v| v.parse::<u64>().ok()).ok_or(StatusCode::BAD_REQUEST)?),
        None => None,
    };
    let limit = largest_file(area);
    if length.is_some_and(|l| l > limit) {
        return Err(StatusCode::INSUFFICIENT_STORAGE);
    }
    // Checked before the content is received and again before it takes its place.
    let check = {
        let (files, target, headers, parts) = (files.clone(), target.clone(), headers.clone(), parts.clone());
        move || -> Result<(PathBuf, bool), StatusCode> {
            if !unlocked(user, &target, false, &sent_tokens(&headers)) {
                return Err(StatusCode::LOCKED);
            }
            let root = area_root(&files, user, area).ok_or(StatusCode::INTERNAL_SERVER_ERROR)?;
            let path = locate(&root, &parts)?;
            let existing = std::fs::symlink_metadata(&path).ok();
            if existing.as_ref().is_some_and(|m| !m.is_file()) {
                return Err(StatusCode::METHOD_NOT_ALLOWED);
            }
            if !conditions(&headers, existing.as_ref()) {
                return Err(StatusCode::PRECONDITION_FAILED);
            }
            Ok((path, existing.is_some()))
        }
    };
    let worker = files.clone();
    let first = check.clone();
    let (folder, free) = blocking(move || {
        Some(first().and_then(|_| {
            let folder = media::temp_dir(&worker, user).ok_or(StatusCode::INTERNAL_SERVER_ERROR)?;
            let free = media::free_bytes(&folder).unwrap_or(0).saturating_sub(media::MINIMUM_FREE_SPACE);
            Ok((folder, free))
        }))
    })
    .await
    .unwrap_or(Err(StatusCode::INTERNAL_SERVER_ERROR))?;
    if length.is_some_and(|l| l > free) {
        return Err(StatusCode::INSUFFICIENT_STORAGE);
    }
    let spooled = Spooled(folder.join(format!("drive-{}.tmp", crate::backup::random_hex(8))));
    let body = req.into_body();
    match length {
        Some(length) => match spool(body, &spooled.0, length).await {
            Some(true) => {}
            Some(false) => return Err(StatusCode::BAD_REQUEST),
            None => return Err(StatusCode::INTERNAL_SERVER_ERROR),
        },
        None => match spool_unknown(body, &spooled.0, limit.min(free)).await {
            Some(Some(_)) => {}
            Some(None) => return Err(StatusCode::INSUFFICIENT_STORAGE),
            None => return Err(StatusCode::INTERNAL_SERVER_ERROR),
        },
    }
    blocking(move || {
        Some(check().and_then(|(path, existed)| {
            if existed {
                forget_thumbnails(&files, area, &path);
            }
            std::fs::rename(&spooled.0, &path).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
            let mut response = if existed { StatusCode::NO_CONTENT } else { StatusCode::CREATED }.into_response();
            if let Some(tag) = std::fs::metadata(&path).ok().and_then(|m| HeaderValue::from_str(&etag(&m)).ok()) {
                response.headers_mut().insert(header::ETAG, tag);
            }
            Ok(response)
        }))
    })
    .await
    .unwrap_or(Err(StatusCode::INTERNAL_SERVER_ERROR))
}

fn lock(files: &Files, user: i64, target: &Place, headers: &HeaderMap, body: &str) -> Answer {
    let Place::In(area, parts) = target else { return Err(StatusCode::FORBIDDEN) };
    let root = area_root(files, user, *area).ok_or(StatusCode::INTERNAL_SERVER_ERROR)?;
    let path = locate(&root, parts)?;
    let tokens = sent_tokens(headers);
    let timeout = lock_timeout(headers);
    let shown = |lock: &Lock, folder: bool| {
        format!("<D:prop xmlns:D=\"DAV:\"><D:lockdiscovery>{}</D:lockdiscovery></D:prop>", active_lock(lock, folder))
    };
    if body.trim().is_empty() {
        let mut locks = LOCKS.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        let found = locks.iter_mut().find(|l| l.user == user && l.until > now && tokens.contains(&l.token) && covers(&l.place, target));
        let lock = found.ok_or(StatusCode::PRECONDITION_FAILED)?;
        lock.until = now + timeout;
        return Ok(xml(StatusCode::OK, shown(lock, path.is_dir())));
    }
    let found = elements(body).ok_or(StatusCode::BAD_REQUEST)?;
    if found.iter().any(|(space, name, ..)| space == "DAV:" && name == "shared") {
        return Err(StatusCode::CONFLICT);
    }
    let deep = headers.get("depth").is_none_or(|v| v != "0");
    if !unlocked(user, target, deep, "") {
        return Err(StatusCode::LOCKED);
    }
    let mut created = false;
    if std::fs::symlink_metadata(&path).is_err() {
        if *area == Area::Media && parts.len() != 1 {
            return Err(StatusCode::FORBIDDEN);
        }
        std::fs::OpenOptions::new().write(true).create_new(true).open(&path).map_err(|_| StatusCode::CONFLICT)?;
        created = true;
    }
    let owner = found.iter().position(|(space, name, ..)| space == "DAV:" && name == "owner").map_or(String::new(), |at| {
        let depth = found[at].2;
        found[at..].iter().enumerate().take_while(|(i, e)| *i == 0 || e.2 > depth).map(|(_, e)| e.3.as_str()).collect::<String>()
    });
    let random = crate::backup::random_hex(16);
    let token =
        format!("opaquelocktoken:{}-{}-{}-{}-{}", &random[..8], &random[8..12], &random[12..16], &random[16..20], &random[20..32]);
    let lock = Lock { token, user, place: target.clone(), deep, until: Instant::now() + timeout, owner: owner.chars().take(200).collect() };
    let mut response = xml(if created { StatusCode::CREATED } else { StatusCode::OK }, shown(&lock, path.is_dir()));
    response.headers_mut().insert("lock-token", HeaderValue::from_str(&format!("<{}>", lock.token)).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?);
    let mut locks = LOCKS.lock().unwrap_or_else(|e| e.into_inner());
    if locks.len() >= MAX_LOCKS {
        return Err(StatusCode::SERVICE_UNAVAILABLE);
    }
    locks.push(lock);
    Ok(response)
}

fn unlock(user: i64, target: &Place, headers: &HeaderMap) -> Answer {
    let tokens = sent_tokens(headers);
    let mut locks = LOCKS.lock().unwrap_or_else(|e| e.into_inner());
    let before = locks.len();
    locks.retain(|l| !(l.user == user && covers(&l.place, target) && tokens.contains(&l.token)));
    if locks.len() < before { Ok(StatusCode::NO_CONTENT.into_response()) } else { Err(StatusCode::CONFLICT) }
}

async fn get(files: Arc<Files>, user: i64, target: Place, headers: &HeaderMap) -> Answer {
    let place = target.clone();
    let found = blocking(move || {
        let Place::In(area, parts) = &place else { return Some(Ok(None)) };
        let root = area_root(&files, user, *area)?;
        Some(match locate(&root, parts) {
            Ok(path) => match std::fs::metadata(&path) {
                Ok(meta) if meta.is_file() => Ok(Some((path, etag(&meta)))),
                Ok(_) => Ok(None),
                Err(_) => Err(StatusCode::NOT_FOUND),
            },
            Err(_) => Err(StatusCode::NOT_FOUND),
        })
    })
    .await
    .unwrap_or(Err(StatusCode::INTERNAL_SERVER_ERROR))?;
    let Some((path, tag)) = found else {
        return Ok("This address is a network drive. Connect to it from the file manager of your computer.\n".into_response());
    };
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file").to_owned();
    // The tag shown in listings must be the one sent with the file, so conditions are checked here.
    let mut plain = headers.clone();
    for name in [header::IF_NONE_MATCH, header::IF_MATCH] {
        plain.remove(name);
    }
    if headers.get(header::IF_RANGE).is_some_and(|v| v.as_bytes() != tag.as_bytes()) {
        plain.remove(header::RANGE);
    }
    plain.remove(header::IF_RANGE);
    let known = |name: header::HeaderName| {
        headers.get(name).and_then(|v| v.to_str().ok()).map(|v| v.trim() == "*" || v.split(',').any(|t| t.trim() == tag))
    };
    if known(header::IF_MATCH) == Some(false) {
        return Err(StatusCode::PRECONDITION_FAILED);
    }
    let value = HeaderValue::from_str(&tag).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    if known(header::IF_NONE_MATCH) == Some(true) {
        return Ok((StatusCode::NOT_MODIFIED, [(header::ETAG, value)]).into_response());
    }
    let wanted = wanted(&plain).ok_or(StatusCode::BAD_REQUEST)?;
    // `attachment`: a page kept on the drive must not run as part of this site.
    let shown = disposition_as("attachment", &name);
    let mut response = send_file(&path, &name, &content_type(&name), Some(&shown), &wanted).await.ok_or(StatusCode::INTERNAL_SERVER_ERROR)?;
    response.headers_mut().insert(header::ETAG, value);
    Ok(response)
}

async fn answer(files: Arc<Files>, user: i64, target: Place, req: Request) -> Answer {
    let (method, headers) = (req.method().as_str().to_owned(), req.headers().clone());
    match method.as_str() {
        "OPTIONS" => return Ok(StatusCode::OK.into_response()),
        "GET" | "HEAD" => return get(files, user, target, &headers).await,
        "PUT" => return put(files, user, target, req).await,
        "PROPFIND" | "PROPPATCH" | "LOCK" | "UNLOCK" | "MKCOL" | "DELETE" | "COPY" | "MOVE" => {}
        _ => return Err(StatusCode::METHOD_NOT_ALLOWED),
    }
    let body = to_bytes(req.into_body(), 64 * 1024).await.map_err(|_| StatusCode::PAYLOAD_TOO_LARGE)?;
    let body = String::from_utf8(body.to_vec()).map_err(|_| StatusCode::BAD_REQUEST)?;
    blocking(move || {
        Some(match method.as_str() {
            "PROPFIND" => match headers.get("depth").map(|v| v.as_bytes()) {
                Some(b"0") => propfind(&files, user, &target, false),
                Some(b"1") => propfind(&files, user, &target, true),
                _ => Err(StatusCode::FORBIDDEN),
            },
            "LOCK" => lock(&files, user, &target, &headers, &body),
            "UNLOCK" => unlock(user, &target, &headers),
            "COPY" | "MOVE" => transfer(&files, user, &target, &headers, method == "MOVE"),
            _ => change(&files, user, &target, &method, &headers, &body),
        })
    })
    .await
    .unwrap_or(Err(StatusCode::INTERNAL_SERVER_ERROR))
}

/// `MKCOL`, `DELETE` and `PROPPATCH`.
fn change(files: &Files, user: i64, target: &Place, method: &str, headers: &HeaderMap, body: &str) -> Answer {
    let Place::In(area, parts) = target else { return Err(StatusCode::FORBIDDEN) };
    let root = area_root(files, user, *area).ok_or(StatusCode::INTERNAL_SERVER_ERROR)?;
    let path = locate(&root, parts)?;
    let exists = std::fs::symlink_metadata(&path).ok();
    if method == "MKCOL" && exists.is_some() {
        return Err(StatusCode::METHOD_NOT_ALLOWED);
    }
    if method != "MKCOL" && exists.is_none() {
        return Err(StatusCode::NOT_FOUND);
    }
    if parts.is_empty() && method == "DELETE" {
        return Err(StatusCode::FORBIDDEN);
    }
    if !unlocked(user, target, method == "DELETE", &sent_tokens(headers)) {
        return Err(StatusCode::LOCKED);
    }
    match method {
        "MKCOL" if !body.is_empty() => Err(StatusCode::UNSUPPORTED_MEDIA_TYPE),
        // The Media page shows a single level.
        "MKCOL" if *area == Area::Media => Err(StatusCode::FORBIDDEN),
        "MKCOL" => {
            std::fs::create_dir(&path).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
            Ok(StatusCode::CREATED.into_response())
        }
        "DELETE" => {
            remove(files, *area, &path)?;
            release(user, target);
            Ok(StatusCode::NO_CONTENT.into_response())
        }
        _ => proppatch(&path, exists.is_some_and(|m| m.is_dir()), target, body),
    }
}

pub async fn handle(files: Arc<Files>, req: Request) -> Result<Response, Request> {
    let path = req.uri().path();
    if path != PREFIX && !path.starts_with("/dav/") {
        return Err(req);
    }
    let target = place(path);
    let (db, headers) = (files.db.clone(), req.headers().clone());
    let mut response = match blocking(move || Some(signed_in(&db, &headers))).await.flatten() {
        None => {
            let mut refused = error(StatusCode::UNAUTHORIZED, "Sign in with your account name and a drive key.");
            refused.headers_mut().insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Basic realm=\"Drive\", charset=\"UTF-8\""));
            refused
        }
        Some(user) => match target {
            None => StatusCode::NOT_FOUND.into_response(),
            Some(target) => answer(files, user.id, target, req).await.unwrap_or_else(|status| (status, Body::empty()).into_response()),
        },
    };
    let headers = response.headers_mut();
    headers.insert("dav", HeaderValue::from_static("1, 2"));
    headers.insert("ms-author-via", HeaderValue::from_static("DAV"));
    headers.insert(header::ALLOW, HeaderValue::from_static(ALLOWED));
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.entry(header::CACHE_CONTROL).or_insert(HeaderValue::from_static("no-store"));
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inside(area: Area, parts: &[&str]) -> Place {
        Place::In(area, parts.iter().map(|p| p.to_string()).collect())
    }

    #[test]
    fn paths_stay_in_the_two_folders() {
        assert_eq!(place("/dav"), Some(Place::Root));
        assert_eq!(place("/dav/"), Some(Place::Root));
        assert_eq!(place("/dav/Files/a%20b/%C8%99.txt"), Some(inside(Area::Files, &["a b", "ș.txt"])));
        assert_eq!(place("/dav/media/"), Some(inside(Area::Media, &[])));
        for bad in ["/dav/Other", "/dav/Files/../x", "/dav/Files/%2e%2e/x", "/dav/Files/a%2F..%2Fb", "/dav/Files//a", "/dav/Files/a%5Cb", "/dav/Files/%00", "/davx", "/dav/Files/%zz"] {
            assert_eq!(place(bad), None, "{bad}");
        }
        assert_eq!(address(&inside(Area::Files, &["a b", "ș.txt"]), false), "/dav/Files/a%20b/%C8%99.txt");
        assert_eq!(address(&inside(Area::Media, &[]), true), "/dav/Media/");
    }

    #[test]
    fn keys_are_long_and_forgiving() {
        let key = new_key().unwrap();
        assert_eq!((key.len(), key.matches('-').count()), (29, 4));
        assert_ne!(key, new_key().unwrap());
        assert_eq!(key_hash(&key), key_hash(&key.replace('-', "").to_uppercase()));
    }

    #[test]
    fn reads_what_clients_send() {
        let body = "<?xml version=\"1.0\"?><D:propertyupdate xmlns:D=\"DAV:\" xmlns:Z=\"urn:schemas-microsoft-com:\"><D:set><D:prop>\
                    <Z:Win32LastModifiedTime>Tue, 01 Dec 2026 10:00:00 GMT</Z:Win32LastModifiedTime><color xmlns='x:y'/></D:prop></D:set></D:propertyupdate>";
        let found = elements(body).unwrap();
        assert_eq!(found[3], ("urn:schemas-microsoft-com:".into(), "Win32LastModifiedTime".into(), 3, "Tue, 01 Dec 2026 10:00:00 GMT".into()));
        assert_eq!((found[4].0.as_str(), found[4].1.as_str()), ("x:y", "color"));
        for bad in ["<a>", "<a></b>", "<!DOCTYPE a [<!ENTITY x \"y\">]><a/>", "<a b=c/>", "<a"] {
            assert!(elements(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn a_lock_protects_what_it_covers() {
        let user = -77;
        let folder = inside(Area::Files, &["locked"]);
        let file = inside(Area::Files, &["locked", "a.txt"]);
        let lock = Lock { token: "opaquelocktoken:t1".into(), user, place: folder.clone(), deep: true, until: Instant::now() + MAX_LOCK, owner: String::new() };
        LOCKS.lock().unwrap().push(lock);
        assert!(!unlocked(user, &file, false, "") && !unlocked(user, &folder, false, ""));
        assert!(unlocked(user, &file, false, "(<opaquelocktoken:t1>)"));
        assert!(unlocked(user, &inside(Area::Files, &["lockedx"]), true, "") && unlocked(user + 1, &file, false, ""));
        assert!(!unlocked(user, &inside(Area::Files, &[]), true, ""), "deleting the parent");
        release(user, &folder);
        assert!(unlocked(user, &file, false, ""));
    }
}
