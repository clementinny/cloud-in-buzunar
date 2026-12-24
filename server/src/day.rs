//! Everything that happened in one day, for the Day page: `GET /api/day?from=<s>&to=<s>`, in Unix
//! seconds, so that the browser decides where a day begins. Administrators only.
//!
//! Recordings with the voices in them, the phone being touched, alerts, and the photos taken by
//! this administrator that day. The page plays the recording from any of these moments.

use crate::{
    albums,
    files::{Files, blocking, error, find_user, isoformat, open, query_param, refresh},
    screen,
};
use axum::{
    Json,
    extract::Request,
    http::{HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use chrono::{DateTime, NaiveDateTime, TimeZone as _, Utc};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::sync::Arc;

const PATH: &str = "/api/day";
/// A day has at most 25 hours; the rest is for clocks that disagree a little.
const LONGEST: i64 = 26 * 3600;
const MAX_ALERTS: i64 = 2000;

fn seconds(text: &str) -> Option<f64> {
    Some(DateTime::parse_from_rfc3339(text).ok()?.timestamp_millis() as f64 / 1000.0)
}

fn time(at: i64) -> Option<String> {
    DateTime::from_timestamp(at, 0).map(isoformat)
}

/// Those that overlap the day, even if they began the evening before.
fn recordings(db: &Connection, from: &str, to: &str) -> rusqlite::Result<Vec<Value>> {
    // The table of the transcripts exists only once the speech tools were installed.
    let spoken = db
        .query_row("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'monitor_transcripts'", [], |_| Ok(()))
        .optional()?
        .is_some();
    let voices = if spoken { "(SELECT voices_json FROM monitor_transcripts WHERE recording_id = monitor_recordings.id)" } else { "NULL" };
    let mut statement = db.prepare(&format!(
        "SELECT id, mode, started_at, ended_at, {voices} FROM monitor_recordings
         WHERE ended_at > ?1 AND started_at < ?2 ORDER BY started_at, id"
    ))?;
    let rows = statement.query_map(params![from, to], |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, Option<String>>(4)?))
    })?;
    let mut found = Vec::new();
    for row in rows {
        let (id, mode, started, ended, said) = row?;
        let (Some(start), Some(end)) = (seconds(&started), seconds(&ended)) else { continue };
        let said: Vec<Value> = said.and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default();
        let voices: Vec<Value> = said
            .iter()
            .filter_map(|voice| Some(json!({"start": voice["start"].as_f64()?, "end": voice["end"].as_f64()?, "text": voice["text"]})))
            .collect();
        found.push(json!({"id": id, "mode": mode, "start": start, "end": end, "play_url": format!("/api/monitor/recordings/{id}"), "voices": voices}));
    }
    Ok(found)
}

/// The voice alert is left out: the voices themselves are shown.
fn alerts(files: &Files, db: &Connection, from: &str, to: &str) -> rusqlite::Result<Vec<Value>> {
    let mut statement = db.prepare(
        "SELECT id, alert_key, category, severity, title, message, event_type, created_at FROM system_alert_events
         WHERE created_at >= ?1 AND created_at < ?2 AND event_type <> 'test' AND category <> 'voice' ORDER BY created_at, id LIMIT ?3",
    )?;
    let rows = statement.query_map(params![from, to, MAX_ALERTS], |r| {
        let (id, key, created): (i64, String, String) = (r.get(0)?, r.get(1)?, r.get(7)?);
        let touched = key.starts_with("device:") && (key.ends_with(":screen") || key.ends_with(":movement"));
        Ok(json!({
            "id": id, "key": key, "category": r.get::<_, String>(2)?, "severity": r.get::<_, String>(3)?, "title": r.get::<_, String>(4)?,
            "message": r.get::<_, String>(5)?, "type": r.get::<_, String>(6)?, "at": seconds(&created),
            "touched": touched, "photo": touched && screen::has_photo(files, id),
        }))
    })?;
    rows.collect()
}

fn photos(files: &Files, user: i64, from: i64, to: i64) -> Vec<Value> {
    let mut found: Vec<(i64, Value)> = albums::library(files, user)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|photo| {
            // The camera's clock is the local one. Without a time of day there is no place on the bar.
            let at = match photo.taken.as_deref().map(|t| NaiveDateTime::parse_from_str(t, "%Y-%m-%dT%H:%M:%S")) {
                Some(Ok(taken)) => chrono::Local.from_local_datetime(&taken).earliest()?.timestamp(),
                Some(Err(_)) => return None,
                None => photo.modified,
            };
            (from..to).contains(&at).then(|| (at, json!({"path": photo.path, "film": photo.video(), "modified_at": photo.modified, "at": at})))
        })
        .collect();
    found.sort_by_key(|(at, _)| *at);
    found.into_iter().map(|(_, value)| value).collect()
}

/// The oldest thing still kept, for the calendar of the page.
fn first(db: &Connection) -> Option<f64> {
    ["SELECT min(started_at) FROM monitor_recordings", "SELECT min(created_at) FROM system_alert_events"]
        .iter()
        .filter_map(|sql| seconds(&db.query_row(sql, [], |r| r.get::<_, Option<String>>(0)).ok()??))
        .reduce(f64::min)
}

pub(crate) fn day(files: &Files, user: i64, from: i64, to: i64) -> Option<Value> {
    let db = open(&files.db, false).ok()?;
    let (start, end) = (time(from)?, time(to)?);
    let log = |problem: &rusqlite::Error| eprintln!("day: {problem}");
    Some(json!({
        "recordings": recordings(&db, &start, &end).inspect_err(log).ok()?,
        "alerts": alerts(files, &db, &start, &end).inspect_err(log).ok()?,
        "photos": photos(files, user, from, to),
        "first": first(&db),
    }))
}

pub async fn handle(files: Arc<Files>, req: Request) -> Result<Response, Request> {
    if req.uri().path() != PATH || req.method() != Method::GET {
        return Err(req);
    }
    let now = Utc::now();
    let Some(session) = files.web.session(req.headers(), now) else {
        return Ok(error(StatusCode::UNAUTHORIZED, "Authentication required"));
    };
    let span = {
        let number = |name| query_param(req.uri().query(), name).flatten().and_then(|text| text.parse::<i64>().ok());
        number("from").zip(number("to")).filter(|(from, to)| *from > 0 && from < to && to - from <= LONGEST)
    };
    let (worker, user_id) = (files.clone(), session.user_id);
    let answer = blocking(move || {
        let user = find_user(&*open(&worker.db, false).ok()?, user_id)?.filter(|u| u.active);
        Some(match (user, span) {
            (None, _) => error(StatusCode::UNAUTHORIZED, "Authentication required"),
            (Some(user), _) if user.role != "admin" => error(StatusCode::FORBIDDEN, "Administrator access required"),
            (_, None) => error(StatusCode::BAD_REQUEST, "Invalid day"),
            (_, Some((from, to))) => Json(day(&worker, user_id, from, to)?).into_response(),
        })
    })
    .await;
    let mut response = answer.unwrap_or_else(|| error(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error"));
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    refresh(&files, &session, now, &mut response);
    Ok(response)
}
