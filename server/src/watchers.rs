//! Verificările web (etapa 7b): lista, activarea/dezactivarea și ștergerea, ca app/web_watchers.py.
//!
//! Crearea și editarea (validează adresa prin DNS) și verificarea unei pagini (descărcare și
//! text vizibil prin `html.parser`) rămân în Python: hash-ul textului trebuie să rămână identic,
//! altfel ar apărea alerte false „pagină modificată”. Agentul Rust pornește verificarea Python
//! doar când o urmărire chiar e scadentă (`due_watchers`).

use crate::files::{Files, blocking, error, find_user, id, isoformat, open, refresh};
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
}

fn parse(method: &Method, path: &str) -> Option<Route> {
    match method.as_str() {
        "GET" if path == "/api/watchers" => Some(Route::List),
        "PATCH" => Some(Route::Enabled(id(path.strip_prefix("/api/watchers/")?.strip_suffix("/enabled")?)?)),
        "DELETE" => Some(Route::Delete(id(path.strip_prefix("/api/watchers/")?)?)),
        _ => None,
    }
}

fn answer(database: &Path, route: Route, payload: Option<&serde_json::Map<String, Value>>) -> Option<Response> {
    match route {
        Route::List => {
            let db = open(database, false).ok()?;
            let mut statement =
                db.prepare(&format!("SELECT {COLUMNS} FROM web_watchers ORDER BY created_at DESC, id DESC")).ok()?;
            let watchers = statement.query_map([], serialize).ok()?.collect::<Result<Vec<_>, _>>().ok()?;
            Some(Json(json!({"watchers": watchers})).into_response())
        }
        Route::Enabled(watcher) => {
            let Some(Value::Bool(enabled)) = payload?.get("enabled") else {
                return Some(error(StatusCode::BAD_REQUEST, "Starea urmăririi este invalidă."));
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
                return Some(error(StatusCode::NOT_FOUND, "Urmărirea nu există."));
            }
            Some(Json(find(&db, watcher)??).into_response())
        }
        Route::Delete(watcher) => {
            let db = open(database, true).ok()?;
            if db.execute("DELETE FROM web_watchers WHERE id = ?1", [watcher]).ok()? != 1 {
                return Some(error(StatusCode::NOT_FOUND, "Urmărirea nu există."));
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
    let admin = blocking(move || find_user(&open(&db, false).ok()?, user_id)?).await;
    if !admin.is_some_and(|user| user.active && user.role == "admin") {
        return Err(req);
    }
    let (parts, body) = crate::auth::buffer(req).await?;
    let payload = crate::auth::json_object(&parts.headers, &body);
    if matches!(route, Route::Enabled(_)) && payload.is_none() {
        return Err(Request::from_parts(parts, Body::from(body)));
    }
    let database = files.db.clone();
    let Some(mut response) = blocking(move || answer(&database, route, payload.as_ref())).await else {
        return Err(Request::from_parts(parts, Body::from(body)));
    };
    refresh(&files, &session, now, &mut response);
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes() {
        assert!(matches!(parse(&Method::PATCH, "/api/watchers/3/enabled"), Some(Route::Enabled(3))));
        assert!(matches!(parse(&Method::DELETE, "/api/watchers/3"), Some(Route::Delete(3))));
        assert!(matches!(parse(&Method::POST, "/api/watchers"), None));
        assert!(matches!(parse(&Method::PUT, "/api/watchers/3"), None));
        assert!(matches!(parse(&Method::POST, "/api/watchers/3/check"), None));
    }
}
