//! Înregistrările Monitor (etapa 8d), ca app/monitor.py și app/speech_activity.py: lista (cu
//! curățarea celor expirate), încărcarea de pe telefon (sesiune de administrator sau token
//! `Bearer` al dispozitivului), setările de înregistrare, reanaliza vorbirii, analiza vorbirii în
//! fundal (FFmpeg `silencedetect`) și conversia audio pentru redarea în browser (`browser=1`).
//!
//! Orice formă neobișnuită de cerere merge la Python, neschimbată.

use crate::files::{Files, User, blocking, error, find_user, isoformat, open, refresh, sha256_hex};
use axum::{
    Json,
    body::Body,
    extract::Request,
    http::{Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use chrono::{DateTime, Duration as Span, Utc};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde_json::{Map, Value, json};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
    time::Duration,
};

const RETENTION_HOURS: [i64; 5] = [24, 48, 72, 96, 120];
const SELECT: &str = "SELECT id, mode, camera_facing, file_name, started_at, ended_at, size_bytes, container,
                             speech_status, speech_events_json FROM monitor_recordings";

enum Route {
    List,
    Upload,
    Control,
    Reanalyze(i64),
}

fn parse(method: &Method, path: &str) -> Option<Route> {
    match (method.as_str(), path) {
        ("GET", "/api/monitor/recordings") => Some(Route::List),
        ("POST", "/api/monitor/recordings") => Some(Route::Upload),
        ("POST", "/api/monitor/recordings/control") => Some(Route::Control),
        ("POST", p) => {
            let rest = p.strip_prefix("/api/monitor/recordings/")?.strip_suffix("/speech/reanalyze")?;
            Some(Route::Reanalyze(crate::files::id(rest)?))
        }
        _ => None,
    }
}

// ------------------------------------------------------------------ FFmpeg

/// `shutil.which("ffmpeg")`.
pub(crate) fn ffmpeg() -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|dir| dir.join("ffmpeg")).find(|candidate| {
        std::fs::metadata(candidate).is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
    })
}

fn safe_name(name: &str) -> bool {
    !name.is_empty() && !name.contains(['/', '\0']) && !matches!(name, "." | "..")
}

fn uuid_hex() -> Option<String> {
    let mut bytes = [0u8; 16];
    std::io::Read::read_exact(&mut std::fs::File::open("/dev/urandom").ok()?, &mut bytes).ok()?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Some(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// `browser_audio_path()`: WebM/Opus pentru browsere, păstrat în `monitor-browser-audio/<id>.webm`.
pub(crate) async fn browser_audio(data: &Path, recording: i64, container: &str, source: &Path) -> Result<PathBuf, &'static str> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    if container == "webm" {
        return Ok(source.to_path_buf());
    }
    let ffmpeg = ffmpeg().ok_or("FFmpeg is not available on the server")?;
    let folder = data.join("monitor-browser-audio");
    let _ = std::fs::create_dir_all(&folder);
    let cached = folder.join(format!("{recording}.webm"));
    let mtime_ns = |meta: &std::fs::Metadata| meta.mtime() as i128 * 1_000_000_000 + meta.mtime_nsec() as i128;
    match (std::fs::metadata(&cached), std::fs::metadata(source)) {
        (Ok(cache), Ok(original)) if cache.is_file() && cache.len() > 0 && mtime_ns(&cache) >= mtime_ns(&original) => {
            return Ok(cached);
        }
        (Ok(cache), Err(_)) if cache.is_file() => {
            let _ = std::fs::remove_file(&cached);
        }
        _ => {}
    }
    let failed = "Recording could not be prepared for browser playback";
    let temporary = folder.join(format!(".{recording}.webm.{}.part", uuid_hex().ok_or(failed)?));
    let run = tokio::process::Command::new(&ffmpeg)
        .args(["-hide_banner", "-nostdin", "-loglevel", "error", "-threads", "1", "-y", "-i"])
        .arg(source)
        .args(["-map", "0:a:0", "-vn", "-af", "asetpts=PTS-STARTPTS,aresample=16000:async=1:first_pts=0"])
        .args(["-c:a", "libopus", "-b:a", "24k", "-vbr", "on", "-application", "audio", "-f", "webm"])
        .arg(&temporary)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .output();
    let ok = matches!(tokio::time::timeout(Duration::from_secs(180), run).await, Ok(Ok(out)) if out.status.success())
        && std::fs::metadata(&temporary).is_ok_and(|meta| meta.is_file() && meta.len() > 0);
    if !ok {
        let _ = std::fs::remove_file(&temporary);
        return Err(failed);
    }
    let _ = std::fs::set_permissions(&temporary, std::fs::Permissions::from_mode(0o600));
    std::fs::rename(&temporary, &cached).map_err(|_| failed)?;
    Ok(cached)
}

/// Numerele din `silence_(start|end):\s*(-?\d+(?:\.\d+)?)`.
fn silence_marks(text: &str) -> Vec<(bool, f64)> {
    let mut marks = Vec::new();
    for (at, _) in text.match_indices("silence_") {
        let rest = &text[at + 8..];
        let (start, rest) = if let Some(r) = rest.strip_prefix("start:") {
            (true, r)
        } else if let Some(r) = rest.strip_prefix("end:") {
            (false, r)
        } else {
            continue;
        };
        let rest = rest.trim_start_matches(char::is_whitespace);
        let bytes = rest.as_bytes();
        let mut end = usize::from(bytes.first() == Some(&b'-'));
        let digits = bytes[end..].iter().take_while(|b| b.is_ascii_digit()).count();
        if digits == 0 {
            continue;
        }
        end += digits;
        if bytes.get(end) == Some(&b'.') {
            let fraction = bytes[end + 1..].iter().take_while(|b| b.is_ascii_digit()).count();
            if fraction > 0 {
                end += 1 + fraction;
            }
        }
        if let Ok(value) = rest[..end].parse::<f64>() {
            marks.push((start, value));
        }
    }
    marks
}

/// `detect_speech_activity()` fără rularea FFmpeg: momentele (secunde) în care începe vorbirea.
fn speech_starts(stderr: &str, duration: f64) -> Vec<i64> {
    let duration = duration.max(0.0);
    let (mut silences, mut silence_start) = (Vec::new(), None);
    for (start, value) in silence_marks(stderr) {
        let timestamp = value.min(duration).max(0.0);
        if start {
            silence_start = Some(timestamp);
        } else if let Some(begin) = silence_start.take() {
            silences.push((begin, f64::max(begin, timestamp)));
        }
    }
    if let Some(begin) = silence_start {
        silences.push((begin, duration));
    }
    let (mut activity, mut cursor) = (Vec::new(), 0.0f64);
    for (begin, end) in silences {
        if begin > cursor {
            activity.push((cursor, begin));
        }
        cursor = cursor.max(end);
    }
    if duration > cursor {
        activity.push((cursor, duration));
    }
    let mut unique: Vec<i64> = Vec::new();
    for (begin, end) in activity {
        let startup = begin <= 0.05 && end <= 1.5;
        let shutdown = end >= duration - 0.05 && begin >= duration - 1.0;
        if end - begin < 0.25 || startup || shutdown {
            continue;
        }
        let safe = (begin.round_ties_even() as i64).min(duration.trunc() as i64).max(0);
        if unique.last() != Some(&safe) {
            unique.push(safe);
        }
        if unique.len() >= 300 {
            break;
        }
    }
    unique
}

async fn detect(path: &Path, duration: f64) -> (&'static str, Vec<i64>) {
    let Some(ffmpeg) = ffmpeg() else {
        return ("unavailable", Vec::new());
    };
    let run = tokio::process::Command::new(ffmpeg)
        .args(["-hide_banner", "-nostdin", "-threads", "1", "-i"])
        .arg(path)
        .args(["-vn", "-af"])
        .arg("asetpts=PTS-STARTPTS,aresample=16000:async=1:first_pts=0,highpass=f=120,lowpass=f=3800,silencedetect=noise=-38dB:d=0.35")
        .args(["-f", "null", "-"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .output();
    match tokio::time::timeout(Duration::from_secs(120), run).await {
        Ok(Ok(out)) if out.status.success() => ("complete", speech_starts(&String::from_utf8_lossy(&out.stderr), duration)),
        _ => ("failed", Vec::new()),
    }
}

struct Job {
    db: PathBuf,
    folder: PathBuf,
    recording: i64,
    file_name: String,
    duration: f64,
}

fn set_analysis(db: &Path, recording: i64, status: &str, events: &[i64]) {
    // `json.dumps(events)`: `[1, 5, 9]`.
    let text = format!("[{}]", events.iter().map(i64::to_string).collect::<Vec<_>>().join(", "));
    if let Ok(db) = open(db, true) {
        let _ = db.execute(
            "UPDATE monitor_recordings SET speech_status = ?1, speech_events_json = ?2 WHERE id = ?3",
            params![status, text, recording],
        );
    }
}

/// `run_speech_analysis_worker()`: o singură analiză odată, în ordinea cererilor.
fn queue() -> &'static tokio::sync::mpsc::UnboundedSender<Job> {
    static QUEUE: OnceLock<tokio::sync::mpsc::UnboundedSender<Job>> = OnceLock::new();
    QUEUE.get_or_init(|| {
        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel::<Job>();
        tokio::spawn(async move {
            while let Some(job) = receiver.recv().await {
                let db = job.db.clone();
                let claimed = blocking(move || {
                    let db = open(&db, true).ok()?;
                    db.execute(
                        "UPDATE monitor_recordings SET speech_status = 'processing'
                         WHERE id = ?1 AND speech_status IN ('pending', 'unavailable')",
                        [job.recording],
                    )
                    .ok()
                })
                .await;
                match claimed {
                    Some(0) => continue,
                    Some(_) => {}
                    None => {
                        set_analysis(&job.db, job.recording, "failed", &[]);
                        continue;
                    }
                }
                let path = job.folder.join(&job.file_name);
                let data = job.folder.parent().map(Path::to_owned).filter(|data| crate::speech::installed(data));
                // Cu whisper.cpp instalat contează doar vocea umană; altfel, orice sunet mai tare.
                let (status, events, voices) = match data {
                    Some(data) => match crate::speech::detect(&data, &path, job.duration).await {
                        Some(voices) => {
                            let mut starts: Vec<i64> = voices.iter().map(|(start, _)| *start as i64).collect();
                            starts.dedup();
                            ("complete", starts, Some(voices))
                        }
                        None => ("failed", Vec::new(), None),
                    },
                    None => {
                        let (status, events) = detect(&path, job.duration).await;
                        (status, events, None)
                    }
                };
                let db = job.db.clone();
                let _ = blocking(move || {
                    if let Some(voices) = voices {
                        if let Err(problem) = crate::speech::save(&db, job.recording, &voices) {
                            eprintln!("{} speech: {problem}", Utc::now());
                        }
                    }
                    set_analysis(&db, job.recording, status, &events);
                    Some(())
                })
                .await;
            }
        });
        sender
    })
}

/// `datetime.fromisoformat()` pentru formele scrise de server; `(cu fus orar, microsecunde)`.
fn parse_time(text: &str) -> Option<(bool, i64)> {
    if let Ok(time) = DateTime::parse_from_rfc3339(text) {
        return Some((true, time.timestamp_micros()));
    }
    ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d %H:%M:%S%.f", "%Y-%m-%dT%H:%M:%S", "%Y-%m-%d %H:%M:%S"]
        .iter()
        .find_map(|format| chrono::NaiveDateTime::parse_from_str(text, format).ok())
        .map(|time| (false, time.and_utc().timestamp_micros()))
}

struct Recording {
    id: i64,
    mode: String,
    camera: Option<String>,
    file_name: String,
    started: String,
    ended: String,
    size: i64,
    container: String,
    status: String,
    events: Option<String>,
}

fn row(r: &rusqlite::Row) -> rusqlite::Result<Recording> {
    Ok(Recording {
        id: r.get(0)?,
        mode: r.get(1)?,
        camera: r.get(2)?,
        file_name: r.get(3)?,
        started: r.get(4)?,
        ended: r.get(5)?,
        size: r.get(6)?,
        container: r.get(7)?,
        status: r.get(8)?,
        events: r.get(9)?,
    })
}

fn find(db: &Connection, recording: i64) -> rusqlite::Result<Option<Recording>> {
    db.query_row(&format!("{SELECT} WHERE id = ?1"), [recording], row).optional()
}

/// `serialize_recording()`.
fn serialize(recording: &Recording) -> Value {
    let events = match recording.events.as_deref().map(serde_json::from_str::<Value>) {
        Some(Ok(Value::Array(items))) => Value::Array(items),
        _ => json!([]),
    };
    json!({
        "id": recording.id,
        "mode": recording.mode,
        "camera_facing": recording.camera,
        "container": recording.container,
        "speech_status": recording.status,
        "speech_events": events,
        "started_at": recording.started,
        "ended_at": recording.ended,
        "size_bytes": recording.size,
        "play_url": format!("/api/monitor/recordings/{}", recording.id),
    })
}

/// `schedule_speech_analysis()`: pune înregistrarea în coada de analiză (sau o marchează eșuată).
fn schedule(files: &Files, db: &Connection, recording: &Recording) {
    if !matches!(recording.status.as_str(), "pending" | "unavailable") {
        return;
    }
    if recording.status == "unavailable" && ffmpeg().is_none() {
        return;
    }
    let (Some(data), Some((aware_a, start)), Some((aware_b, end))) =
        (files.uploads.parent(), parse_time(&recording.started), parse_time(&recording.ended))
    else {
        let _ = db.execute(
            "UPDATE monitor_recordings SET speech_status = 'failed', speech_events_json = '[]' WHERE id = ?1",
            [recording.id],
        );
        return;
    };
    if aware_a != aware_b {
        let _ = db.execute(
            "UPDATE monitor_recordings SET speech_status = 'failed', speech_events_json = '[]' WHERE id = ?1",
            [recording.id],
        );
        return;
    }
    let _ = queue().send(Job {
        db: files.db.clone(),
        folder: data.join("monitor-recordings"),
        recording: recording.id,
        file_name: recording.file_name.clone(),
        duration: ((end - start) as f64 / 1e6).max(0.0),
    });
}

/// `delete_expired_monitor_recordings()` în tranzacția dată; fișierele se șterg după commit.
fn expire(db: &Connection, retention_hours: i64) -> rusqlite::Result<Vec<(i64, String)>> {
    let cutoff = isoformat(Utc::now() - Span::hours(retention_hours));
    let expired = db
        .prepare("SELECT id, file_name FROM monitor_recordings WHERE ended_at < ?1")?
        .query_map([&cutoff], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (recording, _) in &expired {
        crate::speech::forget(db, *recording);
        db.execute("DELETE FROM monitor_recordings WHERE id = ?1", [recording])?;
    }
    Ok(expired)
}

fn remove_files(data: &Path, expired: &[(i64, String)]) {
    for (recording, file_name) in expired {
        if safe_name(file_name) {
            let _ = std::fs::remove_file(data.join("monitor-recordings").join(file_name));
        }
        let _ = std::fs::remove_file(data.join("monitor-browser-audio").join(format!("{recording}.webm")));
    }
}

fn retention(db: &Connection) -> rusqlite::Result<Option<i64>> {
    db.query_row("SELECT retention_hours FROM monitor_recording_settings WHERE id = 1", [], |r| r.get(0)).optional()
}

/// `prune_monitor_recordings()`; `None`: setările lipsesc (Python dă 500), răspunde Python.
fn prune(files: &Files, db: &mut Connection, hours: Option<i64>) -> Option<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate).ok()?;
    let hours = match hours {
        Some(hours) => hours,
        None => retention(&tx).ok()??,
    };
    let expired = expire(&tx, hours).ok()?;
    tx.commit().ok()?;
    remove_files(files.uploads.parent()?, &expired);
    Some(())
}

fn list(files: &Files) -> Option<Response> {
    let mut db = open(&files.db, true).ok()?;
    prune(files, &mut db, None)?;
    let recordings = db
        .prepare(&format!("{SELECT} ORDER BY ended_at DESC, id DESC"))
        .ok()?
        .query_map([], row)
        .ok()?
        .collect::<rusqlite::Result<Vec<_>>>()
        .ok()?;
    for recording in &recordings {
        schedule(files, &db, recording);
    }
    let mut listed: Vec<Value> = recordings.iter().map(serialize).collect();
    if files.uploads.parent().is_some_and(crate::speech::installed) {
        let mut texts = crate::speech::all(&db);
        for (recording, shown) in recordings.iter().zip(&mut listed) {
            if let Some((status, voices)) = texts.remove(&recording.id) {
                shown["transcript_status"] = json!(status);
                shown["voices"] = voices;
            }
        }
    }
    Some(
        Json(json!({
            "count": recordings.len(),
            "size_bytes": recordings.iter().map(|r| r.size).sum::<i64>(),
            "recordings": listed,
        }))
        .into_response(),
    )
}

/// Text din mulțimea dată: `Some(Some)`; altceva comparabil: `Some(None)` (400);
/// listă sau obiect: `None` (TypeError în Python), răspunde Python.
fn choice<'a>(value: Option<&'a Value>, allowed: &[&str]) -> Option<Option<&'a str>> {
    match value {
        Some(Value::Array(_) | Value::Object(_)) => None,
        Some(Value::String(text)) if allowed.contains(&text.as_str()) => Some(Some(text.as_str())),
        _ => Some(None),
    }
}

fn control(files: &Files, payload: &Map<String, Value>) -> Option<Response> {
    let bad = |message: &str| Some(error(StatusCode::BAD_REQUEST, message));
    let Some(mode) = (match choice(payload.get("mode"), &["off", "audio", "video"]) {
        Some(found) => found,
        None => return Some(crate::fallback::server_error()),
    }) else {
        return bad("Invalid recording mode");
    };
    let hours = match payload.get("retention_hours") {
        Some(Value::Number(n)) if n.is_i64() && RETENTION_HOURS.contains(&n.as_i64()?) => n.as_i64()?,
        _ => return bad("Invalid recording retention"),
    };
    let Some(camera) = (match choice(payload.get("camera_facing"), &["environment", "user"]) {
        Some(found) => found,
        None => return Some(crate::fallback::server_error()),
    }) else {
        return bad("Invalid camera selection");
    };
    let mut db = open(&files.db, true).ok()?;
    db.pragma_update(None, "foreign_keys", true).ok()?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate).ok()?;
    let cutoff = isoformat(Utc::now() - Span::seconds(30));
    tx.execute("DELETE FROM monitor_sources WHERE last_seen_at < ?1", [&cutoff]).ok()?;
    let source = tx
        .query_row(
            "SELECT monitor_sources.source_id, monitor_sources.desired_state, monitor_sources.actual_state,
                    monitor_sources.camera_facing
             FROM monitor_sources JOIN users ON users.id = monitor_sources.user_id
             ORDER BY monitor_sources.created_at DESC LIMIT 1",
            [],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?)),
        )
        .optional()
        .ok()?;
    let Some((source_id, desired, actual, source_camera)) = source else {
        tx.execute("DELETE FROM monitor_sessions", []).ok()?;
        tx.commit().ok()?;
        return Some(error(StatusCode::NOT_FOUND, "No armed source available"));
    };
    if mode != "off" && (desired == "live" || matches!(actual.as_str(), "starting" | "live")) {
        tx.commit().ok()?;
        return Some(error(StatusCode::CONFLICT, "Stop the live stream before recording"));
    }
    // `set_monitor_source_desired_state("armed")`.
    tx.execute(
        "UPDATE monitor_sources SET desired_state = 'armed', camera_facing = ?1, speaker_only = 0 WHERE source_id = ?2",
        params![source_camera, source_id],
    )
    .ok()?;
    tx.execute("DELETE FROM monitor_sessions", []).ok()?;
    let changed = tx
        .execute(
            "UPDATE monitor_recording_settings SET desired_mode = ?1, retention_hours = ?2, camera_facing = ?3,
             updated_at = ?4 WHERE id = 1",
            params![mode, hours, camera, isoformat(Utc::now())],
        )
        .ok()?;
    if changed == 0 {
        return None;
    }
    let settings = tx
        .query_row(
            "SELECT desired_mode, actual_mode, retention_hours, camera_facing FROM monitor_recording_settings WHERE id = 1",
            [],
            |r| {
                Ok(json!({
                    "desired_mode": r.get::<_, Option<String>>(0)?,
                    "actual_mode": r.get::<_, Option<String>>(1)?,
                    "retention_hours": r.get::<_, Option<i64>>(2)?,
                    "camera_facing": r.get::<_, Option<String>>(3)?,
                }))
            },
        )
        .ok()?;
    let expired = expire(&tx, hours).ok()?;
    tx.commit().ok()?;
    remove_files(files.uploads.parent()?, &expired);
    Some(Json(settings).into_response())
}

fn reanalyze(files: &Files, recording: i64) -> Option<Response> {
    if ffmpeg().is_none() {
        return Some(error(StatusCode::SERVICE_UNAVAILABLE, "FFmpeg is not available on the server"));
    }
    let db = open(&files.db, true).ok()?;
    let Some(found) = find(&db, recording).ok()? else {
        return Some(error(StatusCode::NOT_FOUND, "Recording not found"));
    };
    let path = files.uploads.parent()?.join("monitor-recordings").join(&found.file_name);
    if found.file_name.is_empty() || !path.is_file() {
        return Some(error(StatusCode::NOT_FOUND, "Recording file not found"));
    }
    db.execute(
        "UPDATE monitor_recordings SET speech_status = 'pending', speech_events_json = '[]' WHERE id = ?1",
        [recording],
    )
    .ok()?;
    crate::speech::forget(&db, recording);
    if let Some(found) = find(&db, recording).ok()? {
        schedule(files, &db, &found);
    }
    Some((StatusCode::ACCEPTED, Json(json!({"recording_id": recording, "speech_status": "pending"}))).into_response())
}

// ------------------------------------------------------------------ încărcare

/// `int(text)` urmat de `datetime.fromtimestamp(ms / 1000, timezone.utc)`; `None`: formă
/// neobișnuită, răspunde Python.
fn timestamp(value: Option<&String>) -> Option<Result<DateTime<Utc>, ()>> {
    use chrono::Datelike;
    // `int(value)` și `datetime.fromtimestamp(ms / 1000, timezone.utc)` (anii 1–9999).
    let Ok(milliseconds) = crate::multipart::python_int(value.map(String::as_str)) else {
        return Some(Err(()));
    };
    Some(match DateTime::from_timestamp_millis(milliseconds) {
        Some(time) if (1..=9999).contains(&time.year()) => Ok(time),
        _ => Err(()),
    })
}

/// Datele încărcării, după ce corpul a fost scris pe disc; `None`: răspunde Python (nimic scris).
fn store(files: &Files, user_id: i64, spooled: &Path, boundary: &[u8], length: u64) -> Option<Response> {
    use std::io::{Read, Seek, SeekFrom, Write as _};
    let bad = |message: &str| Some(error(StatusCode::BAD_REQUEST, message));
    let (fields, file) = crate::files::parse_form(spooled, boundary, length, &[], "recording")?;
    let Some((_, start, end)) = file else {
        return bad("Missing recording file");
    };
    let mode = fields.get("mode").map(String::as_str);
    let mut camera = fields.get("camera_facing").map(String::as_str).filter(|c| !c.is_empty());
    let container = fields.get("container").map_or("mp4", String::as_str);
    let Some(mode) = mode.filter(|m| matches!(*m, "audio" | "video")) else {
        return bad("Invalid recording mode");
    };
    if !matches!(container, "mp4" | "webm") {
        return bad("Invalid recording container");
    }
    if mode == "video" && !matches!(camera, Some("environment" | "user")) {
        return bad("Invalid camera selection");
    }
    if mode == "audio" {
        camera = None;
    }
    let Ok(started) = timestamp(fields.get("started_at_ms"))? else {
        return bad("Invalid recording start");
    };
    let Ok(ended) = timestamp(fields.get("ended_at_ms"))? else {
        return bad("Invalid recording end");
    };
    let span = (ended - started).num_microseconds()?;
    if !(0..=15 * 60 * 1_000_000).contains(&span) {
        return bad("Invalid recording duration");
    }
    let extension = match (container, mode) {
        ("webm", _) => ".webm",
        (_, "audio") => ".m4a",
        _ => ".mp4",
    };
    let data = files.uploads.parent()?;
    let folder = data.join("monitor-recordings");
    if !folder.is_dir() {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(&folder).ok()?;
        let _ = std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700));
    }
    let file_name = format!("{}-{}{extension}", started.format("%Y%m%dT%H%M%SZ"), uuid_hex()?);
    let (final_path, temporary) = (folder.join(&file_name), folder.join(format!(".{file_name}.part")));
    let failed = || {
        let _ = std::fs::remove_file(folder.join(format!(".{file_name}.part")));
        let _ = std::fs::remove_file(folder.join(&file_name));
        Some(error(StatusCode::INTERNAL_SERVER_ERROR, "Recording could not be stored"))
    };
    let copied = (|| -> std::io::Result<u64> {
        let mut input = std::fs::File::open(spooled)?;
        input.seek(SeekFrom::Start(start))?;
        let mut output = std::fs::File::create(&temporary)?;
        let copied = std::io::copy(&mut input.take(end - start), &mut output)?;
        output.flush()?;
        Ok(copied)
    })();
    let size = match copied {
        Ok(size) => size,
        Err(_) => return failed(),
    };
    if size == 0 {
        let _ = std::fs::remove_file(&temporary);
        return bad("Recording is empty");
    }
    if std::fs::rename(&temporary, &final_path).is_err() {
        return failed();
    }
    let mut db = open(&files.db, true).ok()?;
    let inserted = db.execute(
        "INSERT INTO monitor_recordings (user_id, mode, camera_facing, file_name, started_at, ended_at, size_bytes,
                                         container, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![user_id, mode, camera, file_name, isoformat(started), isoformat(ended), size as i64, container,
                isoformat(Utc::now())],
    );
    if inserted.is_err() {
        let _ = std::fs::remove_file(&final_path);
        return Some(error(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error"));
    }
    let recording = find(&db, db.last_insert_rowid()).ok()??;
    schedule(files, &db, &recording);
    let reply = serialize(&recording);
    let _ = prune(files, &mut db, None);
    Some((StatusCode::CREATED, Json(reply)).into_response())
}

/// `find_monitor_device_by_token_hash()`: dispozitivul unui administrator activ, cu `last_seen_at`.
fn device_user(files: &Files, token: &str) -> Option<Option<i64>> {
    let db = open(&files.db, true).ok()?;
    let device = db
        .query_row(
            "SELECT monitor_devices.id, monitor_devices.user_id, users.role, users.is_active
             FROM monitor_devices JOIN users ON users.id = monitor_devices.user_id
             WHERE monitor_devices.token_hash = ?1 AND monitor_devices.revoked_at IS NULL",
            [sha256_hex(token)],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?, r.get::<_, bool>(3)?)),
        )
        .optional()
        .ok()?;
    let Some((device, user, role, active)) = device else {
        return Some(None);
    };
    if !active || role != "admin" {
        return Some(None);
    }
    db.execute("UPDATE monitor_devices SET last_seen_at = ?1 WHERE id = ?2", params![isoformat(Utc::now()), device])
        .ok()?;
    Some(Some(user))
}

async fn upload(files: Arc<Files>, req: Request, user_id: i64) -> Result<Response, Request> {
    let headers = req.headers();
    let Some(boundary) = crate::files::multipart_boundary(headers) else {
        return Err(req);
    };
    let chunked = headers
        .get(header::TRANSFER_ENCODING)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("chunked"))
        && !headers.contains_key(header::CONTENT_LENGTH);
    let length = match headers.get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()?.parse::<u64>().ok()) {
        Some(length) if length <= crate::files::UPLOAD_LIMIT && !headers.contains_key(header::TRANSFER_ENCODING) => Some(length),
        // Aplicația Android trimite înregistrările „chunked”, fără lungime (etapa 8g).
        None if chunked => None,
        _ => return Err(req),
    };
    let Some(data) = files.uploads.parent().map(Path::to_path_buf) else {
        return Err(req);
    };
    let runtime = data.join("runtime");
    let Some(name) = uuid_hex() else {
        return Err(req);
    };
    if std::fs::create_dir_all(&runtime).is_err() {
        return Err(req);
    }
    let spooled = crate::files::Spooled(runtime.join(format!("rust-recording-{name}")));
    let (parts, body) = req.into_parts();
    let length = match length {
        Some(length) => match crate::files::spool(body, &spooled.0, length).await {
            Some(true) => length,
            Some(false) => return Ok(error(StatusCode::BAD_REQUEST, "Bad Request")),
            None => return Ok(error(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error")),
        },
        None => match crate::files::spool_unknown(body, &spooled.0, crate::files::UPLOAD_LIMIT).await {
            Some(Some(length)) => length,
            Some(None) => return Ok(error(StatusCode::PAYLOAD_TOO_LARGE, "Request Entity Too Large")),
            None => return Ok(error(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error")),
        },
    };
    let (worker, path) = (files.clone(), spooled.0.clone());
    let reply = blocking(move || store(&worker, user_id, &path, &boundary, length)).await;
    match reply {
        Some(response) => Ok(response),
        None => {
            let Ok(handle) = tokio::fs::File::open(&spooled.0).await else {
                return Ok(error(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error"));
            };
            drop(spooled);
            let body = Body::from_stream(tokio_util::io::ReaderStream::with_capacity(handle, 256 * 1024));
            Err(Request::from_parts(parts, body))
        }
    }
}

/// `Err(req)`: cererea merge la Python, neschimbată.
pub async fn handle(files: Arc<Files>, req: Request) -> Result<Response, Request> {
    let Some(route) = parse(req.method(), req.uri().path()) else {
        return Err(req);
    };
    let now = Utc::now();
    let session = files.web.session(req.headers(), now);
    let user: Option<User> = match &session {
        Some(session) => {
            let (db, user_id) = (files.db.clone(), session.user_id);
            match blocking(move || find_user(&open(&db, false).ok()?, user_id)).await {
                Some(Some(user)) if user.active => Some(user),
                // Utilizator șters sau dezactivat: Python golește sesiunea.
                _ => return Err(req),
            }
        }
        None => None,
    };
    let admin = user.as_ref().is_some_and(|u| u.role == "admin");
    let mut response = match route {
        Route::Upload if admin => upload(files.clone(), req, user.as_ref().map_or(0, |u| u.id)).await?,
        Route::Upload => {
            let token = req
                .headers()
                .get(header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.strip_prefix("Bearer "))
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty());
            let device = match token {
                Some(token) => {
                    let worker = files.clone();
                    match blocking(move || device_user(&worker, &token)).await {
                        Some(device) => device,
                        None => return Err(req),
                    }
                }
                None => None,
            };
            let mut response = match device {
                Some(user_id) => upload(files.clone(), req, user_id).await?,
                None => error(StatusCode::UNAUTHORIZED, "Monitor device authentication required"),
            };
            // Flask a citit sesiunea: `Vary: Cookie`; sesiunea unui membru se reînnoiește.
            response.headers_mut().insert(header::VARY, axum::http::HeaderValue::from_static("Cookie"));
            if let Some(session) = &session {
                refresh(&files, session, now, &mut response);
            }
            return Ok(response);
        }
        _ if !admin => return Err(req),
        Route::Control => {
            let (parts, body) = crate::auth::buffer(req).await?;
            let Some(payload) = crate::auth::json_object(&parts.headers, &body) else {
                return Err(Request::from_parts(parts, Body::from(body)));
            };
            let worker = files.clone();
            match blocking(move || control(&worker, &payload)).await {
                Some(response) => response,
                None => return Err(Request::from_parts(parts, Body::from(body))),
            }
        }
        Route::List | Route::Reanalyze(_) => {
            let worker = files.clone();
            let result = blocking(move || match route {
                Route::List => list(&worker),
                Route::Reanalyze(recording) => reanalyze(&worker, recording),
                _ => None,
            })
            .await;
            match result {
                Some(response) => response,
                None => return Err(req),
            }
        }
    };
    if let Some(session) = &session {
        refresh(&files, session, now, &mut response);
    }
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speech_parsing_matches_python() {
        let stderr = "[silencedetect] silence_start: 0\n[silencedetect] silence_end: 2.5 | silence_duration: 2.5\n\
                      silence_start: 4.5\nsilence_end: 7 | silence_duration: 2.5\nsilence_start: 9.6\n";
        assert_eq!(speech_starts(stderr, 10.0), vec![2, 7]);
        assert_eq!(speech_starts("", 10.0), vec![0]);
        assert_eq!(speech_starts("silence_start: -0.01\nsilence_end: 1.5\n", 1.6), Vec::<i64>::new());
        assert_eq!(silence_marks("silence_start:-1.5x silence_end: 3. silence_end: abc"), vec![(true, -1.5), (false, 3.0)]);
        assert!(matches!(parse(&Method::POST, "/api/monitor/recordings/12/speech/reanalyze"), Some(Route::Reanalyze(12))));
        assert!(parse(&Method::POST, "/api/monitor/recordings/01/speech/reanalyze").is_none());
        assert!(matches!(parse_time("2026-12-20T16:04:12.433961+00:00"), Some((true, _))));
        assert!(matches!(parse_time("2026-12-20T16:04:12"), Some((false, _))));
        assert_eq!(timestamp(Some(&"1734700000123".to_string())).unwrap().unwrap().timestamp_millis(), 1734700000123);
        assert_eq!(timestamp(Some(&" 1".to_string())).unwrap().unwrap().timestamp_millis(), 1);
        assert!(timestamp(Some(&"253402300800000".to_string())).unwrap().is_err());
        assert!(timestamp(None).unwrap().is_err());
    }
}
