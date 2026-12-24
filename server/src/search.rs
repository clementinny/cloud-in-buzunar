//! One search over everything a user has on this server: `POST /api/search` `{"query"}`.
//!
//! The words travel in the body, so they reach no access log, and nothing is written down or
//! indexed: files, photos, messages and transcripts are read when asked. Messages are decrypted
//! in memory only. Transcripts of the home monitor are for administrators, like the recordings.
//!
//! Every word has to be found; capitals and marks do not matter („masina” finds „mașină”). Photos
//! are also found by their date, in English or Romanian: „24 decembrie”, „july 2026”.

use crate::{
    albums,
    files::{Files, User, blocking, error, find_user, isoformat, open, refresh, relative_posix},
    media, messages,
};
use axum::{
    Json,
    extract::Request,
    http::{HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use chrono::{DateTime, Datelike as _, NaiveDate, Utc};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::Arc,
    time::{Duration, Instant, UNIX_EPOCH},
};
use tokio::sync::Semaphore;
use unicode_normalization::{UnicodeNormalization as _, char::is_combining_mark};

const PATH: &str = "/api/search";
const SHOWN: usize = 12;
const MAX_WORDS: usize = 8;
const MAX_QUERY: usize = 100;
/// The rest of a very large vault is left out rather than keeping the phone busy.
const WALK: Duration = Duration::from_secs(3);
const MAX_DEPTH: usize = 40;
const MAX_ROWS: i64 = 20_000;
const BEFORE: usize = 40;
const SNIPPET: usize = 150;

static TURN: Semaphore = Semaphore::const_new(2);

// ----------------------------------------------------------------- words

pub(crate) fn fold(text: &str) -> String {
    text.nfd().filter(|c| !is_combining_mark(*c)).flat_map(char::to_lowercase).collect()
}

fn words(query: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for word in fold(query).split_whitespace().take(MAX_WORDS) {
        if !found.iter().any(|w| w == word) {
            found.push(word.to_owned());
        }
    }
    found
}

fn all_in(text: &str, words: &[String]) -> bool {
    words.iter().all(|word| text.contains(word.as_str()))
}

/// How well a name answers: the whole name, its beginning, the beginning of a word, anywhere.
fn rank(name: &str, words: &[String]) -> u8 {
    let name = fold(name);
    let whole = words.join(" ");
    let stem = name.rsplit_once('.').map_or(name.as_str(), |(stem, _)| stem);
    if name == whole || stem == whole {
        return 0;
    }
    if name.starts_with(&whole) {
        return 1;
    }
    let begins = |word: &String| {
        name.match_indices(word.as_str()).any(|(at, _)| !name[..at].chars().next_back().is_some_and(char::is_alphanumeric))
    };
    if words.iter().all(begins) { 2 } else { 3 }
}

/// The part of a long text around the first word that was found.
fn snippet(text: &str, words: &[String]) -> String {
    let clean: Vec<char> = text.split_whitespace().collect::<Vec<_>>().join(" ").chars().collect();
    // Where each byte of the folded text comes from.
    let (mut folded, mut origin) = (String::new(), Vec::new());
    for (index, c) in clean.iter().enumerate() {
        folded.push_str(&fold(&c.to_string()));
        origin.resize(folded.len(), index);
    }
    let first = words.iter().filter_map(|word| folded.find(word.as_str())).min().and_then(|at| origin.get(at)).copied().unwrap_or(0);
    let mut start = first.saturating_sub(BEFORE);
    // From the beginning of a word, if one is near.
    if start > 0 {
        start = (start..first).find(|at| clean[at - 1] == ' ').unwrap_or(start);
    }
    let end = clean.len().min(start + SNIPPET);
    let middle: String = clean[start..end].iter().collect();
    format!("{}{}{}", if start > 0 { "… " } else { "" }, middle.trim(), if end < clean.len() { " …" } else { "" })
}

pub(crate) const MONTHS: [(&str, &str); 12] = [
    ("january", "ianuarie"),
    ("february", "februarie"),
    ("march", "martie"),
    ("april", "aprilie"),
    ("may", "mai"),
    ("june", "iunie"),
    ("july", "iulie"),
    ("august", "august"),
    ("september", "septembrie"),
    ("october", "octombrie"),
    ("november", "noiembrie"),
    ("december", "decembrie"),
];

/// Is this word the year, month or day of a photo? Months may be shortened to three letters.
fn dated(word: &str, day: NaiveDate) -> bool {
    let (english, romanian) = MONTHS[day.month0() as usize];
    word == day.year().to_string()
        || word == day.day().to_string()
        || word == day.to_string()
        || (word.len() >= 3 && (english.starts_with(word) || romanian.starts_with(word)))
}

// --------------------------------------------------------------- answers

struct Found {
    /// Smaller is better; then the newest first.
    rank: u8,
    when: i64,
    value: Value,
}

fn group(kind: &str, mut found: Vec<Found>) -> Option<Value> {
    if found.is_empty() {
        return None;
    }
    let total = found.len();
    found.sort_by_key(|f| (f.rank, std::cmp::Reverse(f.when)));
    let items: Vec<Value> = found.into_iter().take(SHOWN).map(|f| f.value).collect();
    Some(json!({"kind": kind, "total": total, "items": items}))
}

/// For a link: everything but letters, digits and `-._~` as `%XX`.
fn encode(text: &str) -> String {
    text.bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect()
}

fn seconds(text: &str) -> i64 {
    DateTime::parse_from_rfc3339(text).map_or(0, |t| t.timestamp())
}

fn iso(seconds: i64) -> Option<String> {
    DateTime::from_timestamp(seconds, 0).map(isoformat)
}

fn walk(root: &Path, folder: &Path, depth: usize, until: Instant, words: &[String], found: &mut Vec<Found>) {
    let Ok(entries) = std::fs::read_dir(folder) else { return };
    for entry in entries.flatten() {
        if Instant::now() > until {
            return;
        }
        let path = entry.path();
        // Of the entry itself: a link to elsewhere is neither listed nor followed.
        let (Ok(meta), Some(name)) = (entry.metadata(), entry.file_name().to_str().map(str::to_owned)) else { continue };
        if !meta.is_dir() && !meta.is_file() {
            continue;
        }
        let Some(relative) = relative_posix(root, &path) else { continue };
        let (own, whole) = (fold(&name), fold(&relative));
        // The folders above may give some of the words, but not all of them.
        if all_in(&whole, words) && words.iter().any(|word| own.contains(word.as_str())) {
            let when = meta.modified().ok().and_then(|m| m.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs() as i64);
            let above = relative.rsplit_once('/').map_or("", |(above, _)| above);
            found.push(Found {
                rank: rank(&name, words),
                when,
                value: json!({"title": name, "detail": above, "folder": meta.is_dir(), "size_bytes": meta.is_file().then(|| meta.len()),
                              "when": iso(when), "link": format!("/#file={}", encode(&relative))}),
            });
        }
        if meta.is_dir() && depth < MAX_DEPTH {
            walk(root, &path, depth + 1, until, words, found);
        }
    }
}

fn vault(files: &Files, user: i64, words: &[String]) -> Vec<Found> {
    let mut found = Vec::new();
    if let Ok(root) = std::fs::canonicalize(files.uploads.join(user.to_string())) {
        walk(&root, &root, 0, Instant::now() + WALK, words, &mut found);
    }
    found
}

fn photos(files: &Files, user: i64, words: &[String]) -> Option<Vec<Found>> {
    let found = albums::library(files, user)?.into_iter().filter_map(|photo| {
        let name = fold(&photo.path);
        let day = match &photo.taken {
            Some(taken) => NaiveDate::parse_from_str(taken.get(..10)?, "%Y-%m-%d").ok(),
            None => DateTime::from_timestamp(photo.modified, 0).map(|t| t.with_timezone(&chrono::Local).date_naive()),
        };
        let by_date = |word: &String| day.is_some_and(|day| dated(word, day));
        words.iter().all(|word| name.contains(word.as_str()) || by_date(word)).then(|| {
            let link = encode(&photo.path);
            let when = day.and_then(|d| d.and_hms_opt(12, 0, 0)).map_or(photo.modified, |d| d.and_utc().timestamp());
            Found {
                // Asked by date, the newest first; asked by name, the best name first.
                rank: if words.iter().all(by_date) { 0 } else { rank(&photo.path, words) },
                when,
                value: json!({"title": photo.path, "film": photo.video(), "day": day.map(|d| d.to_string()), "size_bytes": photo.size,
                              "picture": format!("/api/media-thumbnails/{link}?v={}", photo.modified), "link": format!("/photos#photo={link}")}),
            }
        })
    });
    Some(found.collect())
}

fn music(files: &Files, user: i64, words: &[String]) -> Option<Vec<Found>> {
    let root = media::user_root(files, user)?;
    let found = std::fs::read_dir(root).ok()?.flatten().filter_map(|entry| {
        let name = entry.file_name().to_str()?.to_owned();
        let meta = entry.metadata().ok().filter(std::fs::Metadata::is_file)?;
        if media::detect(&name)?.0 != Some("audio") || !all_in(&fold(&name), words) {
            return None;
        }
        let when = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_secs() as i64;
        let value = json!({"title": name, "size_bytes": meta.len(), "when": iso(when), "link": format!("/api/media/{}", encode(&name))});
        Some(Found { rank: rank(&name, words), when, value })
    });
    Some(found.collect())
}

fn album_names(db: &Connection, user: i64, words: &[String]) -> rusqlite::Result<Vec<Found>> {
    let mut statement = db.prepare("SELECT id, name, updated_at FROM media_albums WHERE owner_user_id = ?1")?;
    let rows = statement.query_map([user], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))?;
    let mut found = Vec::new();
    for row in rows {
        let (id, name, updated) = row?;
        if all_in(&fold(&name), words) {
            let value = json!({"title": name, "link": format!("/photos#album-{id}")});
            found.push(Found { rank: rank(&name, words), when: seconds(&updated), value });
        }
    }
    Ok(found)
}

fn private_messages(files: &Files, db: &Connection, user: i64, words: &[String]) -> rusqlite::Result<Vec<Found>> {
    let Some(keys) = files.uploads.parent().and_then(messages::load_keys) else {
        return Ok(Vec::new());
    };
    let mut statement = db.prepare(
        "SELECT private_messages.id, sender_id = ?1, content, private_messages.created_at, users.id, users.username
         FROM private_messages JOIN users ON users.id = CASE WHEN sender_id = ?1 THEN recipient_id ELSE sender_id END
         WHERE (sender_id = ?1 OR recipient_id = ?1) AND users.is_active = 1 ORDER BY private_messages.id DESC LIMIT ?2",
    )?;
    let rows = statement.query_map(params![user, MAX_ROWS], |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, bool>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, i64>(4)?, r.get::<_, String>(5)?))
    })?;
    let mut found = Vec::new();
    for row in rows {
        let (id, mine, stored, created, contact, name) = row?;
        let Some(text) = messages::decrypt(&stored, &keys).filter(|text| all_in(&fold(text), words)) else { continue };
        let value = json!({"title": name, "mine": mine, "text": snippet(&text, words), "when": created,
                           "link": format!("/messages#contact-{contact}-message-{id}")});
        found.push(Found { rank: 0, when: seconds(&created), value });
    }
    Ok(found)
}

fn assistant(db: &Connection, user: i64, words: &[String]) -> rusqlite::Result<Vec<Found>> {
    let mut statement =
        db.prepare("SELECT role = 'user', content, created_at FROM ai_messages WHERE user_id = ?1 ORDER BY id DESC LIMIT ?2")?;
    let rows = statement
        .query_map(params![user, MAX_ROWS], |r| Ok((r.get::<_, bool>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))?;
    let mut found = Vec::new();
    for row in rows {
        let (mine, text, created) = row?;
        if all_in(&fold(&text), words) {
            let value = json!({"title": if mine { "You" } else { "Local AI" }, "text": snippet(&text, words), "when": created, "link": "/ai"});
            found.push(Found { rank: 0, when: seconds(&created), value });
        }
    }
    Ok(found)
}

pub(crate) struct Spoken {
    recording: i64,
    video: bool,
    /// Seconds from the start of the recording, and Unix seconds.
    offset: i64,
    pub at: i64,
    pub text: String,
}

/// Everything that was said and written down. Without the speech tools the table does not exist.
pub(crate) fn spoken(db: &Connection) -> rusqlite::Result<Vec<Spoken>> {
    let mut statement = db.prepare(
        "SELECT monitor_recordings.id, monitor_recordings.started_at, monitor_transcripts.voices_json, monitor_recordings.mode = 'video'
         FROM monitor_transcripts JOIN monitor_recordings ON monitor_recordings.id = monitor_transcripts.recording_id
         ORDER BY monitor_recordings.id DESC LIMIT ?1",
    )?;
    let rows = statement.query_map([MAX_ROWS], |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, bool>(3)?))
    })?;
    let mut found = Vec::new();
    for row in rows {
        let (id, started, stored, video) = row?;
        let Ok(Value::Array(said)) = serde_json::from_str::<Value>(&stored) else { continue };
        for voice in said {
            let Some(text) = voice["text"].as_str() else { continue };
            let offset = voice["start"].as_f64().unwrap_or(0.0).max(0.0) as i64;
            found.push(Spoken { recording: id, video, offset, at: seconds(&started) + offset, text: text.to_owned() });
        }
    }
    found.sort_by_key(|spoken| spoken.at);
    Ok(found)
}

fn voices(db: &Connection, words: &[String]) -> rusqlite::Result<Vec<Found>> {
    let found = spoken(db)?.into_iter().filter(|s| all_in(&fold(&s.text), words)).map(|s| Found {
        rank: 0,
        when: s.at,
        value: json!({"title": if s.video { "Video recording" } else { "Audio recording" }, "text": snippet(&s.text, words),
                      "when": iso(s.at), "link": format!("/monitor#recording-{}-{}", s.recording, s.offset)}),
    });
    Ok(found.collect())
}

fn search(files: &Files, user: &User, words: &[String]) -> Option<Value> {
    let db = open(&files.db, false).ok()?;
    let or_nothing = |result: rusqlite::Result<Vec<Found>>, what: &str| {
        result.unwrap_or_else(|problem| {
            if !problem.to_string().contains("no such table") {
                eprintln!("search in {what}: {problem}");
            }
            Vec::new()
        })
    };
    let mut groups = vec![
        group("photos", photos(files, user.id, words).unwrap_or_default()),
        group("albums", or_nothing(album_names(&db, user.id, words), "albums")),
        group("files", vault(files, user.id, words)),
        group("music", music(files, user.id, words).unwrap_or_default()),
        group("messages", or_nothing(private_messages(files, &db, user.id, words), "messages")),
    ];
    if user.role == "admin" {
        groups.push(group("voices", or_nothing(voices(&db, words), "transcripts")));
    }
    groups.push(group("ai", or_nothing(assistant(&db, user.id, words), "conversations")));
    Some(json!({"groups": groups.into_iter().flatten().collect::<Vec<_>>()}))
}

pub async fn handle(files: Arc<Files>, req: Request) -> Result<Response, Request> {
    if req.uri().path() != PATH || req.method() != Method::POST {
        return Err(req);
    }
    let now = Utc::now();
    let Some(session) = files.web.session(req.headers(), now) else {
        return Ok(error(StatusCode::UNAUTHORIZED, "Authentication required"));
    };
    let Ok((parts, body)) = crate::auth::buffer(req).await else {
        return Ok(error(StatusCode::BAD_REQUEST, "The request is incomplete."));
    };
    let query = crate::auth::json_object(&parts.headers, &body).and_then(|p| p.get("query")?.as_str().map(str::to_owned));
    let words = query.filter(|q| q.chars().count() <= MAX_QUERY).map(|q| words(&q)).unwrap_or_default();
    // One letter would find almost everything.
    if words.iter().map(|w| w.chars().count()).sum::<usize>() < 2 {
        return Ok(error(StatusCode::BAD_REQUEST, "Write at least two letters, and at most 100."));
    }
    let Ok(_turn) = TURN.acquire().await else {
        return Ok(error(StatusCode::SERVICE_UNAVAILABLE, "Search is not available."));
    };
    let (worker, user_id) = (files.clone(), session.user_id);
    let answer = blocking(move || {
        let user = find_user(&*open(&worker.db, false).ok()?, user_id)?.filter(|u| u.active);
        Some(match user {
            None => error(StatusCode::UNAUTHORIZED, "Authentication required"),
            Some(user) => Json(search(&worker, &user, &words)?).into_response(),
        })
    })
    .await;
    let mut response = answer.unwrap_or_else(|| error(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error"));
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    refresh(&files, &session, now, &mut response);
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capitals_and_marks_do_not_matter() {
        assert_eq!(fold("MAȘINĂ Éte ţ"), "masina ete t");
        assert_eq!(words("  Mașina  masina ROȘIE "), ["masina", "rosie"]);
        assert!(all_in(&fold("O mașină roșie"), &words("rosie masin")));
        assert!(!all_in(&fold("O mașină roșie"), &words("masina verde")));
    }

    #[test]
    fn better_names_come_first() {
        let words = words("raport");
        let ranks: Vec<u8> = ["Raport.pdf", "raport vechi.pdf", "2026-raport.pdf", "xraport.pdf"].iter().map(|n| rank(n, &words)).collect();
        assert_eq!(ranks, [0, 1, 2, 3]);
    }

    #[test]
    fn the_snippet_shows_the_word() {
        let long = format!("{} Ț Mașina e la service. {}", "cuvânt ".repeat(60), "sfârșit ".repeat(60));
        let shown = snippet(&long, &words("masina"));
        assert!(shown.starts_with("… cuvânt") && shown.ends_with(" …") && shown.contains("Mașina e la service."), "{shown}");
        assert!(shown.chars().count() <= SNIPPET + 4);
        assert_eq!(snippet("scurt\n\ntext", &words("text")), "scurt text");
        // Letters that become longer or disappear when folded.
        for text in ["İstanbul ﬁ ß e\u{301}", "\u{301}\u{301}x", ""] {
            snippet(text, &words("x istanbul"));
        }
    }

    #[test]
    fn photos_by_date() {
        let day = NaiveDate::from_ymd_opt(2026, 5, 4).unwrap();
        for word in ["2026", "4", "may", "mai", "2026-05-04"] {
            assert!(dated(word, day), "{word}");
        }
        for word in ["2025", "04", "ma", "5", "march", "mart"] {
            assert!(!dated(word, day), "{word}");
        }
        assert!(dated("dec", NaiveDate::from_ymd_opt(2026, 12, 24).unwrap()));
    }

    #[test]
    fn links_are_safe() {
        assert_eq!(encode("a b/ș#?.jpg"), "a%20b%2F%C8%99%23%3F.jpg");
    }
}
