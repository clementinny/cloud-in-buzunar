//! The Photos page: every photo and film of a user by the day it was taken, and albums made of them.
//!
//!   `GET    /api/photos`
//!   `GET    /api/albums`               `POST /api/albums` `{"name", "photos"?}`
//!   `GET    /api/albums/<id>`          `PATCH` `{"name"?, "cover"?}`   `DELETE`
//!   `POST   /api/albums/<id>/photos`   `{"add"?: [paths], "remove"?: [paths]}`
//!   `POST   /api/albums/<id>/share`    `{"expiry_hours", "allow_download"}`   `DELETE`
//!   `GET    /api/albums/<id>/zip`
//!
//! An album only points at files of the media library. It remembers the size and date of each one,
//! so a different file that later takes the same name is never shown in it, nor through its link.

use crate::{
    files::{Files, blocking, error, find_user, id, isoformat, open, refresh, relative_posix, resolve, sha256_hex},
    jpeg, media,
};
use axum::{
    Json,
    body::{Body, to_bytes},
    extract::Request,
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use chrono::{DateTime, Datelike as _, Timelike as _, Utc};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde_json::{Map, Value, json};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::UNIX_EPOCH,
};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _, DuplexStream};

const MAX_BODY: usize = 1024 * 1024;
const MAX_ALBUMS: i64 = 500;
const MAX_PHOTOS: i64 = 5000;
const EXPIRY_HOURS: [i64; 4] = [24, 168, 720, 8760];
/// Above this a `.zip` needs an extension that not every phone can open.
const MAX_ZIP: u64 = 4_000_000_000;

const TABLES: &str = "
CREATE TABLE IF NOT EXISTS media_albums (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    owner_user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    cover_path TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS media_album_items (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    album_id INTEGER NOT NULL REFERENCES media_albums(id) ON DELETE CASCADE,
    path TEXT NOT NULL,
    size_bytes INTEGER NOT NULL,
    modified_at INTEGER NOT NULL,
    UNIQUE (album_id, path)
);
CREATE TABLE IF NOT EXISTS media_album_shares (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    album_id INTEGER NOT NULL REFERENCES media_albums(id) ON DELETE CASCADE,
    token_hash TEXT NOT NULL UNIQUE,
    allow_download INTEGER NOT NULL,
    expires_at TEXT NOT NULL,
    created_at TEXT NOT NULL,
    views INTEGER NOT NULL DEFAULT 0,
    last_viewed_at TEXT
);";

pub fn start(data: &Path) {
    if let Err(problem) = open(&data.join("cloud-in-buzunar.sqlite3"), true).and_then(|db| db.execute_batch(TABLES)) {
        eprintln!("albums: {problem}");
    }
}

// --------------------------------------------------------------- photos

#[derive(Clone)]
pub struct Photo {
    /// In its album; 0 outside of one.
    pub id: i64,
    pub path: String,
    pub kind: &'static str,
    pub size: u64,
    pub modified: i64,
    pub taken: Option<String>,
    pub file: PathBuf,
}

impl Photo {
    pub fn video(&self) -> bool {
        self.kind == "video"
    }

    fn json(&self) -> Value {
        json!({"path": self.path, "media_type": self.kind, "size_bytes": self.size, "modified_at": self.modified, "taken": self.taken})
    }
}

/// The date inside a photo never changes, and reading it means opening the file.
static TAKEN: Mutex<Option<HashMap<String, Option<String>>>> = Mutex::new(None);

fn taken(file: &Path, name: &str, size: u64, modified: i64) -> Option<String> {
    let extension = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    if !matches!(extension.as_str(), "jpg" | "jpeg") {
        return jpeg::from_name(name);
    }
    let key = format!("{size}|{modified}|{}", file.display());
    if let Some(known) = TAKEN.lock().ok().and_then(|cache| cache.as_ref()?.get(&key).cloned()) {
        return known;
    }
    let found = jpeg::look(file).taken.or_else(|| jpeg::from_name(name));
    if let Ok(mut cache) = TAKEN.lock() {
        let cache = cache.get_or_insert_default();
        if cache.len() > 20_000 {
            cache.clear();
        }
        cache.insert(key, found.clone());
    }
    found
}

/// `None` for anything that is not a photo or a film, a link to elsewhere included.
fn photo(root: &Path, path: &str) -> Option<Photo> {
    let file = root.join(path);
    let meta = std::fs::symlink_metadata(&file).ok().filter(|m| m.is_file())?;
    let name = file.file_name()?.to_str()?.to_owned();
    let kind = media::detect(&name)?.0.filter(|kind| matches!(*kind, "image" | "video"))?;
    let modified = meta.modified().ok()?.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    let taken = taken(&file, &name, meta.len(), modified);
    Some(Photo { id: 0, path: path.to_owned(), kind, size: meta.len(), modified, taken, file })
}

pub fn library(files: &Files, user: i64) -> Option<Vec<Photo>> {
    let root = media::user_root(files, user)?;
    let entries = std::fs::read_dir(&root).ok()?;
    Some(entries.flatten().filter_map(|entry| photo(&root, entry.file_name().to_str()?)).collect())
}

/// The photos of an album that are still the same files.
pub fn photos(files: &Files, db: &Connection, album: i64, owner: i64) -> Option<Vec<Photo>> {
    let root = media::user_root(files, owner)?;
    let mut statement =
        db.prepare("SELECT id, path, size_bytes, modified_at FROM media_album_items WHERE album_id = ?1 ORDER BY id").ok()?;
    let rows = statement
        .query_map([album], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, i64>(3)?)))
        .ok()?;
    let mut found = Vec::new();
    for row in rows {
        let (id, path, size, modified) = row.ok()?;
        if let Some(photo) = photo(&root, &path).filter(|p| p.size as i64 == size && p.modified == modified) {
            found.push(Photo { id, ..photo });
        }
    }
    Some(found)
}

// --------------------------------------------------------------- albums

/// `Err`: a refusal for the browser.
type Answer = Option<Result<Value, Response>>;

fn refuse(status: StatusCode, message: &str) -> Answer {
    Some(Err(error(status, message)))
}

fn album_name(value: Option<&Value>) -> Option<String> {
    let name = value?.as_str()?.trim();
    (!name.is_empty() && name.chars().count() <= 80 && !name.chars().any(char::is_control)).then(|| name.to_owned())
}

/// Library paths from a request; `None` if one of them is not a photo of this user.
fn chosen(files: &Files, user: i64, value: Option<&Value>) -> Option<Vec<Photo>> {
    let Some(value) = value else { return Some(Vec::new()) };
    let root = media::user_root(files, user)?;
    let paths = value.as_array().filter(|paths| paths.len() as i64 <= MAX_PHOTOS)?;
    paths
        .iter()
        .map(|path| {
            let target = resolve(&root, path.as_str()?).ok()?;
            photo(&root, &relative_posix(&root, &target)?)
        })
        .collect()
}

fn add(db: &Connection, album: i64, photos: &[Photo]) -> rusqlite::Result<()> {
    let mut statement = db.prepare(
        "INSERT INTO media_album_items (album_id, path, size_bytes, modified_at) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (album_id, path) DO UPDATE SET size_bytes = excluded.size_bytes, modified_at = excluded.modified_at",
    )?;
    for photo in photos {
        statement.execute(params![album, photo.path, photo.size as i64, photo.modified])?;
    }
    Ok(())
}

fn describe(files: &Files, db: &Connection, album: i64, owner: i64) -> Option<(Value, Vec<Photo>)> {
    let (name, cover, created): (String, Option<String>, String) = db
        .query_row("SELECT name, cover_path, created_at FROM media_albums WHERE id = ?1", [album], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .ok()?;
    let photos = photos(files, db, album, owner)?;
    // The chosen cover, otherwise the newest photo, otherwise the newest film.
    let when = |p: &&Photo| (p.kind == "image", p.taken.clone(), p.modified);
    let cover = photos.iter().find(|p| Some(&p.path) == cover.as_ref()).or_else(|| photos.iter().max_by_key(when));
    let share = db
        .query_row(
            "SELECT expires_at, allow_download, views, last_viewed_at FROM media_album_shares
             WHERE album_id = ?1 AND expires_at > ?2 ORDER BY id DESC LIMIT 1",
            params![album, isoformat(Utc::now())],
            |r| {
                Ok(json!({"expires_at": r.get::<_, String>(0)?, "allow_download": r.get::<_, bool>(1)?,
                          "views": r.get::<_, i64>(2)?, "last_viewed_at": r.get::<_, Option<String>>(3)?}))
            },
        )
        .optional()
        .ok()?;
    let value = json!({"id": album, "name": name, "count": photos.len(), "created_at": created,
                       "size_bytes": photos.iter().map(|p| p.size).sum::<u64>(), "cover": cover.map(Photo::json), "share": share});
    Some((value, photos))
}

fn list(files: &Files, db: &Connection, user: i64) -> Answer {
    let mut statement = db.prepare("SELECT id FROM media_albums WHERE owner_user_id = ?1 ORDER BY updated_at DESC, id DESC").ok()?;
    let ids: Vec<i64> = statement.query_map([user], |r| r.get(0)).ok()?.collect::<Result<_, _>>().ok()?;
    let albums: Vec<Value> = ids.into_iter().map(|album| Some(describe(files, db, album, user)?.0)).collect::<Option<_>>()?;
    Some(Ok(json!({"albums": albums})))
}

fn create(files: &Files, db: &mut Connection, user: i64, payload: &Map<String, Value>) -> Answer {
    let Some(name) = album_name(payload.get("name")) else {
        return refuse(StatusCode::BAD_REQUEST, "Give the album a name of at most 80 characters.");
    };
    let Some(photos) = chosen(files, user, payload.get("photos")) else {
        return refuse(StatusCode::BAD_REQUEST, "One of the photos is no longer in the library.");
    };
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate).ok()?;
    let count: i64 = tx.query_row("SELECT count(*) FROM media_albums WHERE owner_user_id = ?1", [user], |r| r.get(0)).ok()?;
    if count >= MAX_ALBUMS {
        return refuse(StatusCode::CONFLICT, "Delete an album you no longer need first.");
    }
    let now = isoformat(Utc::now());
    tx.execute(
        "INSERT INTO media_albums (owner_user_id, name, created_at, updated_at) VALUES (?1, ?2, ?3, ?3)",
        params![user, name, now],
    )
    .ok()?;
    let album = tx.last_insert_rowid();
    add(&tx, album, &photos).ok()?;
    tx.commit().ok()?;
    Some(Ok(describe(files, db, album, user)?.0))
}

fn change(files: &Files, db: &mut Connection, user: i64, album: i64, payload: &Map<String, Value>) -> Answer {
    if payload.contains_key("name") {
        let Some(name) = album_name(payload.get("name")) else {
            return refuse(StatusCode::BAD_REQUEST, "Give the album a name of at most 80 characters.");
        };
        db.execute("UPDATE media_albums SET name = ?1 WHERE id = ?2", params![name, album]).ok()?;
    }
    if let Some(cover) = payload.get("cover").and_then(Value::as_str) {
        let changed = db
            .execute(
                "UPDATE media_albums SET cover_path = ?1
                 WHERE id = ?2 AND EXISTS (SELECT 1 FROM media_album_items WHERE album_id = ?2 AND path = ?1)",
                params![cover, album],
            )
            .ok()?;
        if changed == 0 {
            return refuse(StatusCode::BAD_REQUEST, "This photo is not in the album.");
        }
    }
    Some(Ok(describe(files, db, album, user)?.0))
}

fn change_photos(files: &Files, db: &mut Connection, user: i64, album: i64, payload: &Map<String, Value>) -> Answer {
    let Some(added) = chosen(files, user, payload.get("add")) else {
        return refuse(StatusCode::BAD_REQUEST, "One of the photos is no longer in the library.");
    };
    let empty = Vec::new();
    let removed = payload.get("remove").and_then(Value::as_array).unwrap_or(&empty);
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate).ok()?;
    for path in removed.iter().filter_map(Value::as_str) {
        tx.execute("DELETE FROM media_album_items WHERE album_id = ?1 AND path = ?2", params![album, path]).ok()?;
    }
    add(&tx, album, &added).ok()?;
    let count: i64 = tx.query_row("SELECT count(*) FROM media_album_items WHERE album_id = ?1", [album], |r| r.get(0)).ok()?;
    if count > MAX_PHOTOS {
        return refuse(StatusCode::CONFLICT, "An album can have at most 5000 photos.");
    }
    tx.execute("UPDATE media_albums SET updated_at = ?1 WHERE id = ?2", params![isoformat(Utc::now()), album]).ok()?;
    tx.commit().ok()?;
    Some(Ok(describe(files, db, album, user)?.0))
}

fn delete(db: &mut Connection, album: i64) -> Answer {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate).ok()?;
    for sql in [
        "DELETE FROM media_album_shares WHERE album_id = ?1",
        "DELETE FROM media_album_items WHERE album_id = ?1",
        "DELETE FROM media_albums WHERE id = ?1",
    ] {
        tx.execute(sql, [album]).ok()?;
    }
    tx.commit().ok()?;
    Some(Ok(json!({"deleted": album})))
}

/// One link for each album: a new one replaces the old, whose text is not kept anywhere.
fn share(db: &mut Connection, album: i64, payload: &Map<String, Value>) -> Answer {
    let hours = payload.get("expiry_hours").and_then(Value::as_i64).filter(|hours| EXPIRY_HOURS.contains(hours));
    let (Some(hours), Some(allow)) = (hours, payload.get("allow_download").and_then(Value::as_bool)) else {
        return refuse(StatusCode::BAD_REQUEST, "Invalid share settings");
    };
    let mut random = [0u8; 32];
    std::io::Read::read_exact(&mut std::fs::File::open("/dev/urandom").ok()?, &mut random).ok()?;
    let token = crate::web::b64_encode(&random);
    let (now, expires) = (isoformat(Utc::now()), isoformat(Utc::now() + chrono::Duration::hours(hours)));
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate).ok()?;
    tx.execute("DELETE FROM media_album_shares WHERE album_id = ?1", [album]).ok()?;
    tx.execute(
        "INSERT INTO media_album_shares (album_id, token_hash, allow_download, expires_at, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![album, sha256_hex(&token), allow, expires, now],
    )
    .ok()?;
    tx.commit().ok()?;
    Some(Ok(json!({"url": format!("/a/{token}"), "expires_at": expires, "allow_download": allow})))
}

// ------------------------------------------------------------------ zip

/// Names are unique: the library is a single folder.
struct Packed {
    name: Vec<u8>,
    file: PathBuf,
    size: u32,
    crc: u32,
    offset: u32,
    stamp: [u8; 4],
}

/// Date and time as a `.zip` keeps them, from the photo's own date.
fn stamp(photo: &Photo) -> [u8; 4] {
    let time = photo
        .taken
        .as_deref()
        .and_then(|t| chrono::NaiveDateTime::parse_from_str(t, "%Y-%m-%dT%H:%M:%S").ok())
        .or_else(|| DateTime::from_timestamp(photo.modified, 0).map(|t| t.naive_utc()))
        .unwrap_or_default();
    let date = ((time.year().clamp(1980, 2107) - 1980) as u16) << 9 | (time.month() as u16) << 5 | time.day() as u16;
    let clock = (time.hour() as u16) << 11 | (time.minute() as u16) << 5 | (time.second() / 2) as u16;
    let ([a, b], [c, d]) = (clock.to_le_bytes(), date.to_le_bytes());
    [a, b, c, d]
}

/// The part common to both headers of a file: UTF-8 name, stored as it is, check sum after the data.
fn common(item: &Packed, crc: u32, sizes: u32) -> Vec<u8> {
    let mut out = vec![20, 0, 0x08, 0x08, 0, 0];
    out.extend(item.stamp);
    out.extend(crc.to_le_bytes());
    out.extend(sizes.to_le_bytes());
    out.extend(sizes.to_le_bytes());
    out.extend((item.name.len() as u16).to_le_bytes());
    out.extend([0, 0]);
    out
}

async fn pack(mut out: DuplexStream, mut items: Vec<Packed>) -> std::io::Result<()> {
    let mut at = 0u32;
    let mut buffer = vec![0u8; 256 * 1024];
    for item in &mut items {
        item.offset = at;
        let head = [b"PK\x03\x04".to_vec(), common(item, 0, 0), item.name.clone()].concat();
        out.write_all(&head).await?;
        let mut file = tokio::fs::File::open(&item.file).await?;
        let (mut left, mut crc) = (item.size as usize, flate2::Crc::new());
        while left > 0 {
            let wanted = left.min(buffer.len());
            let count = file.read(&mut buffer[..wanted]).await?;
            if count == 0 {
                // Shortened meanwhile: a broken download is better than a wrong one.
                return Err(std::io::ErrorKind::UnexpectedEof.into());
            }
            crc.update(&buffer[..count]);
            out.write_all(&buffer[..count]).await?;
            left -= count;
        }
        item.crc = crc.sum();
        let mut end = b"PK\x07\x08".to_vec();
        for value in [item.crc, item.size, item.size] {
            end.extend(value.to_le_bytes());
        }
        out.write_all(&end).await?;
        at += head.len() as u32 + item.size + end.len() as u32;
    }
    let mut directory = Vec::new();
    for item in &items {
        directory.extend(b"PK\x01\x02\x14\x00");
        directory.extend(common(item, item.crc, item.size));
        directory.extend([0; 10]);
        directory.extend(item.offset.to_le_bytes());
        directory.extend(&item.name);
    }
    let count = (items.len() as u16).to_le_bytes();
    let mut end = b"PK\x05\x06\0\0\0\0".to_vec();
    end.extend([count, count].concat());
    end.extend((directory.len() as u32).to_le_bytes());
    end.extend(at.to_le_bytes());
    end.extend([0, 0]);
    out.write_all(&[directory, end].concat()).await?;
    out.shutdown().await
}

pub fn zip(name: &str, photos: Vec<Photo>) -> Response {
    let items: Vec<Packed> = photos
        .iter()
        .filter_map(|p| {
            let size = u32::try_from(p.size).ok()?;
            Some(Packed { name: p.path.clone().into_bytes(), file: p.file.clone(), size, crc: 0, offset: 0, stamp: stamp(p) })
        })
        .collect();
    // 30 + 16 bytes around each file, 46 in the directory, 22 at the end.
    let length = items.iter().map(|i| u64::from(i.size) + 92 + 2 * i.name.len() as u64).sum::<u64>() + 22;
    if items.is_empty() {
        return error(StatusCode::NOT_FOUND, "The album is empty.");
    }
    if items.len() != photos.len() || length > MAX_ZIP {
        return error(StatusCode::PAYLOAD_TOO_LARGE, "The album is over 4 GB. Download its photos separately.");
    }
    let (writer, reader) = tokio::io::duplex(512 * 1024);
    tokio::spawn(async move {
        if let Err(problem) = pack(writer, items).await {
            if problem.kind() != std::io::ErrorKind::BrokenPipe {
                eprintln!("album zip: {problem}");
            }
        }
    });
    let file_name: String = name.chars().map(|c| if matches!(c, '/' | '\\' | ':' | '"' | '*' | '?' | '<' | '>' | '|') { '-' } else { c }).collect();
    let mut response = Response::new(Body::from_stream(tokio_util::io::ReaderStream::with_capacity(reader, 256 * 1024)));
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/zip"));
    headers.insert(header::CONTENT_LENGTH, HeaderValue::from(length));
    if let Ok(value) = HeaderValue::from_str(&crate::files::disposition_as("attachment", &format!("{file_name}.zip"))) {
        headers.insert(header::CONTENT_DISPOSITION, value);
    }
    response
}

// ------------------------------------------------------------- requests

enum Route {
    Photos,
    Albums,
    Album(i64),
    Items(i64),
    Share(i64),
    Zip(i64),
}

fn parse(path: &str) -> Option<Route> {
    if path == "/api/photos" {
        return Some(Route::Photos);
    }
    let rest = path.strip_prefix("/api/albums")?;
    if rest.is_empty() {
        return Some(Route::Albums);
    }
    let mut parts = rest.strip_prefix('/')?.split('/');
    let album = id(parts.next()?)?;
    let found = match parts.next() {
        None => Route::Album(album),
        Some("photos") => Route::Items(album),
        Some("share") => Route::Share(album),
        Some("zip") => Route::Zip(album),
        Some(_) => return None,
    };
    parts.next().is_none().then_some(found)
}

fn answer(files: &Files, route: &Route, method: &Method, headers: &HeaderMap, body: &[u8], user: i64) -> Option<Response> {
    let mut db = open(&files.db, true).ok()?;
    if !find_user(&db, user)?.is_some_and(|u| u.active) {
        return Some(error(StatusCode::UNAUTHORIZED, "Authentication required"));
    }
    if let Route::Album(album) | Route::Items(album) | Route::Share(album) | Route::Zip(album) = route {
        let owned = db
            .query_row("SELECT 1 FROM media_albums WHERE id = ?1 AND owner_user_id = ?2", [*album, user], |_| Ok(()))
            .optional()
            .ok()?;
        if owned.is_none() {
            return Some(error(StatusCode::NOT_FOUND, "Album not found"));
        }
    }
    let payload = crate::auth::json_object(headers, body);
    if matches!(*method, Method::POST | Method::PATCH) && payload.is_none() {
        return Some(error(StatusCode::BAD_REQUEST, "Invalid request"));
    }
    let payload = payload.unwrap_or_default();
    let result = match (method, route) {
        (&Method::GET, Route::Photos) => {
            let photos: Vec<Value> = library(files, user)?.iter().map(Photo::json).collect();
            Some(Ok(json!({"photos": photos})))
        }
        (&Method::GET, Route::Albums) => list(files, &db, user),
        (&Method::POST, Route::Albums) => create(files, &mut db, user, &payload),
        (&Method::GET, Route::Album(album)) => {
            let (mut value, photos) = describe(files, &db, *album, user)?;
            value["photos"] = photos.iter().map(Photo::json).collect();
            Some(Ok(value))
        }
        (&Method::PATCH, Route::Album(album)) => change(files, &mut db, user, *album, &payload),
        (&Method::DELETE, Route::Album(album)) => delete(&mut db, *album),
        (&Method::POST, Route::Items(album)) => change_photos(files, &mut db, user, *album, &payload),
        (&Method::POST, Route::Share(album)) => share(&mut db, *album, &payload),
        (&Method::DELETE, Route::Share(album)) => {
            db.execute("DELETE FROM media_album_shares WHERE album_id = ?1", [*album]).ok()?;
            Some(Ok(json!({"shared": false})))
        }
        (&Method::GET, Route::Zip(album)) => {
            let (value, photos) = describe(files, &db, *album, user)?;
            return Some(zip(value["name"].as_str()?, photos));
        }
        _ => refuse(StatusCode::METHOD_NOT_ALLOWED, "Method not allowed"),
    };
    Some(result?.map_or_else(|refusal| refusal, |value| Json(value).into_response()))
}

pub async fn handle(files: Arc<Files>, req: Request) -> Result<Response, Request> {
    let Some(route) = parse(req.uri().path()) else {
        return Err(req);
    };
    let now = Utc::now();
    let Some(session) = files.web.session(req.headers(), now) else {
        return Ok(error(StatusCode::UNAUTHORIZED, "Authentication required"));
    };
    let (parts, body) = req.into_parts();
    let Ok(body) = to_bytes(body, MAX_BODY).await else {
        return Ok(error(StatusCode::PAYLOAD_TOO_LARGE, "The request is too large."));
    };
    let (worker, user) = (files.clone(), session.user_id);
    // `zip` starts a task, so it needs the runtime of this one.
    let runtime = tokio::runtime::Handle::current();
    let answered = blocking(move || {
        let _entered = runtime.enter();
        answer(&worker, &route, &parts.method, &parts.headers, &body, user)
    })
    .await;
    let mut response = answered.unwrap_or_else(|| error(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error"));
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    refresh(&files, &session, now, &mut response);
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes() {
        assert!(matches!(parse("/api/photos"), Some(Route::Photos)));
        assert!(matches!(parse("/api/albums"), Some(Route::Albums)));
        assert!(matches!(parse("/api/albums/7"), Some(Route::Album(7))));
        assert!(matches!(parse("/api/albums/7/share"), Some(Route::Share(7))));
        for other in ["/api/photosx", "/api/albums/", "/api/albums/x", "/api/albums/7/", "/api/albums/7/zip/1", "/api/album"] {
            assert!(parse(other).is_none(), "{other}");
        }
    }

    #[test]
    fn names() {
        assert_eq!(album_name(Some(&json!("  Vară "))).as_deref(), Some("Vară"));
        for bad in [json!(""), json!("  "), json!("a\nb"), json!("x".repeat(81)), json!(5)] {
            assert!(album_name(Some(&bad)).is_none(), "{bad}");
        }
    }
}
