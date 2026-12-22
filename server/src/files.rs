//! Fișiere și linkuri temporare, partea de citire (etapa 4a din docs/rust-migration.md).
//!
//! Listarea seifurilor, descărcările (inclusiv `Range`) și linkurile publice `/s/<token>`,
//! cu aceleași reguli ca app/main.py și app/share_links.py și cu aceleași antete ca
//! `send_from_directory` din werkzeug. Descărcările se transmit în flux, fără să țină
//! ocupat un fir Gunicorn.
//!
//! Siguranță: căile sunt rezolvate cu `canonicalize` (ca `Path.resolve()` în Python),
//! apoi trebuie să rămână în seiful utilizatorului. Orice caz neobișnuit merge la Python
//! înainte de orice scriere: segmente `.`/`..`/goale, cale în afara seifului, fișier
//! lipsă, antete condiționale (`If-*`), `Range` complicat sau nesatisfiabil, nume ne-UTF-8.

use crate::{mime_table, status::python_iso, web::Web};
use axum::{
    Json,
    body::Body,
    extract::Request,
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use chrono::{DateTime, SecondsFormat, Utc};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use unicode_normalization::UnicodeNormalization;

pub struct Files {
    pub web: Arc<Web>,
    pub db: PathBuf,
    pub uploads: PathBuf,
}

// ------------------------------------------------------------------- căi

pub(crate) fn percent_decode(text: &str, plus_is_space: bool) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
                out.push(u8::from_str_radix(hex, 16).ok()?);
                i += 3;
            }
            b'+' if plus_is_space => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok().filter(|s| !s.contains('\0'))
}

/// Cale relativă simplă: fără `/` la început, fără segmente goale, `.` sau `..`, fără `\`.
#[allow(dead_code)]
pub(crate) fn simple_relative(path: &str) -> bool {
    !path.is_empty() && !path.contains('\\') && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

/// Primul parametru `name` din query, decodat ca în werkzeug (`+` devine spațiu).
/// `Some(None)`: lipsește; `None`: nu se poate decoda.
pub(crate) fn query_param(query: Option<&str>, name: &str) -> Option<Option<String>> {
    for pair in query.unwrap_or("").split('&') {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        if percent_decode(key, true)? == name {
            return Some(Some(percent_decode(value, true)?));
        }
    }
    Some(None)
}

/// Seiful unui utilizator; ca `get_user_upload_dir`, îl creează la prima folosire (cont nou).
fn canonical_root(uploads: &Path, user_id: i64) -> Option<PathBuf> {
    let root = uploads.join(user_id.to_string());
    std::fs::create_dir_all(&root).ok()?;
    std::fs::canonicalize(root).ok()
}

/// `resolve_user_path`: rezultatul trebuie să fie seiful sau un descendent al lui.
/// `os.path.realpath(path, strict=False)` din Python 3.14: legăturile se urmează, componentele
/// inexistente rămân, iar `..` urcă după rezolvarea legăturilor.
pub(crate) fn realpath(path: &str) -> String {
    let mut rest: Vec<Option<String>> = path.split('/').rev().map(|s| Some(s.to_owned())).collect();
    let mut count = rest.len();
    let mut current = if path.starts_with('/') {
        "/".to_owned()
    } else {
        std::env::current_dir().map(|d| d.to_string_lossy().into_owned()).unwrap_or_else(|_| "/".into())
    };
    let mut seen: std::collections::HashMap<String, Option<String>> = std::collections::HashMap::new();
    while count > 0 {
        let Some(item) = rest.pop() else {
            break;
        };
        let Some(name) = item else {
            if let Some(Some(link)) = rest.pop() {
                seen.insert(link, Some(current.clone()));
            }
            continue;
        };
        count -= 1;
        if name.is_empty() || name == "." {
            continue;
        }
        if name == ".." {
            current = match current.rfind('/') {
                Some(0) | None => "/".into(),
                Some(index) => current[..index].to_owned(),
            };
            continue;
        }
        let newpath = if current == "/" { format!("/{name}") } else { format!("{current}/{name}") };
        match std::fs::symlink_metadata(&newpath) {
            Ok(meta) if meta.file_type().is_symlink() => {}
            _ => {
                current = newpath;
                continue;
            }
        }
        if let Some(entry) = seen.get(&newpath) {
            current = entry.clone().unwrap_or(newpath);
            continue;
        }
        let Ok(target) = std::fs::read_link(&newpath) else {
            current = newpath;
            continue;
        };
        let target = target.to_string_lossy().into_owned();
        seen.insert(newpath.clone(), None);
        if target.starts_with('/') {
            current = "/".into();
        }
        rest.push(Some(newpath));
        rest.push(None);
        let parts: Vec<Option<String>> = target.split('/').rev().map(|s| Some(s.to_owned())).collect();
        count += parts.len();
        rest.extend(parts);
    }
    current
}

/// `resolve_user_path(user, relative)`: `Err` când calea iese din seif (`ValueError` în Python).
pub(crate) fn resolve(root: &Path, relative: &str) -> Result<PathBuf, ()> {
    if relative.contains('\0') {
        return Err(());
    }
    let base = root.to_str().ok_or(())?;
    let joined = if relative.starts_with('/') {
        relative.to_owned()
    } else if relative.is_empty() {
        base.to_owned()
    } else {
        format!("{base}/{relative}")
    };
    let target = PathBuf::from(realpath(&joined));
    if target == root || target.starts_with(root) { Ok(target) } else { Err(()) }
}

pub(crate) fn relative_posix(root: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(root).ok()?;
    rel.to_str().map(str::to_owned)
}

// --------------------------------------------------------------- listare

/// `str.casefold()` coincide cu `to_lowercase()` pentru ASCII și literele latine uzuale
/// (inclusiv ă â î ș ț); pentru restul, sortarea rămâne la Python.
fn casefold(name: &str) -> Option<String> {
    Some(crate::html_text::casefold(name))
}

pub(crate) fn float_mtime(meta: &std::fs::Metadata) -> f64 {
    // CPython: `st_mtime = sec + nsec * 1e-9` (double).
    meta.mtime() as f64 + meta.mtime_nsec() as f64 * 1e-9
}

/// `build_directory_listing`.
fn listing(root: &Path, directory: &Path) -> Option<Value> {
    if !std::fs::metadata(directory).ok()?.is_dir() {
        return None;
    }
    let current = relative_posix(root, directory)?;
    let parent = if directory == root {
        Value::Null
    } else {
        json!(relative_posix(root, directory.parent()?)?)
    };
    let mut children = Vec::new();
    for entry in std::fs::read_dir(directory).ok()? {
        let entry = entry.ok()?;
        let kind = entry.file_type().ok()?;
        if kind.is_symlink() || !(kind.is_dir() || kind.is_file()) {
            continue;
        }
        let name = entry.file_name().into_string().ok()?;
        let key = casefold(&name)?;
        children.push((!kind.is_dir(), key, name, entry.path(), kind.is_dir()));
    }
    // Sortare stabilă ca în Python: (nu e dosar, casefold(nume)), apoi ordinea din director.
    children.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
    let mut entries = Vec::new();
    for (_, _, name, path, is_dir) in children {
        let meta = std::fs::metadata(&path).ok()?;
        let mut entry = json!({
            "name": name,
            "path": relative_posix(root, &path)?,
            "type": if is_dir { "folder" } else { "file" },
            "modified_at": python_iso(float_mtime(&meta))?,
        });
        if !is_dir {
            entry["size_bytes"] = json!(meta.len());
        }
        entries.push(entry);
    }
    Some(json!({"path": current, "parent_path": parent, "count": entries.len(), "entries": entries}))
}

// ----------------------------------------------------------- descărcare

fn splitext(name: &str) -> (&str, &str) {
    let start = name.rfind('/').map_or(0, |i| i + 1);
    match name.rfind('.') {
        Some(dot) if dot > start && name[start..dot].bytes().any(|b| b != b'.') => (&name[..dot], &name[dot..]),
        _ => (name, ""),
    }
}

fn lookup(table: &[(&str, &'static str)], key: &str) -> Option<&'static str> {
    table.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
}

/// `mimetypes.guess_type(name)[0]` (strict) pentru nume fără `:`.
fn guess_type(name: &str) -> Option<&'static str> {
    guess_type_encoded(name).0
}

/// `mimetypes.guess_type(name)`: tipul și dacă există o codificare (`.gz`, `.bz2` etc.).
/// Codificarea din `mimetypes.guess_type(name)[1]` (de exemplu `gzip` pentru `.gz`).
pub(crate) fn guess_encoding(name: &str) -> Option<&'static str> {
    let mut path = name.to_owned();
    let (mut base, mut ext) = {
        let (b, e) = splitext(&path);
        (b.to_owned(), e.to_owned())
    };
    while let Some(replacement) = lookup(mime_table::SUFFIX_MAP, &ext.to_lowercase()) {
        path = format!("{base}{replacement}");
        let (b, e) = splitext(&path);
        (base, ext) = (b.to_owned(), e.to_owned());
    }
    lookup(mime_table::ENCODINGS_MAP, &ext)
}

pub(crate) fn guess_type_encoded(name: &str) -> (Option<&'static str>, bool) {
    let mut path = name.to_owned();
    let (mut base, mut ext) = {
        let (b, e) = splitext(&path);
        (b.to_owned(), e.to_owned())
    };
    while let Some(replacement) = lookup(mime_table::SUFFIX_MAP, &ext.to_lowercase()) {
        path = format!("{base}{replacement}");
        let (b, e) = splitext(&path);
        (base, ext) = (b.to_owned(), e.to_owned());
    }
    let encoded = lookup(mime_table::ENCODINGS_MAP, &ext).is_some();
    if encoded {
        let (_, e) = splitext(&base);
        ext = e.to_owned();
    }
    (lookup(mime_table::TYPES_MAP, &ext.to_lowercase()), encoded)
}

pub(crate) fn content_type(name: &str) -> String {
    let mime = guess_type(name).unwrap_or("application/octet-stream");
    let charset = mime.starts_with("text/")
        || mime.ends_with("+xml")
        || matches!(
            mime,
            "application/ecmascript"
                | "application/javascript"
                | "application/sql"
                | "application/xml"
                | "application/xml-dtd"
                | "application/xml-external-parsed-entity"
        );
    if charset { format!("{mime}; charset=utf-8") } else { mime.to_owned() }
}

const TOKEN_CHARS: &[u8] = b"!#$%&'*+-.0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ^_`abcdefghijklmnopqrstuvwxyz|~";

fn quote_header_value(value: &str) -> String {
    if value.is_empty() {
        return "\"\"".into();
    }
    if value.bytes().all(|b| TOKEN_CHARS.contains(&b)) {
        return value.to_owned();
    }
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

/// `Content-Disposition` din werkzeug `send_file(as_attachment=True, download_name=...)`.
fn disposition(name: &str) -> String {
    disposition_as("attachment", name)
}

/// `Content-Disposition` din werkzeug pentru `attachment` sau `inline`.
pub(crate) fn disposition_as(kind: &str, name: &str) -> String {
    if name.is_ascii() {
        return format!("{kind}; filename={}", quote_header_value(name));
    }
    let simple: String = name.nfkd().filter(char::is_ascii).collect();
    let mut quoted = String::new();
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric() || b"_.-~!#$&+^`|".contains(&byte) {
            quoted.push(byte as char);
        } else {
            quoted.push_str(&format!("%{byte:02X}"));
        }
    }
    format!("{kind}; filename={}; filename*=UTF-8''{quoted}", quote_header_value(&simple))
}

pub(crate) fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for byte in data {
        a = (a + u32::from(*byte)) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

/// `repr(float)` din Python pentru timpi Unix (fără exponent la valorile obișnuite).
fn python_float(value: f64) -> Option<String> {
    if !value.is_finite() || value.abs() >= 1e16 || (value != 0.0 && value.abs() < 1e-4) {
        return None;
    }
    let text = format!("{value}");
    Some(if text.contains('.') { text } else { format!("{text}.0") })
}

/// Antetele care decid răspunsul lui `send_file(conditional=True)` din werkzeug.
#[derive(Debug, Default, PartialEq, Clone)]
pub(crate) struct Wanted {
    range: Option<String>,
    if_range: Option<String>,
    if_none_match: Option<String>,
    if_match: Option<String>,
    if_modified_since: Option<String>,
}

fn joined(headers: &HeaderMap, name: header::HeaderName) -> Option<String> {
    let values: Vec<&str> = headers.get_all(name).iter().filter_map(|v| v.to_str().ok()).collect();
    (!values.is_empty()).then(|| values.join(", "))
}

pub(crate) fn wanted(headers: &HeaderMap) -> Option<Wanted> {
    Some(Wanted {
        range: joined(headers, header::RANGE),
        if_range: joined(headers, header::IF_RANGE),
        if_none_match: joined(headers, header::IF_NONE_MATCH),
        if_match: joined(headers, header::IF_MATCH),
        if_modified_since: joined(headers, header::IF_MODIFIED_SINCE),
    })
}

/// `parse_range_header(value)`: (unități, intervale `(început, sfârșit exclusiv)`).
fn parse_range(value: &str) -> Option<(String, Vec<(i64, Option<i64>)>)> {
    let (units, spec) = value.trim().split_once('=')?;
    let plain = |text: &str| -> Option<i64> {
        let text = text.trim();
        let digits = text.strip_prefix('-').unwrap_or(text);
        (!digits.is_empty() && digits.len() <= 18 && digits.bytes().all(|b| b.is_ascii_digit())).then(|| text.parse().ok()).flatten()
    };
    let (mut ranges, mut last_end) = (Vec::new(), 0i64);
    for item in spec.split(',') {
        let item = item.trim();
        if !item.contains('-') {
            return None;
        }
        if item.starts_with('-') {
            if last_end < 0 {
                return None;
            }
            ranges.push((plain(item)?, None));
            last_end = -1;
        } else {
            let (begin, end) = item.split_once('-')?;
            let begin = plain(begin)?;
            if begin < last_end || last_end < 0 {
                return None;
            }
            let end = if end.trim().is_empty() {
                None
            } else {
                let end = plain(end)? + 1;
                if begin >= end {
                    return None;
                }
                Some(end)
            };
            last_end = end.unwrap_or(-1);
            ranges.push((begin, end));
        }
    }
    Some((units.trim().to_ascii_lowercase(), ranges))
}

/// `Range.range_for_length(length)` + `is_byte_range_valid`.
fn range_for_length(units: &str, ranges: &[(i64, Option<i64>)], length: i64) -> Option<(i64, i64)> {
    if units != "bytes" || ranges.len() != 1 {
        return None;
    }
    let (mut start, end) = ranges[0];
    let end = match end {
        Some(end) => end,
        None => {
            if start < 0 {
                start += length;
            }
            length
        }
    };
    (0 <= start && start < end && start < length).then_some((start, end.min(length)))
}

/// `parse_etags(value)`: (`*`, tari, slabe).
struct ETags {
    star: bool,
    strong: Vec<String>,
    weak: Vec<String>,
}

impl ETags {
    fn parse(value: Option<&str>) -> ETags {
        let mut tags = ETags { star: false, strong: Vec::new(), weak: Vec::new() };
        for item in value.unwrap_or("").split(',').map(str::trim).filter(|i| !i.is_empty()) {
            let (weak, item) = match item.strip_prefix("W/").or_else(|| item.strip_prefix("w/")) {
                Some(rest) => (true, rest),
                None => (false, item),
            };
            if item == "*" {
                return ETags { star: true, strong: Vec::new(), weak: Vec::new() };
            }
            let raw = item.strip_prefix('"').and_then(|i| i.strip_suffix('"')).unwrap_or(item).to_owned();
            if weak { tags.weak.push(raw) } else { tags.strong.push(raw) }
        }
        tags
    }
    fn any(&self) -> bool {
        self.star || !self.strong.is_empty() || !self.weak.is_empty()
    }
    fn contains(&self, etag: &str) -> bool {
        self.star || self.strong.iter().any(|t| t == etag)
    }
    fn contains_weak(&self, etag: &str) -> bool {
        self.contains(etag) || self.weak.iter().any(|t| t == etag)
    }
}

fn http_date(text: &str) -> Option<i64> {
    DateTime::parse_from_rfc2822(text.trim()).ok().map(|d| d.timestamp())
}

/// `is_resource_modified(...)` din werkzeug (ETag fără ghilimele, data fără microsecunde).
fn modified(wanted: &Wanted, etag: &str, last_modified: i64, ignore_if_range: bool) -> bool {
    let if_range = (!ignore_if_range && wanted.range.is_some()).then(|| wanted.if_range.clone()).flatten();
    let (range_date, range_etag) = match if_range.as_deref() {
        Some(value) => match http_date(value) {
            Some(date) => (Some(date), None),
            None => {
                let value = value.trim();
                let value = value.strip_prefix("W/").unwrap_or(value);
                (None, Some(value.strip_prefix('"').and_then(|v| v.strip_suffix('"')).unwrap_or(value).to_owned()))
            }
        },
        None => (None, None),
    };
    let since = range_date.or_else(|| wanted.if_modified_since.as_deref().and_then(http_date));
    let mut unmodified = since.is_some_and(|since| last_modified <= since);
    if let Some(tag) = range_etag {
        unmodified = ETags::parse(Some(&tag)).contains(etag);
    } else {
        let none_match = ETags::parse(wanted.if_none_match.as_deref());
        if none_match.any() {
            unmodified = none_match.contains_weak(etag);
        }
        let matching = ETags::parse(wanted.if_match.as_deref());
        if matching.any() {
            unmodified = !matching.strong.iter().any(|t| t == etag);
        }
    }
    !unmodified
}

/// Răspunsul lui `send_from_directory(root, relative, as_attachment=True, download_name=name)`.
async fn send(file: &Path, etag_path: &str, name: &str, wanted: &Wanted) -> Option<Response> {
    if name.contains(':') {
        return None;
    }
    send_file(file, etag_path, &content_type(name), Some(&disposition(name)), wanted).await
}

/// `send_file(path, mimetype=..., conditional=True)` din werkzeug, cu `Content-Disposition` opțional.
pub(crate) async fn send_file(
    file: &Path,
    etag_path: &str,
    mime: &str,
    attachment: Option<&str>,
    wanted: &Wanted,
) -> Option<Response> {
    let meta = tokio::fs::metadata(file).await.ok()?;
    if !meta.is_file() {
        return None;
    }
    let size = meta.len() as i64;
    let mtime = float_mtime(&meta);
    let etag_value = format!("{}-{size}-{}", python_float(mtime)?, adler32(etag_path.as_bytes()));
    let etag = format!("\"{etag_value}\"");
    let last_modified = mtime.floor() as i64;
    // `make_conditional(accept_ranges=True, complete_length=size)`.
    let mut range = None;
    if let Some(header) = wanted.range.as_deref().filter(|_| size > 0) {
        if wanted.if_range.is_none() || !self::modified(wanted, &etag_value, last_modified, false) {
            match parse_range(header).and_then(|(units, ranges)| range_for_length(&units, &ranges, size)) {
                Some(found) => range = Some(found),
                None => return Some(crate::fallback::range_not_satisfiable(size)),
            }
        }
    }
    let not_modified = range.is_none() && !self::modified(wanted, &etag_value, last_modified, true);
    let modified = DateTime::<Utc>::from_timestamp(last_modified, 0)?.format("%a, %d %b %Y %H:%M:%S GMT").to_string();
    let (start, length) = range.map_or((0, size), |(start, end)| (start, end - start));
    let mut handle = tokio::fs::File::open(file).await.ok()?;
    if start > 0 {
        handle.seek(std::io::SeekFrom::Start(start as u64)).await.ok()?;
    }
    let stream = tokio_util::io::ReaderStream::with_capacity(handle.take(length as u64), 64 * 1024);
    let mut response = Response::new(Body::from_stream(stream));
    if let Some((start, end)) = range {
        *response.status_mut() = StatusCode::PARTIAL_CONTENT;
        response.headers_mut().insert(
            header::CONTENT_RANGE,
            HeaderValue::from_str(&format!("bytes {start}-{}/{size}", end - 1)).ok()?,
        );
    }
    let headers = response.headers_mut();
    if let Some(attachment) = attachment {
        headers.insert(header::CONTENT_DISPOSITION, HeaderValue::from_str(attachment).ok()?);
    }
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_str(mime).ok()?);
    headers.insert(header::CONTENT_LENGTH, HeaderValue::from(length));
    headers.insert(header::LAST_MODIFIED, HeaderValue::from_str(&modified).ok()?);
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    headers.insert(header::ETAG, HeaderValue::from_str(&etag).ok()?);
    headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    if not_modified {
        // 304 (sau 412 cu `If-Match`): fără corp și fără antetele de entitate, ca werkzeug.
        let status = if ETags::parse(wanted.if_match.as_deref()).any() {
            StatusCode::PRECONDITION_FAILED
        } else {
            StatusCode::NOT_MODIFIED
        };
        let (mut parts, _) = response.into_parts();
        parts.status = status;
        for name in [header::CONTENT_TYPE, header::CONTENT_LENGTH, header::LAST_MODIFIED, header::CONTENT_RANGE] {
            parts.headers.remove(name);
        }
        return Some(Response::from_parts(parts, Body::empty()));
    }
    Some(response)
}

// ----------------------------------------------------------------- rute

enum Route {
    List { owner: Option<i64>, path: String },
    Download { owner: Option<i64>, path: String },
    Vaults,
    /// `owner_user_id`: absent, număr sau text invalid (`Err`).
    Shares(Option<Result<i64, ()>>),
    Share(String),
}

pub(crate) fn id(text: &str) -> Option<i64> {
    (!text.is_empty() && text.len() <= 15 && text.bytes().all(|b| b.is_ascii_digit()) && !(text.len() > 1 && text.starts_with('0')))
        .then(|| text.parse().ok())
        .flatten()
}

fn parse(path: &str, query: Option<&str>) -> Option<Route> {
    let listing_path = || query_param(query, "path").map(Option::unwrap_or_default);
    if path == "/api/files" {
        return Some(Route::List { owner: None, path: listing_path()? });
    }
    if let Some(rest) = path.strip_prefix("/api/files/") {
        return Some(Route::Download { owner: None, path: percent_decode(rest, false)? });
    }
    if path == "/api/admin/vaults" {
        return Some(Route::Vaults);
    }
    if let Some(rest) = path.strip_prefix("/api/admin/vaults/") {
        let (owner, tail) = rest.split_once('/')?;
        let owner = Some(id(owner)?);
        if tail == "files" {
            return Some(Route::List { owner, path: listing_path()? });
        }
        let file = tail.strip_prefix("files/")?;
        return Some(Route::Download { owner, path: percent_decode(file, false)? });
    }
    if path == "/api/shares" {
        return match query_param(query, "owner_user_id")? {
            None => Some(Route::Shares(None)),
            Some(value) => Some(Route::Shares(Some(crate::multipart::python_int(Some(&value)).map_err(|_| ())))),
        };
    }
    let token = path.strip_prefix("/s/")?;
    let token = percent_decode(token, false)?;
    (!token.contains('/')).then_some(Route::Share(token))
}

pub(crate) fn open(path: &Path, write: bool) -> rusqlite::Result<Connection> {
    let flags = if write { OpenFlags::SQLITE_OPEN_READ_WRITE } else { OpenFlags::SQLITE_OPEN_READ_ONLY };
    let db = Connection::open_with_flags(path, flags)?;
    db.busy_timeout(Duration::from_secs(5))?;
    Ok(db)
}

pub(crate) async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Option<T> + Send + 'static) -> Option<T> {
    tokio::task::spawn_blocking(work).await.ok().flatten()
}

#[derive(Clone)]
pub(crate) struct User {
    pub(crate) id: i64,
    pub(crate) username: String,
    pub(crate) role: String,
    pub(crate) active: bool,
}

pub(crate) fn find_user(db: &Connection, id: i64) -> Option<Option<User>> {
    db.query_row("SELECT id, username, role, is_active FROM users WHERE id = ?1", [id], |r| {
        Ok(User {
            id: r.get(0)?,
            username: r.get(1)?,
            role: r.get(2)?,
            active: r.get::<_, Option<i64>>(3)?.is_some_and(|v| v != 0),
        })
    })
    .optional()
    .ok()
}

fn share_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    Ok(json!({
        "id": r.get::<_, i64>(0)?, "owner_user_id": r.get::<_, i64>(1)?, "file_name": r.get::<_, String>(3)?,
        "expires_at": r.get::<_, String>(4)?, "max_downloads": r.get::<_, Option<i64>>(5)?,
        "download_count": r.get::<_, i64>(6)?, "created_at": r.get::<_, String>(7)?,
        "revoked_at": r.get::<_, Option<String>>(8)?, "last_downloaded_at": r.get::<_, Option<String>>(9)?,
        "owner_username": r.get::<_, String>(10)?, "creator_username": r.get::<_, String>(11)?,
    }))
}

/// `serialize_share`.
fn serialize_share(row: &Value, now: DateTime<Utc>) -> Option<Value> {
    let expires = DateTime::parse_from_rfc3339(row["expires_at"].as_str()?).ok()?;
    let exhausted = row["max_downloads"]
        .as_i64()
        .is_some_and(|max| row["download_count"].as_i64().unwrap_or(0) >= max);
    Some(json!({
        "id": row["id"], "owner": {"id": row["owner_user_id"], "username": row["owner_username"]},
        "created_by": row["creator_username"], "file_name": row["file_name"], "expires_at": row["expires_at"],
        "max_downloads": row["max_downloads"], "download_count": row["download_count"],
        "created_at": row["created_at"], "last_downloaded_at": row["last_downloaded_at"],
        "revoked": !row["revoked_at"].is_null(), "expired": expires <= now, "exhausted": exhausted,
    }))
}

pub(crate) fn sha256_hex(text: &str) -> String {
    Sha256::digest(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

const SHARE_FILTER: &str = "file_shares.token_hash = ?1 AND file_shares.revoked_at IS NULL
    AND file_shares.expires_at > ?2 AND users.is_active = 1
    AND (file_shares.max_downloads IS NULL OR file_shares.download_count < file_shares.max_downloads)";

/// Linkul public: verificat fără scriere, apoi rezervat atomic ca `claim_file_share_download`.
async fn share(files: &Arc<Files>, token: String, headers: &HeaderMap) -> Option<Response> {
    let unavailable = || Some((StatusCode::NOT_FOUND, Json(json!({"error": "Link unavailable"}))).into_response());
    if !(40..=128).contains(&token.chars().count()) {
        return unavailable();
    }
    let wanted = wanted(headers)?;
    let ip = crate::auth::client_ip(headers)?;
    let hash = sha256_hex(&token);
    // `claim_file_share_download`: descărcarea se numără înainte de verificarea fișierului.
    let db = files.db.clone();
    let claimed = blocking(move || {
        let mut db = open(&db, true).ok()?;
        let now = Utc::now().to_rfc3339_opts(SecondsFormat::Micros, false);
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate).ok()?;
        let found = tx
            .query_row(
                &format!(
                    "SELECT file_shares.id, file_shares.owner_user_id, file_shares.relative_path, file_shares.file_name
                     FROM file_shares JOIN users ON users.id = file_shares.owner_user_id WHERE {SHARE_FILTER}"
                ),
                rusqlite::params![hash, now],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?)),
            )
            .optional()
            .ok()?;
        let Some(row) = found else {
            return Some(None);
        };
        let changed = tx
            .execute(
                "UPDATE file_shares SET download_count = download_count + 1, last_downloaded_at = ?1
                 WHERE id = ?2 AND revoked_at IS NULL AND expires_at > ?1
                 AND (max_downloads IS NULL OR download_count < max_downloads)",
                rusqlite::params![now, row.0],
            )
            .ok()?;
        if changed != 1 {
            return Some(None);
        }
        tx.commit().ok()?;
        Some(Some(row))
    })
    .await?;
    let Some((share_id, owner, relative, name)) = claimed else {
        return unavailable();
    };
    let Some((root, target)) = shared_file(&files.uploads, owner, &relative) else {
        return unavailable();
    };
    let etag_path = format!("{}/{}", root.to_str()?, relative_posix(&root, &target)?);
    eprintln!("{} file_share_downloaded share_id={share_id} remote_addr={ip}", Utc::now());
    let mut response = match send(&target, &etag_path, &name, &wanted).await {
        // 416 vine din excepția werkzeug: Python nu mai adaugă antetele de mai jos.
        Some(response) if response.status() == StatusCode::RANGE_NOT_SATISFIABLE => return Some(response),
        Some(response) => response,
        // Descărcarea e deja numărată; Python ar răspunde la fel la un fișier dispărut.
        None => return Some((StatusCode::NOT_FOUND, Json(json!({"error": "Link unavailable"}))).into_response()),
    };
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("private, no-store"));
    headers.insert("x-robots-tag", HeaderValue::from_static("noindex, nofollow, noarchive"));
    Some(response)
}

/// `None` înseamnă: răspunde Python.
async fn answer(files: &Arc<Files>, route: Route, headers: &HeaderMap, user: User) -> Option<Response> {
    let admin = user.role == "admin";
    match route {
        Route::List { owner, path } | Route::Download { owner, path } if owner.is_some() && !admin => {
            let _ = path;
            None
        }
        Route::List { owner, path } => {
            let (db, uploads) = (files.db.clone(), files.uploads.clone());
            blocking(move || {
                let target = match owner {
                    Some(id) => match find_user(&open(&db, false).ok()?, id)? {
                        Some(found) => found,
                        None => return Some(error(StatusCode::NOT_FOUND, "User not found")),
                    },
                    None => user.clone(),
                };
                let root = canonical_root(&uploads, target.id)?;
                let directory = match resolve(&root, &path) {
                    Ok(directory) => directory,
                    Err(()) => return Some(error(StatusCode::BAD_REQUEST, "Invalid path")),
                };
                if !directory.is_dir() {
                    return Some(error(StatusCode::NOT_FOUND, "Folder not found"));
                }
                let mut value = listing(&root, &directory)?;
                if owner.is_some() {
                    value["owner"] = json!({"id": target.id, "username": target.username, "role": target.role,
                                             "is_active": target.active});
                }
                Some(Json(value).into_response())
            })
            .await
        }
        Route::Download { owner, path } => {
            let wanted = wanted(headers)?;
            let target_id = match owner {
                Some(id) => {
                    let db = files.db.clone();
                    match blocking(move || find_user(&open(&db, false).ok()?, id)).await? {
                        Some(found) => found.id,
                        None => return Some(error(StatusCode::NOT_FOUND, "User not found")),
                    }
                }
                None => user.id,
            };
            let root = canonical_root(&files.uploads, target_id)?;
            let file = match resolve(&root, &path) {
                Ok(file) => file,
                Err(()) => return Some(error(StatusCode::BAD_REQUEST, "Invalid path")),
            };
            if !file.is_file() {
                return Some(error(StatusCode::NOT_FOUND, "File not found"));
            }
            let relative = relative_posix(&root, &file)?;
            let name = file.file_name()?.to_str()?.to_owned();
            send(&file, &format!("{}/{relative}", root.to_str()?), &name, &wanted).await
        }
        Route::Vaults => {
            if !admin {
                return None;
            }
            let (db, uploads) = (files.db.clone(), files.uploads.clone());
            blocking(move || {
                let db = open(&db, false).ok()?;
                let mut statement = db
                    .prepare("SELECT id, username, role, is_active FROM users ORDER BY username COLLATE NOCASE")
                    .ok()?;
                let users = statement
                    .query_map([], |r| {
                        Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, Option<i64>>(3)?))
                    })
                    .ok()?
                    .collect::<Result<Vec<_>, _>>()
                    .ok()?;
                let mut vaults = Vec::new();
                for (id, username, role, active) in users {
                    let root = canonical_root(&uploads, id)?;
                    let count = listing(&root, &root)?["count"].clone();
                    vaults.push(json!({
                        "user": {"id": id, "username": username, "role": role, "is_active": active.is_some_and(|v| v != 0)},
                        "entry_count": count,
                    }));
                }
                Some(Json(json!({"count": vaults.len(), "vaults": vaults})).into_response())
            })
            .await
        }
        Route::Shares(requested) => {
            let owner = match requested {
                None if admin => None,
                None => Some(user.id),
                Some(Err(())) => return Some(error(StatusCode::BAD_REQUEST, "Invalid user")),
                Some(Ok(id)) if id == user.id || admin => Some(id),
                Some(Ok(_)) => return Some(error(StatusCode::FORBIDDEN, "Administrator access required")),
            };
            let db = files.db.clone();
            blocking(move || {
                let db = open(&db, false).ok()?;
                let filter = if owner.is_some() { "WHERE file_shares.owner_user_id = ?1" } else { "" };
                let sql = format!(
                    "SELECT file_shares.id, file_shares.owner_user_id, file_shares.created_by_user_id,
                            file_shares.file_name, file_shares.expires_at, file_shares.max_downloads,
                            file_shares.download_count, file_shares.created_at, file_shares.revoked_at,
                            file_shares.last_downloaded_at, owners.username, creators.username
                     FROM file_shares
                     JOIN users AS owners ON owners.id = file_shares.owner_user_id
                     JOIN users AS creators ON creators.id = file_shares.created_by_user_id
                     {filter} ORDER BY file_shares.created_at DESC, file_shares.id DESC"
                );
                let mut statement = db.prepare(&sql).ok()?;
                let rows = match owner {
                    Some(id) => statement.query_map([id], share_row),
                    None => statement.query_map([], share_row),
                }
                .ok()?
                .collect::<Result<Vec<_>, _>>()
                .ok()?;
                let now = Utc::now();
                let shares = rows.iter().map(|row| serialize_share(row, now)).collect::<Option<Vec<_>>>()?;
                Some(Json(json!({"count": shares.len(), "shares": shares})).into_response())
            })
            .await
        }
        Route::Share(_) => None,
    }
}

/// `Err(req)`: cererea merge la Python, neschimbată.
pub async fn handle(files: Arc<Files>, req: Request) -> Result<Response, Request> {
    if req.method() != Method::GET {
        return handle_write(files, req).await;
    }
    let Some(route) = parse(req.uri().path(), req.uri().query()) else {
        return Err(req);
    };
    let now = Utc::now();
    let session = files.web.session(req.headers(), now);
    let response = match route {
        Route::Share(token) => share(&files, token, req.headers()).await,
        route => {
            let Some(session) = &session else {
                return Err(req);
            };
            let (db, user_id) = (files.db.clone(), session.user_id);
            match blocking(move || find_user(&open(&db, false).ok()?, user_id)?).await {
                Some(user) if user.active => answer(&files, route, req.headers(), user).await,
                _ => None,
            }
        }
    };
    let Some(mut response) = response else {
        return Err(req);
    };
    if let Some(session) = session.filter(|s| s.permanent) {
        if let Some(cookie) = files.web.cookie(&session.payload, now) {
            response.headers_mut().insert(header::SET_COOKIE, cookie);
            response.headers_mut().insert(header::VARY, HeaderValue::from_static("Cookie"));
        }
    }
    Ok(response)
}

// ---------------------------------------------------- scrieri (etapa 4b)
//
// Dosare noi, redenumiri, ștergeri, crearea și revocarea linkurilor. Regula de siguranță:
// orice `None` (răspunde Python) apare înainte de prima modificare pe disc sau în bază.

enum Write {
    CreateFolder(Option<i64>),
    DeleteFile(Option<i64>, String),
    DeleteFolder(Option<i64>, String),
    Rename(Option<i64>, String),
    CreateShare,
    RevokeShare(i64),
}

fn parse_write(method: &Method, path: &str) -> Option<Write> {
    let entry = |rest: &str| percent_decode(rest, false);
    if *method == Method::POST {
        if path == "/api/folders" {
            return Some(Write::CreateFolder(None));
        }
        if path == "/api/shares" {
            return Some(Write::CreateShare);
        }
        let (owner, tail) = path.strip_prefix("/api/admin/vaults/")?.split_once('/')?;
        return (tail == "folders").then_some(Write::CreateFolder(Some(id(owner)?)));
    }
    if *method == Method::DELETE {
        if let Some(rest) = path.strip_prefix("/api/files/") {
            return Some(Write::DeleteFile(None, entry(rest)?));
        }
        if let Some(rest) = path.strip_prefix("/api/folders/") {
            return Some(Write::DeleteFolder(None, entry(rest)?));
        }
        if let Some(rest) = path.strip_prefix("/api/shares/") {
            return Some(Write::RevokeShare(id(rest)?));
        }
        let (owner, tail) = path.strip_prefix("/api/admin/vaults/")?.split_once('/')?;
        let owner = Some(id(owner)?);
        if let Some(rest) = tail.strip_prefix("files/") {
            return Some(Write::DeleteFile(owner, entry(rest)?));
        }
        return Some(Write::DeleteFolder(owner, entry(tail.strip_prefix("folders/")?)?));
    }
    if *method == Method::PATCH {
        if let Some(rest) = path.strip_prefix("/api/entries/") {
            return Some(Write::Rename(None, entry(rest)?));
        }
        let (owner, tail) = path.strip_prefix("/api/admin/vaults/")?.split_once('/')?;
        return Some(Write::Rename(Some(id(owner)?), entry(tail.strip_prefix("entries/")?)?));
    }
    None
}

pub(crate) fn error(status: StatusCode, message: &str) -> Response {
    crate::auth::json_error(status, message)
}

/// `validate_entry_name`; `None`: caractere pe care `str.strip()` le tratează altfel (\x1c–\x1f).
fn validate_name(value: Option<&Value>) -> Option<Result<String, &'static str>> {
    let name = match value {
        None => "",
        Some(Value::String(text)) => text.as_str(),
        Some(_) => return Some(Err("Name must be text")),
    };
    if name.chars().any(|c| ('\u{1c}'..='\u{1f}').contains(&c)) {
        return None;
    }
    let name = name.trim();
    Some(if name.is_empty() {
        Err("Name cannot be empty")
    } else if matches!(name, "." | "..") {
        Err("Invalid name")
    } else if name.contains(['/', '\\', '\0']) {
        Err("Name contains invalid characters")
    } else if name.len() > 200 {
        Err("Name is too long")
    } else {
        Ok(name.to_owned())
    })
}

/// `datetime.isoformat()` pentru UTC (fără fracțiuni când microsecundele sunt 0).
pub(crate) fn isoformat(time: DateTime<Utc>) -> String {
    let base = time.format("%Y-%m-%dT%H:%M:%S");
    match time.timestamp_subsec_micros() {
        0 => format!("{base}+00:00"),
        micros => format!("{base}.{micros:06}+00:00"),
    }
}

/// `int(valoare)` din Python pentru formele simple: număr întreg JSON sau text din cifre.
/// `Some(None)`: `None`/`null` (TypeError, deci 400); `None`: altă formă, răspunde Python.
/// `int(value)` din Python pentru o valoare JSON; `Err` pentru `TypeError`/`ValueError`.
pub(crate) fn py_int_value(value: Option<&Value>) -> Result<i64, ()> {
    match value {
        Some(Value::Bool(flag)) => Ok(*flag as i64),
        Some(Value::Number(n)) => match n.as_i64() {
            Some(number) => Ok(number),
            None => n.as_f64().filter(|f| f.is_finite()).map(|f| f.trunc() as i64).ok_or(()),
        },
        Some(Value::String(text)) => crate::multipart::python_int(Some(text)).map_err(|_| ()),
        _ => Err(()),
    }
}

/// `resolve_shared_file(owner, relative)`: (rădăcina proprietarului, fișierul), sau `None` (404).
fn shared_file(uploads: &Path, owner: i64, relative: &str) -> Option<(PathBuf, PathBuf)> {
    let base = realpath(uploads.to_str()?);
    let root = PathBuf::from(realpath(&format!("{base}/{owner}")));
    let target = PathBuf::from(realpath(&format!("{}/{relative}", root.to_str()?)));
    (target != root && target.starts_with(&root) && target.is_file()).then_some((root, target))
}

#[allow(dead_code)]
fn plain_int(value: Option<&Value>) -> Option<Option<i64>> {
    match value {
        None | Some(Value::Null) => Some(None),
        Some(Value::Number(number)) => Some(Some(number.as_i64()?)),
        Some(Value::String(text)) if (1..=15).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit()) => {
            Some(Some(text.parse().ok()?))
        }
        _ => None,
    }
}

/// Seiful asupra căruia se lucrează: al utilizatorului sau, pentru administrator, al altcuiva.
/// `Err(răspuns)`: utilizator inexistent (404, ca `find_user_by_id` în Python).
async fn vault(files: &Arc<Files>, owner: Option<i64>, user: &User) -> Option<Result<PathBuf, Response>> {
    let target = match owner {
        None => user.id,
        Some(_) if user.role != "admin" => return None,
        Some(id) => {
            let db = files.db.clone();
            match blocking(move || find_user(&open(&db, false).ok()?, id)).await? {
                Some(found) => found.id,
                None => return Some(Err(error(StatusCode::NOT_FOUND, "User not found"))),
            }
        }
    };
    Some(Ok(canonical_root(&files.uploads, target)?))
}

fn vault_write(root: &Path, action: Write, headers: &HeaderMap, body: &[u8]) -> Option<Response> {
    match action {
        Write::CreateFolder(_) => {
            let payload = crate::auth::json_object(headers, body)?;
            let parent = match payload.get("path") {
                None => String::new(),
                Some(Value::String(text)) => text.clone(),
                Some(_) => return Some(error(StatusCode::BAD_REQUEST, "Invalid parent path")),
            };
            let name = match validate_name(payload.get("name"))? {
                Ok(name) => name,
                Err(message) => return Some(error(StatusCode::BAD_REQUEST, message)),
            };
            let directory = match resolve(root, &parent) {
                Ok(directory) => directory,
                Err(()) => return Some(error(StatusCode::BAD_REQUEST, "Path escapes the user vault")),
            };
            if !directory.is_dir() {
                return Some(error(StatusCode::NOT_FOUND, "Parent folder not found"));
            }
            let created = directory.join(&name);
            let path = relative_posix(root, &created)?;
            match std::fs::create_dir(&created) {
                Ok(()) => Some(
                    (StatusCode::CREATED, Json(json!({"name": name, "path": path, "type": "folder"}))).into_response(),
                ),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    Some(error(StatusCode::CONFLICT, "A file or folder already has this name"))
                }
                Err(_) => Some(crate::fallback::server_error()),
            }
        }
        Write::DeleteFile(_, path) => {
            let target = match resolve(root, &path) {
                Ok(target) => target,
                Err(()) => return Some(error(StatusCode::BAD_REQUEST, "Invalid path")),
            };
            if !target.is_file() {
                return Some(error(StatusCode::NOT_FOUND, "File not found"));
            }
            let (relative, name) = (relative_posix(root, &target)?, target.file_name()?.to_str()?.to_owned());
            match std::fs::remove_file(&target) {
                Ok(()) => Some(Json(json!({"deleted": name, "path": relative})).into_response()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(error(StatusCode::NOT_FOUND, "File not found")),
                Err(_) => Some(crate::fallback::server_error()),
            }
        }
        Write::DeleteFolder(_, path) => {
            let target = match resolve(root, &path) {
                Ok(target) => target,
                Err(()) => return Some(error(StatusCode::BAD_REQUEST, "Invalid path")),
            };
            if target == root {
                return Some(error(StatusCode::BAD_REQUEST, "The vault root cannot be deleted"));
            }
            if !target.is_dir() {
                return Some(error(StatusCode::NOT_FOUND, "Folder not found"));
            }
            let (relative, name) = (relative_posix(root, &target)?, target.file_name()?.to_str()?.to_owned());
            match std::fs::remove_dir_all(&target) {
                Ok(()) => Some(Json(json!({"deleted": name, "path": relative, "type": "folder"})).into_response()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    Some(error(StatusCode::NOT_FOUND, "Folder not found"))
                }
                // Ștergerea poate fi parțială: răspunsul e cel din Python, fără nouă încercare.
                Err(_) => Some(error(StatusCode::INTERNAL_SERVER_ERROR, "Folder could not be deleted")),
            }
        }
        Write::Rename(_, path) => {
            let payload = crate::auth::json_object(headers, body)?;
            let name = match validate_name(payload.get("name"))? {
                Ok(name) => name,
                Err(message) => return Some(error(StatusCode::BAD_REQUEST, message)),
            };
            let target = match resolve(root, &path) {
                Ok(target) => target,
                Err(()) => return Some(error(StatusCode::BAD_REQUEST, "Path escapes the user vault")),
            };
            if target == root {
                return Some(error(StatusCode::BAD_REQUEST, "The vault root cannot be renamed"));
            }
            let Ok(meta) = std::fs::metadata(&target) else {
                return Some(error(StatusCode::NOT_FOUND, "File or folder not found"));
            };
            let kind = if meta.is_dir() {
                "folder"
            } else if meta.is_file() {
                "file"
            } else {
                return Some(error(StatusCode::BAD_REQUEST, "Unsupported entry type"));
            };
            let old = relative_posix(root, &target)?;
            let destination = target.parent()?.join(&name);
            if destination == target {
                let current = target.file_name()?.to_str()?;
                return Some(Json(json!({"old_path": old, "name": current, "path": old, "type": kind})).into_response());
            }
            if std::fs::metadata(&destination).is_ok() {
                return Some(error(StatusCode::CONFLICT, "A file or folder already has this name"));
            }
            let new = relative_posix(root, &destination)?;
            match std::fs::rename(&target, &destination) {
                Ok(()) => Some(Json(json!({"old_path": old, "name": name, "path": new, "type": kind})).into_response()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    Some(error(StatusCode::NOT_FOUND, "File or folder not found"))
                }
                Err(_) => Some(error(StatusCode::INTERNAL_SERVER_ERROR, "Entry could not be renamed")),
            }
        }
        Write::CreateShare | Write::RevokeShare(_) => None,
    }
}

const EXPIRY_HOURS: [i64; 6] = [1, 6, 24, 72, 168, 720];

/// `create_share_route`.
async fn create_share(files: &Arc<Files>, headers: &HeaderMap, body: &[u8], user: &User) -> Option<Response> {
    let invalid = || Some(error(StatusCode::BAD_REQUEST, "Invalid share settings"));
    let payload = crate::auth::json_object(headers, body)?;
    // `normalize_relative_path(value)`: text de 1–1024 caractere, relativ, fără `..`.
    let path = match payload.get("path") {
        Some(Value::String(text)) if !text.is_empty() && text.chars().count() <= 1024 && !text.contains(['\\', '\0']) => {
            let pieces: Vec<&str> = text.split('/').filter(|p| !p.is_empty() && *p != ".").collect();
            if text.starts_with('/') || pieces.contains(&"..") {
                return invalid();
            }
            if pieces.is_empty() { ".".to_owned() } else { pieces.join("/") }
        }
        _ => return invalid(),
    };
    let Ok(hours) = py_int_value(payload.get("expiry_hours")) else {
        return invalid();
    };
    if !EXPIRY_HOURS.contains(&hours) {
        return invalid();
    }
    let max_downloads = match payload.get("max_downloads") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) if text.is_empty() => None,
        value => match py_int_value(value) {
            Ok(count) if (1..=10_000).contains(&count) => Some(count),
            _ => return invalid(),
        },
    };
    let owner_id = match payload.get("owner_user_id") {
        None | Some(Value::Null) => user.id,
        value => {
            let Ok(requested) = py_int_value(value) else {
                return invalid();
            };
            if requested != user.id && user.role != "admin" {
                return Some(error(StatusCode::FORBIDDEN, "Administrator access required"));
            }
            requested
        }
    };
    let db = files.db.clone();
    if blocking(move || find_user(&open(&db, false).ok()?, owner_id)).await?.is_none() {
        return Some(error(StatusCode::NOT_FOUND, "User not found"));
    }
    // `resolve_shared_file(owner, path)`.
    let Some((root, target)) = shared_file(&files.uploads, owner_id, &path) else {
        return Some(error(StatusCode::NOT_FOUND, "File not found"));
    };
    let safe_path = relative_posix(&root, &target)?;
    let file_name = target.file_name()?.to_str()?.to_owned();
    let mut random = [0u8; 32];
    std::io::Read::read_exact(&mut std::fs::File::open("/dev/urandom").ok()?, &mut random).ok()?;
    let token = crate::web::b64_encode(&random);
    let now = Utc::now();
    let expires_at = isoformat(now + chrono::Duration::hours(hours));
    let (db, hash, creator, name) = (files.db.clone(), sha256_hex(&token), user.id, file_name.clone());
    let expires = expires_at.clone();
    let share_id = blocking(move || {
        let db = open(&db, true).ok()?;
        db.execute(
            "INSERT INTO file_shares (owner_user_id, created_by_user_id, token_hash, relative_path, file_name,
                                      expires_at, max_downloads, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            rusqlite::params![owner_id, creator, hash, safe_path, name, expires, max_downloads, isoformat(Utc::now())],
        )
        .ok()?;
        Some(db.last_insert_rowid())
    })
    .await;
    let Some(share_id) = share_id else {
        return Some(error(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error"));
    };
    eprintln!("{} file_share_created share_id={share_id} owner_user_id={owner_id} actor_user_id={}", Utc::now(), user.id);
    Some(
        (
            StatusCode::CREATED,
            Json(json!({"id": share_id, "file_name": file_name, "expires_at": expires_at,
                        "max_downloads": max_downloads, "url": format!("/s/{token}")})),
        )
            .into_response(),
    )
}

/// `revoke_share_route`.
async fn revoke_share(files: &Arc<Files>, share_id: i64, user: &User) -> Option<Response> {
    let (db, actor, admin) = (files.db.clone(), user.id, user.role == "admin");
    let outcome = blocking(move || {
        let db = open(&db, true).ok()?;
        let owner = db
            .query_row("SELECT owner_user_id FROM file_shares WHERE id = ?1", [share_id], |r| r.get::<_, i64>(0))
            .optional()
            .ok()?;
        Some(match owner {
            None => Err(error(StatusCode::NOT_FOUND, "Share not found")),
            Some(owner) if owner != actor && !admin => Err(error(StatusCode::FORBIDDEN, "Access denied")),
            Some(_) => {
                db.execute(
                    "UPDATE file_shares SET revoked_at = COALESCE(revoked_at, ?1) WHERE id = ?2",
                    rusqlite::params![isoformat(Utc::now()), share_id],
                )
                .ok()?;
                Ok(())
            }
        })
    })
    .await?;
    Some(match outcome {
        Err(response) => response,
        Ok(()) => {
            eprintln!("{} file_share_revoked share_id={share_id} actor_user_id={actor}", Utc::now());
            Json(json!({"revoked": true, "id": share_id})).into_response()
        }
    })
}

/// `Err(req)`: cererea merge la Python, cu corpul intact.
async fn handle_write(files: Arc<Files>, req: Request) -> Result<Response, Request> {
    if req.method() == Method::POST {
        if let Some(owner) = upload_route(req.uri().path()) {
            return upload(files, req, owner).await;
        }
    }
    let Some(action) = parse_write(req.method(), req.uri().path()) else {
        return Err(req);
    };
    let now = Utc::now();
    let Some(session) = files.web.session(req.headers(), now) else {
        return Err(req);
    };
    let (parts, body) = crate::auth::buffer(req).await?;
    let (db, user_id) = (files.db.clone(), session.user_id);
    let user = match blocking(move || find_user(&open(&db, false).ok()?, user_id)?).await {
        Some(user) if user.active => user,
        _ => return Err(Request::from_parts(parts, Body::from(body))),
    };
    let response = match action {
        Write::CreateShare => create_share(&files, &parts.headers, &body, &user).await,
        Write::RevokeShare(id) => revoke_share(&files, id, &user).await,
        Write::CreateFolder(owner) | Write::DeleteFile(owner, _) | Write::DeleteFolder(owner, _) | Write::Rename(owner, _) => {
            match vault(&files, owner, &user).await {
                None => None,
                Some(Err(response)) => Some(response),
                Some(Ok(root)) => {
                    let (headers, payload) = (parts.headers.clone(), body.clone());
                    tokio::task::spawn_blocking(move || vault_write(&root, action, &headers, &payload)).await.ok().flatten()
                }
            }
        }
    };
    let Some(mut response) = response else {
        return Err(Request::from_parts(parts, Body::from(body)));
    };
    refresh(&files, &session, now, &mut response);
    Ok(response)
}

// --------------------------------------------------- încărcări (etapa 4c)
//
// `POST /api/files` și `POST /api/admin/vaults/<id>/files` (multipart, până la 100 MB).
// Corpul se scrie întâi într-un fișier temporar din `runtime/`. Dacă forma nu e cea simplă
// pe care o trimit browserele (un câmp `path`, un fișier `file`, delimitări CRLF, nume fără
// `"`, `\` sau `%`), cererea se retrimite la Python din fișierul temporar, intactă.

pub(crate) const UPLOAD_LIMIT: u64 = 100 * 1024 * 1024;

/// Fișierul temporar e șters la ieșire, oricum s-ar termina cererea.
pub(crate) struct Spooled(pub(crate) PathBuf);

impl Drop for Spooled {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn upload_route(path: &str) -> Option<Option<i64>> {
    if path == "/api/files" {
        return Some(None);
    }
    let (owner, tail) = path.strip_prefix("/api/admin/vaults/")?.split_once('/')?;
    (tail == "files").then_some(Some(id(owner)?))
}

pub(crate) fn multipart_boundary(headers: &HeaderMap) -> Option<Vec<u8>> {
    let value = headers.get(header::CONTENT_TYPE)?.to_str().ok()?;
    let (mime, rest) = value.split_once(';')?;
    if !mime.trim().eq_ignore_ascii_case("multipart/form-data") {
        return None;
    }
    let boundary = rest.trim().strip_prefix("boundary=")?;
    let boundary = boundary.strip_prefix('"').and_then(|b| b.strip_suffix('"')).unwrap_or(boundary);
    let valid = !boundary.is_empty()
        && boundary.len() <= 70
        && boundary.bytes().all(|c| c.is_ascii_alphanumeric() || b"'()+_,-./:=?".contains(&c));
    valid.then(|| boundary.as_bytes().to_vec())
}

#[derive(Debug, PartialEq)]
pub(crate) struct Upload {
    pub(crate) folder: String,
    /// `request.files["file"]`: (nume, început, sfârșit), dacă există.
    pub(crate) file: Option<(String, u64, u64)>,
}

/// `form-data; name="…"[; filename="…"]`, fără ghilimele, `\` sau `%` în valori.
#[allow(dead_code)]
fn disposition_params(value: &str) -> Option<(String, Option<String>)> {
    let rest = value.strip_prefix("form-data")?.trim_start();
    let (mut name, mut filename) = (None, None);
    let mut rest = rest;
    while !rest.is_empty() {
        rest = rest.strip_prefix(';')?.trim_start();
        let (key, tail) = rest.split_once("=\"")?;
        let (text, tail) = tail.split_once('"')?;
        if text.contains(['\\', '%']) || text.chars().any(char::is_control) {
            return None;
        }
        let slot = match key {
            "name" => &mut name,
            "filename" => &mut filename,
            _ => return None,
        };
        if slot.replace(text.to_owned()).is_some() {
            return None;
        }
        rest = tail.trim_start();
    }
    Some((name?, filename))
}

pub(crate) fn read_at(file: &mut std::fs::File, at: u64, length: usize) -> Option<Vec<u8>> {
    use std::io::{Read, Seek, SeekFrom};
    file.seek(SeekFrom::Start(at)).ok()?;
    let mut buffer = vec![0; length];
    file.read_exact(&mut buffer).ok()?;
    Some(buffer)
}

/// Structura corpului multipart, fără să-l încarce în memorie.
pub(crate) fn parse_multipart(path: &Path, boundary: &[u8], _length: u64) -> Option<Upload> {
    let form = crate::multipart::parse(path, boundary);
    Some(Upload {
        folder: form.field("path").unwrap_or("").to_owned(),
        file: form.file("file").map(|part| (part.filename.clone().unwrap_or_default(), part.start, part.end)),
    })
}

/// Formularul multipart, ca `request.form` și `request.files` (etapa 8g: parserul werkzeug):
/// câmpurile text (prima valoare) și fișierul `file_field`, dacă există.
pub(crate) fn parse_form(
    path: &Path,
    boundary: &[u8],
    _length: u64,
    _text_fields: &[&str],
    file_field: &str,
) -> Option<(std::collections::HashMap<String, String>, Option<(String, u64, u64)>)> {
    let form = crate::multipart::parse(path, boundary);
    let mut fields = std::collections::HashMap::new();
    for part in &form.parts {
        if let (None, Some(name)) = (&part.filename, &part.name) {
            if let Some(value) = form.field(name) {
                fields.entry(name.clone()).or_insert_with(|| value.to_owned());
            }
        }
    }
    let file = form.file(file_field).map(|part| (part.filename.clone().unwrap_or_default(), part.start, part.end));
    Some((fields, file))
}

/// `upload_vault_file` după ce corpul a fost citit; `None`: răspunde Python (nimic scris).
fn store(root: &Path, spool: &Path, upload: &Upload) -> Option<Response> {
    use std::io::{Read, Seek, SeekFrom, Write as _};
    let directory = match resolve(root, &upload.folder) {
        Ok(directory) => directory,
        Err(()) => return Some(error(StatusCode::BAD_REQUEST, "Invalid path")),
    };
    if !directory.is_dir() {
        return Some(error(StatusCode::NOT_FOUND, "Folder not found"));
    }
    let Some((filename, start, end)) = upload.file.clone() else {
        return Some(error(StatusCode::BAD_REQUEST, "Missing form field: file"));
    };
    let name = match validate_name(Some(&Value::String(filename)))? {
        Ok(name) => name,
        Err(message) => return Some(error(StatusCode::BAD_REQUEST, message)),
    };
    let destination = directory.join(&name);
    // `destination.exists()` urmează legăturile; prin una ruptă, `save()` scrie (ca Python).
    if destination.exists() {
        return Some(error(StatusCode::CONFLICT, "File already exists"));
    }
    let relative = relative_posix(root, &destination)?;
    let mut source = std::fs::File::open(spool).ok()?;
    source.seek(SeekFrom::Start(start)).ok()?;
    let mut output = match std::fs::OpenOptions::new().write(true).create(true).truncate(true).open(&destination) {
        Ok(output) => output,
        Err(_) => return Some(crate::fallback::server_error()),
    };
    let mut digest = Sha256::new();
    let mut remaining = end - start;
    let mut buffer = vec![0u8; 1 << 20];
    while remaining > 0 {
        let chunk = remaining.min(buffer.len() as u64) as usize;
        let copied = source.read_exact(&mut buffer[..chunk]).and_then(|_| output.write_all(&buffer[..chunk]));
        if copied.is_err() {
            drop(output);
            let _ = std::fs::remove_file(&destination);
            return Some(error(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error"));
        }
        digest.update(&buffer[..chunk]);
        remaining -= chunk as u64;
    }
    drop(output);
    let size = std::fs::metadata(&destination).ok().map_or(end - start, |m| m.len());
    let sha: String = digest.finalize().iter().map(|b| format!("{b:02x}")).collect();
    Some(
        (
            StatusCode::CREATED,
            Json(json!({"name": name, "path": relative, "type": "file", "size_bytes": size, "sha256": sha})),
        )
            .into_response(),
    )
}

/// Corpul cererii, scris pe disc. `Some(true)`: complet, cât anunță `Content-Length`.
/// Corp fără `Content-Length` (de exemplu `Transfer-Encoding: chunked` din aplicația Android):
/// `Some(Some(lungime))`, `Some(None)` peste limită sau întrerupt, `None` eroare de scriere.
pub(crate) async fn spool_unknown(body: Body, path: &Path, limit: u64) -> Option<Option<u64>> {
    use http_body_util::BodyExt;
    use tokio::io::AsyncWriteExt;
    let mut options = tokio::fs::OpenOptions::new();
    options.write(true).create_new(true).mode(0o600);
    let mut output = options.open(path).await.ok()?;
    let mut body = body;
    let mut received = 0u64;
    loop {
        let frame = match tokio::time::timeout(Duration::from_secs(120), body.frame()).await {
            Ok(Some(Ok(frame))) => frame,
            Ok(None) => break,
            _ => return Some(None),
        };
        if let Ok(data) = frame.into_data() {
            received += data.len() as u64;
            if received > limit {
                return Some(None);
            }
            output.write_all(&data).await.ok()?;
        }
    }
    output.flush().await.ok()?;
    Some(Some(received))
}

pub(crate) async fn spool(body: Body, path: &Path, expected: u64) -> Option<bool> {
    use http_body_util::BodyExt;
    use tokio::io::AsyncWriteExt;
    let mut options = tokio::fs::OpenOptions::new();
    options.write(true).create_new(true).mode(0o600);
    let mut output = options.open(path).await.ok()?;
    let mut body = body;
    let mut received = 0u64;
    loop {
        let frame = match tokio::time::timeout(Duration::from_secs(120), body.frame()).await {
            Ok(Some(Ok(frame))) => frame,
            Ok(None) => break,
            _ => return Some(false),
        };
        if let Ok(data) = frame.into_data() {
            received += data.len() as u64;
            if received > expected {
                return Some(false);
            }
            output.write_all(&data).await.ok()?;
        }
    }
    output.flush().await.ok()?;
    Some(received == expected)
}

pub(crate) fn refresh(files: &Files, session: &crate::web::Session, now: DateTime<Utc>, response: &mut Response) {
    if session.permanent {
        if let Some(cookie) = files.web.cookie(&session.payload, now) {
            response.headers_mut().insert(header::SET_COOKIE, cookie);
            response.headers_mut().insert(header::VARY, HeaderValue::from_static("Cookie"));
        }
    }
}

async fn upload(files: Arc<Files>, req: Request, owner: Option<i64>) -> Result<Response, Request> {
    let now = Utc::now();
    let Some(session) = files.web.session(req.headers(), now) else {
        return Err(req);
    };
    let headers = req.headers();
    // Corp care nu e multipart: formular gol, ca `request.files` în Flask (`boundary` vid).
    let boundary = multipart_boundary(headers).unwrap_or_default();
    let length = match headers.get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()?.parse::<u64>().ok()) {
        Some(length) if length <= UPLOAD_LIMIT && !headers.contains_key(header::TRANSFER_ENCODING) => length,
        _ => return Err(req),
    };
    let (db, user_id) = (files.db.clone(), session.user_id);
    let user = match blocking(move || find_user(&open(&db, false).ok()?, user_id)?).await {
        Some(user) if user.active => user,
        _ => return Err(req),
    };
    let root = match vault(&files, owner, &user).await {
        None => return Err(req),
        Some(Err(mut response)) => {
            refresh(&files, &session, now, &mut response);
            return Ok(response);
        }
        Some(Ok(root)) => root,
    };
    let mut random = [0u8; 8];
    let Some(()) = std::fs::File::open("/dev/urandom").ok().and_then(|mut f| std::io::Read::read_exact(&mut f, &mut random).ok())
    else {
        return Err(req);
    };
    let Some(runtime) = files.uploads.parent().map(|data| data.join("runtime")) else {
        return Err(req);
    };
    if std::fs::create_dir_all(&runtime).is_err() {
        return Err(req);
    }
    let name: String = random.iter().map(|b| format!("{b:02x}")).collect();
    let spooled = Spooled(runtime.join(format!("rust-upload-{name}")));
    let (parts, body) = req.into_parts();
    match spool(body, &spooled.0, length).await {
        Some(true) => {}
        // Corpul s-a întrerupt: nu mai poate fi retrimis intact (Python ar răspunde tot 400).
        Some(false) => return Ok(error(StatusCode::BAD_REQUEST, "Bad Request")),
        None => return Ok(error(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error")),
    }
    let path = spooled.0.clone();
    let stored = tokio::task::spawn_blocking(move || {
        let upload = parse_multipart(&path, &boundary, length)?;
        store(&root, &path, &upload)
    })
    .await
    .ok()
    .flatten();
    match stored {
        Some(mut response) => {
            refresh(&files, &session, now, &mut response);
            Ok(response)
        }
        None => {
            // Retrimis la Python din fișierul temporar (deschis înainte de ștergere).
            let Ok(handle) = tokio::fs::File::open(&spooled.0).await else {
                return Ok(error(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error"));
            };
            drop(spooled);
            let body = Body::from_stream(tokio_util::io::ReaderStream::with_capacity(handle, 256 * 1024));
            Err(Request::from_parts(parts, body))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mime_and_disposition_match_werkzeug() {
        assert_eq!(content_type("raport.pdf"), "application/pdf");
        assert_eq!(content_type("NOTE.TXT"), "text/plain; charset=utf-8");
        assert_eq!(content_type("arhiva.tar.gz"), "application/x-tar");
        assert_eq!(content_type("a.tgz"), "application/x-tar");
        assert_eq!(content_type("fara-extensie"), "application/octet-stream");
        assert_eq!(content_type(".bashrc"), "application/octet-stream");
        assert_eq!(content_type("..txt"), "application/octet-stream");
        assert_eq!(disposition("raport.pdf"), "attachment; filename=raport.pdf");
        assert_eq!(disposition("raport final.pdf"), "attachment; filename=\"raport final.pdf\"");
        assert_eq!(
            disposition("ședință.pdf"),
            "attachment; filename=sedinta.pdf; filename*=UTF-8''%C8%99edin%C8%9B%C4%83.pdf"
        );
        assert_eq!(adler32(b"Wikipedia"), 0x11E6_0398);
        assert_eq!(python_float(1765912345.5).as_deref(), Some("1765912345.5"));
        assert_eq!(python_float(1765912345.0).as_deref(), Some("1765912345.0"));
    }

    #[test]
    fn ranges_match_werkzeug() {
        let span = |value: &str| parse_range(value).and_then(|(units, ranges)| range_for_length(&units, &ranges, 1000));
        assert_eq!(span("bytes=0-99"), Some((0, 100)));
        assert_eq!(span("bytes=900-"), Some((900, 1000)));
        assert_eq!(span("bytes=-100"), Some((900, 1000)));
        assert_eq!(span("bytes=-0"), Some((0, 1000)));
        assert_eq!(span("bytes=990-2000"), Some((990, 1000)));
        assert_eq!(span("bytes=1000-"), None);
        assert_eq!(span("bytes=0-1,5-6"), None);
        assert_eq!(span("bytes=abc"), None);
        let tags = ETags::parse(Some("W/\"a\", \"b\""));
        assert!(tags.contains_weak("a") && tags.contains("b") && !tags.contains("a"));
    }

    #[test]
    fn multipart_shapes() {
        let dir = std::env::temp_dir().join(format!("cloud-multipart-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("body");
        let body = b"--XyZ\r\nContent-Disposition: form-data; name=\"path\"\r\n\r\nDocs\r\n--XyZ\r\n\
Content-Disposition: form-data; name=\"file\"; filename=\"\xc8\x99a.txt\"\r\nContent-Type: text/plain\r\n\r\n\
a\r\n--Xy\r\nb\r\n--XyZ--\r\n";
        std::fs::write(&path, body).unwrap();
        let parsed = parse_multipart(&path, b"XyZ", body.len() as u64).unwrap();
        let (filename, start, end) = parsed.file.clone().unwrap();
        assert_eq!((parsed.folder.as_str(), filename.as_str()), ("Docs", "șa.txt"));
        assert_eq!(&body[start as usize..end as usize], b"a\r\n--Xy\r\nb");
        let lf = b"--XyZ\nContent-Disposition: form-data; name=\"file\"; filename=\"a\"\n\nx\n--XyZ--\n";
        std::fs::write(&path, lf).unwrap();
        let parsed = parse_multipart(&path, b"XyZ", lf.len() as u64).unwrap();
        assert_eq!(parsed.file.map(|(name, s, e)| (name, e - s)), Some(("a".into(), 1)));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn paths_and_routes() {
        assert!(simple_relative("Docs/raport.pdf"));
        assert_eq!(realpath("/a/./b/../c"), "/a/c");
        assert_eq!(percent_decode("Raport%20final%2Fx.pdf", false).as_deref(), Some("Raport final/x.pdf"));
        assert_eq!(percent_decode("a+b", true).as_deref(), Some("a b"));
        assert_eq!(percent_decode("a%00b", false), None);
        assert_eq!(percent_decode("%ff", false), None);
        assert!(matches!(parse("/api/files", Some("path=Docs%2FA+B")), Some(Route::List { owner: None, path }) if path == "Docs/A B"));
        assert!(matches!(parse("/api/admin/vaults/3/files/x.txt", None), Some(Route::Download { owner: Some(3), .. })));
        assert!(matches!(parse("/api/shares", Some("owner_user_id=05")), Some(Route::Shares(Some(Ok(5))))));
        assert!(matches!(parse("/api/shares", Some("owner_user_id=abc")), Some(Route::Shares(Some(Err(()))))));
        assert_eq!(casefold("Ședință").as_deref(), Some("ședință"));
        assert_eq!(casefold("Straße").as_deref(), Some("strasse"));
    }
}
