//! Verificările web, ca app/web_watchers.py: lista, activarea/dezactivarea și ștergerea (etapa 7b),
//! crearea, editarea și verificarea unei pagini (etapa 8e, cu watch_fetch.rs și html_text.rs).
//! Agentul verifică urmăririle scadente cu `run_due`; o adresă pe care nu o putem reproduce exact
//! (non-ASCII, IPv6 între paranteze) rămâne la `python -m app.web_watchers check-due`.

use crate::files::{Files, blocking, error, find_user, id, isoformat, open, refresh};
use crate::html_text::{casefold, strip};
use crate::watch_fetch::Problem;
use axum::{
    Json,
    body::Body,
    extract::Request,
    http::{Method, StatusCode},
    response::{IntoResponse, Response},
};
use chrono::Utc;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::{path::Path, sync::Arc};

const COLUMNS: &str = "id, name, url, mode, needle, interval_minutes, enabled, last_status, last_checked_at, \
                       next_check_at, last_changed_at, last_error, consecutive_failures";

fn serialize(r: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    Ok(json!({
        "id": r.get::<_, i64>(0)?, "name": r.get::<_, String>(1)?, "url": r.get::<_, String>(2)?,
        "mode": r.get::<_, String>(3)?, "needle": r.get::<_, Option<String>>(4)?,
        "interval_minutes": r.get::<_, i64>(5)?, "enabled": r.get::<_, i64>(6)? != 0,
        "last_status": r.get::<_, String>(7)?, "last_checked_at": r.get::<_, Option<String>>(8)?,
        "next_check_at": r.get::<_, Option<String>>(9)?, "last_changed_at": r.get::<_, Option<String>>(10)?,
        "last_error": r.get::<_, Option<String>>(11)?, "consecutive_failures": r.get::<_, i64>(12)?,
    }))
}

fn find(db: &Connection, watcher: i64) -> Option<Option<Value>> {
    db.query_row(&format!("SELECT {COLUMNS} FROM web_watchers WHERE id = ?1"), [watcher], serialize)
        .optional()
        .ok()
}

/// Câte urmăriri sunt scadente, ca `list_due_web_watchers` (folosit de agent).
pub(crate) fn due_watchers(database: &Path) -> Option<i64> {
    let db = open(database, false).ok()?;
    db.query_row(
        "SELECT COUNT(*) FROM web_watchers WHERE enabled = 1 AND (next_check_at IS NULL OR next_check_at <= ?1)",
        [isoformat(Utc::now())],
        |r| r.get(0),
    )
    .ok()
}

enum Route {
    List,
    Enabled(i64),
    Delete(i64),
    Create,
    Update(i64),
    Check(i64),
}

fn parse(method: &Method, path: &str) -> Option<Route> {
    match method.as_str() {
        "GET" if path == "/api/watchers" => Some(Route::List),
        "POST" if path == "/api/watchers" => Some(Route::Create),
        "POST" => Some(Route::Check(id(path.strip_prefix("/api/watchers/")?.strip_suffix("/check")?)?)),
        "PUT" => Some(Route::Update(id(path.strip_prefix("/api/watchers/")?)?)),
        "PATCH" => Some(Route::Enabled(id(path.strip_prefix("/api/watchers/")?.strip_suffix("/enabled")?)?)),
        "DELETE" => Some(Route::Delete(id(path.strip_prefix("/api/watchers/")?)?)),
        _ => None,
    }
}

fn answer(database: &Path, route: Route, payload: Option<&serde_json::Map<String, Value>>) -> Option<Response> {
    match route {
        Route::Create | Route::Update(_) | Route::Check(_) => None,
        Route::List => {
            let db = open(database, false).ok()?;
            let mut statement =
                db.prepare(&format!("SELECT {COLUMNS} FROM web_watchers ORDER BY created_at DESC, id DESC")).ok()?;
            let watchers = statement.query_map([], serialize).ok()?.collect::<Result<Vec<_>, _>>().ok()?;
            Some(Json(json!({"watchers": watchers})).into_response())
        }
        Route::Enabled(watcher) => {
            let Some(Value::Bool(enabled)) = payload?.get("enabled") else {
                return Some(error(StatusCode::BAD_REQUEST, "The watcher state is invalid."));
            };
            let db = open(database, true).ok()?;
            let now = isoformat(Utc::now());
            let changed = db
                .execute(
                    "UPDATE web_watchers SET enabled = ?1, next_check_at = ?2, updated_at = ?3 WHERE id = ?4",
                    params![*enabled as i64, enabled.then_some(now.clone()), now, watcher],
                )
                .ok()?;
            if changed != 1 {
                return Some(error(StatusCode::NOT_FOUND, "The watcher does not exist."));
            }
            Some(Json(find(&db, watcher)??).into_response())
        }
        Route::Delete(watcher) => {
            let db = open(database, true).ok()?;
            if db.execute("DELETE FROM web_watchers WHERE id = ?1", [watcher]).ok()? != 1 {
                return Some(error(StatusCode::NOT_FOUND, "The watcher does not exist."));
            }
            Some(Json(json!({"deleted": true, "id": watcher})).into_response())
        }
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
    let (db, user_id) = (files.db.clone(), session.user_id);
    let admin = blocking(move || find_user(&*open(&db, false).ok()?, user_id)?).await;
    if !admin.is_some_and(|user| user.active && user.role == "admin") {
        return Err(req);
    }
    let (parts, body) = crate::auth::buffer(req).await?;
    let payload = crate::auth::json_object(&parts.headers, &body);
    if matches!(route, Route::Enabled(_) | Route::Create | Route::Update(_)) && payload.is_none() {
        return Err(Request::from_parts(parts, Body::from(body)));
    }
    if let Route::Create | Route::Update(_) | Route::Check(_) = route {
        let reply = match (route, payload.as_ref()) {
            (Route::Check(watcher), _) => check_reply(&files.db, watcher).await,
            (Route::Update(watcher), Some(payload)) => save(&files.db, Some(watcher), payload).await,
            (_, Some(payload)) => save(&files.db, None, payload).await,
            _ => None,
        };
        let Some(mut response) = reply else {
            return Err(Request::from_parts(parts, Body::from(body)));
        };
        refresh(&files, &session, now, &mut response);
        return Ok(response);
    }
    let database = files.db.clone();
    let Some(mut response) = blocking(move || answer(&database, route, payload.as_ref())).await else {
        return Err(Request::from_parts(parts, Body::from(body)));
    };
    refresh(&files, &session, now, &mut response);
    Ok(response)
}

// ------------------------------------------------------------------ etapa 8e

struct Values {
    name: String,
    url: String,
    mode: String,
    needle: Option<String>,
    interval: i64,
    enabled: bool,
}

/// `validate_watcher_payload`; `None`: răspunde Python (listă la `mode` sau adresă neobișnuită).
async fn validate(payload: &serde_json::Map<String, Value>) -> Option<Result<Values, String>> {
    let fail = |text: &str| Some(Err(text.to_owned()));
    let name = match payload.get("name") {
        Some(Value::String(name)) if (2..=80).contains(&strip(name).chars().count()) => strip(name).to_owned(),
        _ => return fail("The name must have between 2 and 80 characters."),
    };
    let mode = match payload.get("mode") {
        Some(Value::Array(_) | Value::Object(_)) => return None,
        Some(Value::String(mode)) if matches!(mode.as_str(), "change" | "contains" | "missing") => mode.clone(),
        _ => return fail("The watcher type is invalid."),
    };
    let interval = match payload.get("interval_minutes") {
        Some(Value::Number(n)) if n.is_i64() && (15..=1440).contains(&n.as_i64()?) => n.as_i64()?,
        _ => return fail("The interval must be between 15 minutes and 24 hours."),
    };
    let enabled = match payload.get("enabled") {
        None => true,
        Some(Value::Bool(flag)) => *flag,
        _ => return fail("The watcher state is invalid."),
    };
    let needle = if mode == "change" {
        None
    } else {
        match payload.get("needle") {
            Some(Value::String(needle)) if (1..=500).contains(&strip(needle).chars().count()) => Some(strip(needle).to_owned()),
            _ => return fail("The watched text must have between 1 and 500 characters."),
        }
    };
    let url = match payload.get("url") {
        Some(Value::String(url)) => match crate::watch_fetch::validate_public(url).await {
            Ok((target, _)) => target.url,
            Err(Problem::Message(text)) => return Some(Err(text)),
            Err(Problem::Python) => return None,
        },
        _ => return fail("The page address is invalid."),
    };
    Some(Ok(Values { name, url, mode, needle, interval, enabled }))
}

/// `POST /api/watchers` și `PUT /api/watchers/<id>`.
async fn save(database: &Path, watcher: Option<i64>, payload: &serde_json::Map<String, Value>) -> Option<Response> {
    if let Some(watcher) = watcher {
        let path = database.to_path_buf();
        if blocking(move || find(&*open(&path, false).ok()?, watcher)).await?.is_none() {
            return Some(error(StatusCode::NOT_FOUND, "The watcher does not exist."));
        }
    }
    let values = match validate(payload).await {
        Some(Ok(values)) => values,
        Some(Err(text)) => return Some(error(StatusCode::BAD_REQUEST, &text)),
        // `mode not in MODES` cu listă sau obiect: `TypeError` în Python, deci 500.
        None => return Some(crate::fallback::server_error()),
    };
    let path = database.to_path_buf();
    blocking(move || {
        let db = open(&path, true).ok()?;
        let now = isoformat(Utc::now());
        let next = values.enabled.then(|| now.clone());
        let id = match watcher {
            None => {
                db.execute(
                    "INSERT INTO web_watchers (name, url, mode, needle, interval_minutes, enabled, next_check_at,
                     created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)",
                    params![values.name, values.url, values.mode, values.needle, values.interval, values.enabled as i64, next, now],
                )
                .ok()?;
                db.last_insert_rowid()
            }
            Some(id) => {
                db.execute(
                    "UPDATE web_watchers SET name = ?1, url = ?2, mode = ?3, needle = ?4, interval_minutes = ?5,
                     enabled = ?6, last_hash = NULL, last_match = NULL, last_status = 'never', last_checked_at = NULL,
                     next_check_at = ?7, last_changed_at = NULL, last_error = NULL, consecutive_failures = 0,
                     updated_at = ?8 WHERE id = ?9",
                    params![values.name, values.url, values.mode, values.needle, values.interval, values.enabled as i64, next, now, id],
                )
                .ok()?;
                id
            }
        };
        let body = find(&db, id)??;
        Some(if watcher.is_none() { (StatusCode::CREATED, Json(body)).into_response() } else { Json(body).into_response() })
    })
    .await
}

struct Watched {
    name: String,
    url: String,
    mode: String,
    needle: Option<String>,
    failures: i64,
    last_hash: Option<String>,
    last_match: Option<i64>,
}

fn alert(db: &Connection, watcher: i64, event: &str, title: &str, message: &str, severity: &str) -> rusqlite::Result<usize> {
    db.execute(
        "INSERT INTO system_alert_events (alert_key, category, severity, title, message, event_type, created_at)
         VALUES (?1, 'watcher', ?2, ?3, ?4, ?5, ?6)",
        params![format!("watcher:{watcher}"), severity, title, message, event, isoformat(Utc::now())],
    )
}

/// `check_web_watcher(watcher)`; `None`: nu putem reproduce exact verificarea, decide Python.
pub(crate) async fn check(database: &Path, watcher: i64) -> Option<Option<Value>> {
    let path = database.to_path_buf();
    let found = blocking(move || {
        open(&path, false)
            .ok()?
            .query_row(
                "SELECT name, url, mode, needle, consecutive_failures, last_hash, last_match FROM web_watchers WHERE id = ?1",
                [watcher],
                |r| {
                    Ok(Watched {
                        name: r.get(0)?,
                        url: r.get(1)?,
                        mode: r.get(2)?,
                        needle: r.get(3)?,
                        failures: r.get(4)?,
                        last_hash: r.get(5)?,
                        last_match: r.get(6)?,
                    })
                },
            )
            .optional()
            .ok()
    })
    .await?;
    let Some(w) = found else {
        return Some(None);
    };
    if w.mode != "change" && w.needle.is_none() {
        return None;
    }
    let checked_at = Utc::now();
    let fetched = match crate::watch_fetch::fetch(&w.url).await {
        Ok(content) => Ok(content),
        Err(Problem::Message(text)) => Err(text),
        Err(Problem::Python) => return None,
    };
    let path = database.to_path_buf();
    blocking(move || {
        let db = open(&path, true).ok()?;
        let interval: i64 = db.query_row("SELECT interval_minutes FROM web_watchers WHERE id = ?1", [watcher], |r| r.get(0)).ok()?;
        let checked = isoformat(checked_at);
        let next = isoformat(checked_at + chrono::Duration::minutes(interval));
        let store = |hash: Option<&str>, matched: Option<bool>, status: &str, error: Option<&str>, failures: i64, changed: bool| {
            db.execute(
                "UPDATE web_watchers SET last_hash = ?1, last_match = ?2, last_status = ?3, last_checked_at = ?4,
                 next_check_at = ?5, last_changed_at = CASE WHEN ?6 THEN ?4 ELSE last_changed_at END, last_error = ?7,
                 consecutive_failures = ?8, updated_at = ?4 WHERE id = ?9",
                params![hash, matched.map(i64::from), status, checked, next, changed as i64, error, failures, watcher],
            )
        };
        let name = &w.name;
        match fetched {
            Ok(content) => {
                use sha2::Digest;
                let hash: String = sha2::Sha256::digest(content.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
                let matched = (w.mode != "change").then(|| casefold(&content).contains(&casefold(w.needle.as_deref().unwrap_or(""))));
                let changed;
                let mut status = "ok";
                if w.mode == "change" {
                    changed = w.last_hash.as_ref().is_some_and(|last| *last != hash);
                    if changed {
                        status = "changed";
                        alert(&db, watcher, "triggered", &format!("Page changed: {name}"), "The content of the watched page changed.", "info").ok()?;
                    }
                } else {
                    let contains = w.mode == "contains";
                    let active = if contains { matched? } else { !matched? };
                    let previous = w.last_match.map(|m| if contains { m != 0 } else { m == 0 });
                    changed = previous.is_some_and(|p| p != active);
                    if active {
                        status = "alert";
                        if previous != Some(true) {
                            let title = if contains { format!("Text found: {name}") } else { format!("Text disappeared: {name}") };
                            let severity = if w.mode == "missing" { "warning" } else { "info" };
                            alert(&db, watcher, "triggered", &title, &format!("The watched condition is active on {name}."), severity).ok()?;
                        }
                    } else if previous == Some(true) {
                        alert(&db, watcher, "resolved", &format!("Resolved: {name}"), "The watched condition is no longer active.", "info").ok()?;
                    }
                }
                if w.failures >= 3 {
                    alert(&db, watcher, "resolved", &format!("Check recovered: {name}"), "The watched page can be reached again.", "info").ok()?;
                }
                store(Some(&hash), matched, status, None, 0, changed).ok()?;
                Some(Some(json!({"ok": true, "status": status, "changed": changed})))
            }
            Err(message) => {
                let failures = w.failures + 1;
                store(w.last_hash.as_deref(), w.last_match.map(|m| m != 0), "error", Some(&message), failures, false).ok()?;
                if failures == 3 {
                    alert(&db, watcher, "triggered", &format!("Watcher unavailable: {name}"), "The page could not be checked three times in a row.", "warning").ok()?;
                }
                Some(Some(json!({"ok": false, "status": "error", "error": message})))
            }
        }
    })
    .await
}

/// `POST /api/watchers/<id>/check`.
async fn check_reply(database: &Path, watcher: i64) -> Option<Response> {
    let Some(mut result) = check(database, watcher).await? else {
        return Some(error(StatusCode::NOT_FOUND, "The watcher does not exist."));
    };
    let path = database.to_path_buf();
    let body = blocking(move || find(&*open(&path, false).ok()?, watcher)).await?;
    result.as_object_mut()?.insert("watcher".into(), body.unwrap_or(Value::Null));
    Some(Json(result).into_response())
}

/// `run_due_web_watchers(limit=3)`: (verificate, eșuate, trebuie Python).
pub(crate) async fn run_due(database: &Path) -> (usize, usize, bool) {
    let path = database.to_path_buf();
    let due: Vec<i64> = blocking(move || {
        let db = open(&path, false).ok()?;
        let mut statement = db
            .prepare(
                "SELECT id FROM web_watchers WHERE enabled = 1 AND (next_check_at IS NULL OR next_check_at <= ?1)
                 ORDER BY COALESCE(next_check_at, created_at), id LIMIT 3",
            )
            .ok()?;
        let ids = statement.query_map([isoformat(Utc::now())], |r| r.get(0)).ok()?.collect::<Result<Vec<_>, _>>().ok()?;
        Some(ids)
    })
    .await
    .unwrap_or_default();
    let (mut checked, mut failed, mut python) = (0, 0, false);
    for watcher in due {
        match check(database, watcher).await {
            Some(Some(result)) => {
                checked += 1;
                if result.get("ok") != Some(&Value::Bool(true)) {
                    failed += 1;
                }
            }
            Some(None) => {}
            None => python = true,
        }
    }
    (checked, failed, python)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes() {
        assert!(matches!(parse(&Method::PATCH, "/api/watchers/3/enabled"), Some(Route::Enabled(3))));
        assert!(matches!(parse(&Method::DELETE, "/api/watchers/3"), Some(Route::Delete(3))));
        assert!(matches!(parse(&Method::POST, "/api/watchers"), Some(Route::Create)));
        assert!(matches!(parse(&Method::PUT, "/api/watchers/3"), Some(Route::Update(3))));
        assert!(matches!(parse(&Method::POST, "/api/watchers/3/check"), Some(Route::Check(3))));
        assert!(matches!(parse(&Method::POST, "/api/watchers/03/check"), None));
    }
}
