//! The room, measured by the sensor node (a Thingy:53, see `firmware/thingy53`).
//!
//!   `POST /api/monitor/node`            packets of the node, from the phone that hears it (device token)
//!   `GET  /api/room?from=<s>&to=<s>`    the last reading and the history, administrators only
//!   `POST /api/room/calibration`        `{"celsius": 22.5}`: what a real thermometer shows now
//!   `POST /api/room/alerts`             `{"light": false, ...}`: which alerts are wanted
//!   `POST /api/room/drawer`             `{"learn": "closed"|"open", "name"?: "Headphones"}` or
//!                                       `{"forget": true}`: an object with a magnet, or a drawer, to guard
//!
//!   `GET  /api/room/wave?id=<shake>`    the recorded wave of a vibration
//!
//! The node reports only what it felt: a jump of the light, of the magnetic field, a movement. What
//! that means and whether it is worth an alert is decided here, so it can change without writing
//! new firmware. The phone of the owner keeps quiet about all of it on the home Wi-Fi.
//!
//! The phone passes the packets on as they came, so a new kind of packet needs no new app.
//! One row is kept for each minute, and after a month one for each quarter of an hour.

use crate::files::{Files, blocking, error, find_user, isoformat, open, query_param, refresh};
use axum::{
    Json,
    extract::Request,
    http::{HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value, json};
use std::{path::Path, sync::Arc, time::Duration};

const PATH: &str = "/api/room";
const CALIBRATION: &str = "/api/room/calibration";
const ALERTS: &str = "/api/room/alerts";
const DRAWER: &str = "/api/room/drawer";
const WAVE: &str = "/api/room/wave";
/// Characteristics `7b0c0002-…`, `7b0c0003-…` and `7b0c0004-…` of the node.
const READING: u64 = 2;
const EVENT: u64 = 3;
const CONFIRM: u64 = 4;
const NODE_WAVE: u64 = 5;
/// The phone's own accelerometer: a vibration began, ended, and its wave.
const PHONE_BEGAN: u64 = 104;
const PHONE_ENDED: u64 = 105;
const PHONE_WAVE: u64 = 106;
const MAX_ITEMS: usize = 500;
/// The phone keeps what it could not send, but not for ever.
const OLDEST: i64 = 8 * 86400;
const EARLY: i64 = 300;
const LONGEST: i64 = 800 * 86400;
const POINTS: i64 = 360;
const QUARTER: i64 = 900;
const KEEP_MINUTES: i64 = 30 * 86400;
const SILENT: i64 = 60;
/// The gas sensor is compared with this room's own usual value, known only after half a day.
const USUAL_DAYS: i64 = 7;
const USUAL_MINUTES: i64 = 720;
const MAX_OFFSET: f64 = 15.0;
/// An event that waited for the phone longer than this is history, not news.
const NEWS: i64 = 600;
/// The same alert again only after this many minutes.
const PAUSE_MINUTES: i64 = 10;
const AIRING_PAUSE_MINUTES: i64 = 180;
const LOUD_PAUSE_MINUTES: i64 = 30;
/// The node counts the level as if the processor added 3.2 dB. By the example in its specification
/// it adds 10.7 dB more, and so do the quiet nights: 35 dB, about the noise of the microphone itself.
const MORE_GAIN: f64 = 10.7;
/// On a desk where somebody types and talks, much is loud. It is news only in a quiet room.
const LOUD: f64 = 80.0;
const LOUD_IN_QUIET: f64 = 75.0;
const QUIET: f64 = 40.0;
/// Dishes sound almost like breaking glass. Somebody at home makes such sounds, an empty room does not.
const SURE_OF_GLASS: u8 = 98;
const OFFLINE_AFTER: i64 = 600;
const HUMID: f64 = 70.0;
const KEEP_FIELD: i64 = 3 * 86400;
const KEEP_EVENTS: i64 = 400 * 86400;
const LISTED: i64 = 80;
/// Tenths of a microtesla: open and closed must differ by this much to be told apart. Something
/// moved on the desk, like headphones, was measured to change the field by 40 µT.
const DRAWER_LEAST: f64 = 400.0;
const DRAWER_SAME: f64 = 60.0;
const KINDS: [&str; 10] = ["light", "moved", "drawer", "airing", "offline", "battery", "earthquake", "loud", "smoke", "glass"];
const WAVE_HZ: usize = 50;
/// 45 seconds of three numbers of two bytes.
const WAVE_BYTES: usize = 45 * WAVE_HZ * 6;
/// Two vibrations belong together when they overlap, give or take this much.
const TOGETHER_MS: i64 = 3_000;
/// A vibration that has not ended yet; the devices record at most this long.
const ONGOING_MS: i64 = 45_000;
/// Everything felt by both within this time is one earthquake.
const ONE_QUAKE_MS: i64 = 180_000;
/// The slowest waves need about four minutes for 800 km.
const TRAVEL_MS: i64 = 240_000;
/// After this long, the catalogue would already list it.
const UNLISTED_AFTER_MS: i64 = 30 * 60_000;
const KEEP_SHAKES_MS: i64 = 90 * 86400 * 1000;
const KEEP_WAVES: i64 = 40;

const TABLES: &str = "
CREATE TABLE IF NOT EXISTS room_minutes (
    at INTEGER PRIMARY KEY,
    samples INTEGER NOT NULL,
    usb REAL NOT NULL,
    temperature REAL,
    humidity REAL,
    pressure REAL,
    gas REAL,
    light REAL,
    battery REAL,
    sound REAL,
    loudest REAL
);
CREATE TABLE IF NOT EXISTS room_state (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    last_at INTEGER NOT NULL DEFAULT 0,
    contact_at INTEGER NOT NULL DEFAULT 0,
    rssi INTEGER,
    reading_json TEXT,
    offset_usb REAL,
    offset_battery REAL
);
INSERT OR IGNORE INTO room_state (id) VALUES (1);
CREATE TABLE IF NOT EXISTS room_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    boot INTEGER,
    sequence INTEGER,
    at INTEGER NOT NULL,
    kind TEXT NOT NULL,
    data_json TEXT NOT NULL,
    UNIQUE (boot, sequence)
);
CREATE INDEX IF NOT EXISTS room_events_time ON room_events (at);
CREATE TABLE IF NOT EXISTS room_quakes (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    at_ms INTEGER NOT NULL,
    state TEXT NOT NULL DEFAULT 'waiting',
    emsc_json TEXT
);
CREATE TABLE IF NOT EXISTS room_shakes (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    source TEXT NOT NULL,
    boot INTEGER NOT NULL,
    sequence INTEGER NOT NULL,
    at_ms INTEGER NOT NULL,
    level REAL NOT NULL,
    duration_ms INTEGER,
    horizontal REAL,
    vertical REAL,
    wave_sequence INTEGER,
    wave BLOB,
    quake_id INTEGER REFERENCES room_quakes(id) ON DELETE SET NULL,
    UNIQUE (source, boot, sequence)
);
CREATE INDEX IF NOT EXISTS room_shakes_time ON room_shakes (at_ms);
CREATE TABLE IF NOT EXISTS room_wave_parts (
    boot INTEGER NOT NULL,
    sequence INTEGER NOT NULL,
    part INTEGER NOT NULL,
    data BLOB NOT NULL,
    PRIMARY KEY (boot, sequence, part)
);
CREATE TABLE IF NOT EXISTS room_field (at INTEGER PRIMARY KEY, low_json TEXT NOT NULL, high_json TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS room_settings (name TEXT PRIMARY KEY, value_json TEXT NOT NULL);";

type Vector = [i16; 3];

#[derive(Debug, PartialEq)]
struct Reading {
    sequence: u32,
    uptime: u32,
    usb: bool,
    /// °C as measured, % and hPa.
    air: Option<(f64, f64, f64)>,
    gas: Option<f64>,
    light: Option<[u16; 4]>,
    /// mV and %.
    battery: Option<(u16, u8)>,
    /// Magnetic field in tenths of a microtesla, and where gravity points in mg (since version 2).
    field: Option<Vector>,
    lies: Option<Vector>,
    /// Average and loudest since the last reading, dB(A) (since version 3).
    sound: Option<(f64, f64)>,
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if text.len() % 2 != 0 || text.len() > 2 * WAVE_BYTES || !text.is_ascii() {
        return None;
    }
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok()).collect()
}

/// From the tenths of the node.
fn decibels(tenths: u16) -> f64 {
    round((f64::from(tenths) / 10.0 - MORE_GAIN).max(0.0), 1)
}

/// The packet is described in `firmware/thingy53/README.md`.
fn decode(b: &[u8]) -> Option<Reading> {
    if !matches!((b.first(), b.len()), (Some(1), 33) | (Some(2), 45) | (Some(3), 49)) {
        return None;
    }
    let u16_at = |i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
    let u32_at = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    let has = |flag: u8| b[1] & flag != 0;
    let vector = |flag: u8, i: usize| (b[0] >= 2 && has(flag)).then(|| [0, 2, 4].map(|n| u16_at(i + n) as i16));
    let air = (f64::from(u16_at(10) as i16) / 100.0, f64::from(u16_at(12)) / 100.0, f64::from(u32_at(14)) / 100.0);
    // Outside what the sensor can measure, the packet is damaged or not from it.
    let sane = (-40.0..=85.0).contains(&air.0) && (0.0..=100.0).contains(&air.1) && (300.0..=1100.0).contains(&air.2);
    Some(Reading {
        sequence: u32_at(2),
        uptime: u32_at(6),
        usb: has(1),
        air: (has(2) && sane).then_some(air),
        gas: has(4).then(|| f64::from(u32_at(18))).filter(|gas| *gas > 0.0),
        light: has(8).then(|| [u16_at(22), u16_at(24), u16_at(26), u16_at(28)]),
        battery: has(16).then(|| (u16_at(30), b[32].min(100))),
        field: vector(32, 33),
        lies: vector(64, 39),
        sound: (b[0] >= 3 && has(128))
            .then(|| (decibels(u16_at(45)), decibels(u16_at(47))))
            .filter(|(average, loudest)| *average <= 130.0 && *loudest <= 130.0),
    })
}

#[derive(Debug, PartialEq)]
struct Event {
    boot: u16,
    sequence: u32,
    /// Milliseconds between the event and the packet.
    age: i64,
    felt: Felt,
}

#[derive(Debug, PartialEq, Clone, Copy)]
enum Sound {
    Voice,
    SmokeAlarm,
    Glass,
}

#[derive(Debug, PartialEq)]
enum Felt {
    Moved,
    Light { before: u16, after: u16 },
    Field { before: Vector, after: Vector },
    /// A lasting vibration; the levels are in mg.
    Shaking { level: f64 },
    Shaken { horizontal: f64, vertical: f64, duration_ms: i64, began: u32 },
    /// The levels are in dB(A); of the sound itself, nothing is known here.
    Loud { strongest: f64, usual: f64, seconds: f64 },
    /// Recognised by the network in the node; `percent` is how sure it was.
    Heard { what: Sound, percent: u8, level: f64 },
    /// From a newer firmware: kept, but not understood.
    Other(u8),
}

fn decode_event(b: &[u8]) -> Option<Event> {
    if b.len() != 24 || b[0] != 1 {
        return None;
    }
    let u16_at = |i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
    let u32_at = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    let vector = |i: usize| [0, 2, 4].map(|n| u16_at(i + n) as i16);
    Some(Event {
        boot: u16_at(2),
        sequence: u32_at(4),
        age: i64::from(u32_at(8)) * 100,
        felt: match b[1] {
            1 => Felt::Moved,
            2 => Felt::Light { before: u16_at(12), after: u16_at(14) },
            3 => Felt::Field { before: vector(12), after: vector(18) },
            4 => Felt::Shaking { level: f64::from(u16_at(12)) / 10.0 },
            5 => Felt::Shaken {
                horizontal: f64::from(u16_at(12)) / 10.0,
                vertical: f64::from(u16_at(14)) / 10.0,
                duration_ms: i64::from(u16_at(16)) * 100,
                began: u32_at(18),
            },
            6 => Felt::Loud {
                strongest: decibels(u16_at(12)),
                usual: decibels(u16_at(14)),
                seconds: f64::from(u16_at(16)) / 10.0,
            },
            7 => match b[12] {
                1 => Felt::Heard { what: Sound::Voice, percent: b[13].min(100), level: decibels(u16_at(14)) },
                2 => Felt::Heard { what: Sound::SmokeAlarm, percent: b[13].min(100), level: decibels(u16_at(14)) },
                3 => Felt::Heard { what: Sound::Glass, percent: b[13].min(100), level: decibels(u16_at(14)) },
                _ => Felt::Other(7),
            },
            other => Felt::Other(other),
        },
    })
}

fn apart(a: Vector, b: Vector) -> f64 {
    a.iter().zip(b).map(|(a, b)| (f64::from(*a) - f64::from(b)).powi(2)).sum::<f64>().sqrt()
}

/// Water the air can hold at this temperature (Magnus formula, only its ratios are used).
fn holds(celsius: f64) -> f64 {
    (17.62 * celsius / (243.12 + celsius)).exp()
}

/// The node warms itself, so its sensor reads too much; the same water is then a higher humidity.
fn corrected(celsius: f64, humidity: f64, offset: f64) -> (f64, f64) {
    let real = celsius - offset;
    (real, (humidity * holds(celsius) / holds(real)).clamp(0.0, 100.0))
}

fn round(value: f64, places: i32) -> f64 {
    let scale = 10f64.powi(places);
    (value * scale).round() / scale
}

// ---------------------------------------------------------------- receiving

fn save(db: &Connection, at: i64, r: &Reading) -> rusqlite::Result<()> {
    // Every value has its own validity, so a missing one leaves the average as it was.
    let mean = |name: &str| {
        format!(
            "{name} = CASE WHEN excluded.{name} IS NULL THEN {name} WHEN {name} IS NULL THEN excluded.{name}
             ELSE {name} + (excluded.{name} - {name}) / (samples + 1) END"
        )
    };
    let columns = ["usb", "temperature", "humidity", "pressure", "gas", "light", "battery", "sound"].map(mean).join(", ");
    db.prepare_cached(&format!(
        "INSERT INTO room_minutes (at, samples, usb, temperature, humidity, pressure, gas, light, battery, sound, loudest)
         VALUES (?1, 1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
         ON CONFLICT (at) DO UPDATE SET {columns}, samples = samples + 1,
         loudest = max(coalesce(loudest, excluded.loudest), coalesce(excluded.loudest, loudest))"
    ))?
    .execute(params![
        at / 60 * 60,
        f64::from(u8::from(r.usb)),
        r.air.map(|a| a.0),
        r.air.map(|a| a.1),
        r.air.map(|a| a.2),
        r.gas,
        r.light.map(|l| f64::from(l[1])),
        r.battery.map(|b| f64::from(b.1)),
        // The average of two levels is that of their energies, so these are what is kept.
        r.sound.map(|s| 10f64.powf(s.0 / 10.0)),
        r.sound.map(|s| s.1),
    ])?;
    Ok(())
}

fn setting(db: &Connection, name: &str) -> rusqlite::Result<Value> {
    let text: Option<String> = db.query_row("SELECT value_json FROM room_settings WHERE name = ?1", [name], |r| r.get(0)).optional()?;
    Ok(text.and_then(|text| serde_json::from_str(&text).ok()).unwrap_or(Value::Null))
}

fn set(db: &Connection, name: &str, value: &Value) -> rusqlite::Result<()> {
    db.execute("INSERT OR REPLACE INTO room_settings (name, value_json) VALUES (?1, ?2)", params![name, value.to_string()])?;
    Ok(())
}

/// All of them, unless the owner turned one off.
fn wanted(db: &Connection) -> rusqlite::Result<Map<String, Value>> {
    let saved = setting(db, "alerts")?;
    Ok(KINDS.iter().map(|kind| ((*kind).to_owned(), json!(saved[*kind] != false))).collect())
}

/// Writes an alert, unless this kind is turned off or the same one came shortly before.
fn alert(db: &Connection, kind: &str, severity: &str, title: &str, message: &str, pause: i64) -> rusqlite::Result<bool> {
    announce(db, kind, &format!("room:{kind}"), severity, title, message, pause)
}

fn announce(db: &Connection, kind: &str, key: &str, severity: &str, title: &str, message: &str, pause: i64) -> rusqlite::Result<bool> {
    let now = Utc::now();
    let enabled = db.query_row("SELECT enabled FROM system_alert_settings WHERE id = 1", [], |r| r.get(0)).optional()?.unwrap_or(false);
    if !enabled || wanted(db)?[kind] != true {
        return Ok(false);
    }
    let written = db.execute(
        "INSERT INTO system_alert_events (alert_key, category, severity, title, message, event_type, created_at)
         SELECT ?1, 'room', ?2, ?3, ?4, 'triggered', ?5
         WHERE NOT EXISTS (SELECT 1 FROM system_alert_events WHERE alert_key = ?1 AND created_at > ?6)",
        params![key, severity, title, message, isoformat(now), isoformat(now - chrono::Duration::minutes(pause))],
    )?;
    Ok(written > 0)
}

fn clock(at: i64) -> String {
    DateTime::from_timestamp(at, 0).unwrap_or_default().with_timezone(&chrono::Local).format("%H:%M:%S").to_string()
}

fn note(db: &Connection, source: Option<(u16, u32)>, at: i64, kind: &str, data: &Value) -> rusqlite::Result<bool> {
    let added = db.execute(
        "INSERT OR IGNORE INTO room_events (boot, sequence, at, kind, data_json) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![source.map(|s| s.0), source.map(|s| s.1), at, kind, data.to_string()],
    )?;
    Ok(added > 0)
}

fn vector_of(value: &Value) -> Option<Vector> {
    let number = |i: usize| value[i].as_i64().and_then(|n| i16::try_from(n).ok());
    Some([number(0)?, number(1)?, number(2)?])
}

/// The name that the owner gave to the guarded object.
fn guarded(learned: &Value) -> &str {
    learned["name"].as_str().unwrap_or("The guarded object")
}

/// A magnet in an object or on a drawer: which of the two learned fields is this one like?
/// "closed" is the object in its place, "open" is the place without it.
fn drawer(db: &Connection, at: i64, now: i64, field: Vector) -> rusqlite::Result<()> {
    let learned = setting(db, "drawer")?;
    let (Some(closed), Some(open)) = (vector_of(&learned["closed"]), vector_of(&learned["open"])) else {
        return Ok(());
    };
    let (from_closed, from_open) = (apart(field, closed), apart(field, open));
    // Once the node itself was moved, its field means nothing until it is again as it was learned.
    if setting(db, "drawer_lost")? == true {
        if from_closed.min(from_open) > DRAWER_SAME {
            return Ok(());
        }
        set(db, "drawer_lost", &json!(false))?;
    }
    let state = if from_open < 0.6 * from_closed {
        "open"
    } else if from_closed < 0.6 * from_open {
        "closed"
    } else {
        return Ok(());
    };
    let before = setting(db, "drawer_state")?;
    if before == state {
        return Ok(());
    }
    set(db, "drawer_state", &json!(state))?;
    if before.is_null() {
        return Ok(());
    }
    let name = guarded(&learned);
    note(db, None, at, if state == "open" { "drawer_open" } else { "drawer_closed" }, &json!({"name": name}))?;
    if state == "open" && now - at <= NEWS {
        let message = format!("At {}, noticed by its magnet next to the room sensor.", clock(at));
        alert(db, "drawer", "warning", &format!("{name}: no longer in place"), &message, PAUSE_MINUTES)?;
    }
    Ok(())
}

// ---------------------------------------------------------------- earthquakes

/// A vibration began at one of the two devices. If the other one feels it too, it may be an
/// earthquake: they stand in different rooms, on different furniture.
fn shaking(db: &Connection, source: &str, boot: i64, sequence: i64, at_ms: i64, level: f64) -> rusqlite::Result<()> {
    let added = db.execute(
        "INSERT OR IGNORE INTO room_shakes (source, boot, sequence, at_ms, level) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![source, boot, sequence, at_ms, level],
    )?;
    if added == 0 {
        return Ok(()); // sent again
    }
    let id = db.last_insert_rowid();
    let other: Option<(i64, i64, Option<i64>)> = db
        .query_row(
            "SELECT id, at_ms, quake_id FROM room_shakes
             WHERE source <> ?1 AND at_ms <= ?2 + ?3 + coalesce((SELECT duration_ms FROM room_shakes WHERE id = ?5), 10000)
               AND at_ms + coalesce(duration_ms, ?4) + ?3 >= ?2
             ORDER BY abs(at_ms - ?2) LIMIT 1",
            params![source, at_ms, TOGETHER_MS, ONGOING_MS, id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((other, other_at, quake)) = other else { return Ok(()) };
    let began = at_ms.min(other_at);
    let known: Option<i64> = match quake {
        Some(quake) => Some(quake),
        None => db
            .query_row("SELECT id FROM room_quakes WHERE abs(at_ms - ?1) <= ?2 ORDER BY id DESC LIMIT 1", [began, ONE_QUAKE_MS], |r| r.get(0))
            .optional()?,
    };
    let quake = match known {
        Some(quake) => quake,
        None => {
            db.execute("INSERT INTO room_quakes (at_ms) VALUES (?1)", [began])?;
            let quake = db.last_insert_rowid();
            if Utc::now().timestamp() - began / 1000 <= NEWS {
                let message = format!(
                    "At {}, the sensor in the room and the phone shook at the same time. If it was an earthquake, EMSC lists it within minutes.",
                    clock(began / 1000)
                );
                alert(db, "earthquake", "critical", "Possible earthquake", &message, PAUSE_MINUTES)?;
            }
            quake
        }
    };
    db.execute("UPDATE room_shakes SET quake_id = ?1 WHERE id IN (?2, ?3)", [quake, id, other])?;
    Ok(())
}

/// One part of the node's wave. When all are here, they are put together with their vibration.
fn wave_part(db: &Connection, bytes: &[u8]) -> rusqlite::Result<()> {
    let u16_at = |i: usize| u16::from_le_bytes([bytes[i], bytes[i + 1]]);
    if bytes.len() < 16 || bytes.len() > 52 || (bytes.len() - 10) % 6 != 0 {
        return Ok(());
    }
    let (boot, part, parts) = (u16_at(0), u16_at(6), u16_at(8));
    let sequence = u32::from_le_bytes([bytes[2], bytes[3], bytes[4], bytes[5]]);
    if part >= parts || usize::from(parts) > WAVE_BYTES / 42 + 1 {
        return Ok(());
    }
    db.prepare_cached("INSERT OR REPLACE INTO room_wave_parts (boot, sequence, part, data) VALUES (?1, ?2, ?3, ?4)")?
        .execute(params![boot, sequence, part, &bytes[10..]])?;
    let here: i64 = db.prepare_cached("SELECT count(*) FROM room_wave_parts WHERE boot = ?1 AND sequence = ?2")?.query_row(params![boot, sequence], |r| r.get(0))?;
    if here < i64::from(parts) {
        return Ok(());
    }
    let wave: Vec<u8> = db
        .prepare("SELECT data FROM room_wave_parts WHERE boot = ?1 AND sequence = ?2 ORDER BY part")?
        .query_map(params![boot, sequence], |r| r.get::<_, Vec<u8>>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .concat();
    let used = db.execute(
        "UPDATE room_shakes SET wave = ?1 WHERE source = 'node' AND boot = ?2 AND wave_sequence = ?3",
        params![wave, boot, sequence],
    )?;
    // Without its vibration, which is on the way, the parts wait; old ones are cleaned up.
    if used > 0 {
        db.execute("DELETE FROM room_wave_parts WHERE boot = ?1 AND sequence = ?2", params![boot, sequence])?;
    }
    Ok(())
}

/// What the phone's own accelerometer felt; `at` is when the vibration began.
fn phone_felt(db: &Connection, kind: u64, at: i64, bytes: &[u8]) -> rusqlite::Result<bool> {
    let tenths = |i: usize| f64::from(u16::from_le_bytes([bytes[i], bytes[i + 1]])) / 10.0;
    match (kind, bytes.len()) {
        (PHONE_BEGAN, 2) => shaking(db, "phone", 0, at, at, tenths(0))?,
        (PHONE_ENDED, 6) => {
            db.execute(
                "UPDATE room_shakes SET horizontal = ?1, vertical = ?2, duration_ms = ?3 WHERE source = 'phone' AND sequence = ?4",
                params![tenths(0), tenths(2), (tenths(4) * 1000.0) as i64, at],
            )?;
        }
        (PHONE_WAVE, length) if length > 0 && length <= WAVE_BYTES && length % 6 == 0 => {
            db.execute("UPDATE room_shakes SET wave = ?1 WHERE source = 'phone' AND sequence = ?2", params![bytes, at])?;
        }
        _ => return Ok(false),
    }
    Ok(true)
}

/// An earthquake of the public catalogue: when it began there, its size and place.
pub(crate) struct Listed {
    pub id: String,
    pub at: DateTime<Utc>,
    pub magnitude: f64,
    pub region: String,
}

/// Compares what was felt with the catalogue. Returns all the earthquakes announced here, so that
/// they are not announced once more as distant news.
pub(crate) fn confirm(db: &Connection, listed: &[Listed], now: i64) -> rusqlite::Result<Vec<String>> {
    let waiting: Vec<(i64, i64)> = db
        .prepare("SELECT id, at_ms FROM room_quakes WHERE state <> 'confirmed' AND at_ms > ?1")?
        .query_map([now - 6 * 3_600_000], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut announced: Vec<String> = db
        .prepare("SELECT emsc_json FROM room_quakes WHERE state = 'confirmed' AND at_ms > ?1")?
        .query_map([now - 6 * 3_600_000], |r| r.get::<_, String>(0))?
        .filter_map(|text| Some(serde_json::from_str::<Value>(&text.ok()?).ok()?["id"].as_str()?.to_owned()))
        .collect();
    for (id, felt) in waiting {
        let source = listed
            .iter()
            .filter(|quake| (-5_000..=TRAVEL_MS).contains(&(felt - quake.at.timestamp_millis())))
            .max_by(|a, b| a.magnitude.total_cmp(&b.magnitude));
        let Some(quake) = source else {
            if now - felt > UNLISTED_AFTER_MS {
                db.execute("UPDATE room_quakes SET state = 'unlisted' WHERE id = ?1", [id])?;
            }
            continue;
        };
        let details = json!({"id": quake.id, "magnitude": quake.magnitude, "region": quake.region, "at": quake.at.timestamp()});
        db.execute("UPDATE room_quakes SET state = 'confirmed', emsc_json = ?1 WHERE id = ?2", params![details.to_string(), id])?;
        if now - felt <= 3_600_000 {
            let message = format!("EMSC lists it at {}. It was felt here at {}. The first numbers can still change.", clock(quake.at.timestamp()), clock(felt / 1000));
            let title = format!("Earthquake confirmed: M {:.1}, {}", quake.magnitude, quake.region);
            announce(db, "earthquake", "room:earthquake:confirmed", "critical", &title, &message, PAUSE_MINUTES)?;
        }
        announced.push(quake.id.clone());
    }
    Ok(announced)
}

fn numbers(wave: &[u8]) -> Value {
    json!([0, 2, 4].map(|axis| wave.chunks_exact(6).map(|s| i16::from_le_bytes([s[axis], s[axis + 1]])).collect::<Vec<_>>()))
}

fn wave(db: &Connection, id: i64) -> rusqlite::Result<Option<Value>> {
    db.query_row("SELECT source, at_ms, wave FROM room_shakes WHERE id = ?1 AND wave IS NOT NULL", [id], |r| {
        Ok(json!({"source": r.get::<_, String>(0)?, "at_ms": r.get::<_, i64>(1)?, "rate": WAVE_HZ, "before": 5 * WAVE_HZ, "tenths_mg": numbers(&r.get::<_, Vec<u8>>(2)?)}))
    })
    .optional()
}

fn shakes(db: &Connection) -> rusqlite::Result<(Value, Value)> {
    let felt = db
        .prepare_cached(
            "SELECT id, source, at_ms, duration_ms, horizontal, vertical, wave IS NOT NULL, quake_id FROM room_shakes
             WHERE quake_id IS NOT NULL OR id IN (SELECT id FROM room_shakes ORDER BY at_ms DESC LIMIT 12) ORDER BY at_ms DESC LIMIT 60",
        )?
        .query_map([], |r| {
            Ok(json!({"id": r.get::<_, i64>(0)?, "source": r.get::<_, String>(1)?, "at_ms": r.get::<_, i64>(2)?, "duration_ms": r.get::<_, Option<i64>>(3)?,
                      "horizontal": r.get::<_, Option<f64>>(4)?, "vertical": r.get::<_, Option<f64>>(5)?, "wave": r.get::<_, bool>(6)?, "quake": r.get::<_, Option<i64>>(7)?}))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let quakes = db
        .prepare_cached("SELECT id, at_ms, state, emsc_json FROM room_quakes ORDER BY at_ms DESC LIMIT 20")?
        .query_map([], |r| {
            let emsc: Option<String> = r.get(3)?;
            Ok(json!({"id": r.get::<_, i64>(0)?, "at_ms": r.get::<_, i64>(1)?, "state": r.get::<_, String>(2)?,
                      "emsc": emsc.and_then(|text| serde_json::from_str::<Value>(&text).ok())}))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok((json!(felt), json!(quakes)))
}

/// Whether the room was quiet in the ten minutes before; also when that is not known.
fn was_quiet(db: &Connection, at: i64) -> rusqlite::Result<bool> {
    let energy: Option<f64> = db.query_row("SELECT avg(sound) FROM room_minutes WHERE at >= ?1 AND at < ?2", [at - 660, at - 60], |r| r.get(0))?;
    Ok(energy.is_none_or(|energy| 10.0 * energy.max(1.0).log10() <= QUIET))
}

fn felt(db: &Connection, event: &Event, at_ms: i64, now: i64) -> rusqlite::Result<()> {
    let at = at_ms / 1000;
    match &event.felt {
        Felt::Shaking { level } => return shaking(db, "node", i64::from(event.boot), i64::from(event.sequence), at_ms, *level),
        Felt::Shaken { horizontal, vertical, duration_ms, began } => {
            db.execute(
                "UPDATE room_shakes SET horizontal = ?1, vertical = ?2, duration_ms = ?3, wave_sequence = ?4
                 WHERE source = 'node' AND boot = ?5 AND sequence = ?6",
                params![horizontal, vertical, duration_ms, event.sequence, event.boot, began],
            )?;
            return Ok(());
        }
        _ => {}
    }
    let quiet = was_quiet(db, at)?;
    let surprising = |strongest: f64, usual: f64| strongest >= LOUD_IN_QUIET && usual <= QUIET;
    let (kind, data) = match &event.felt {
        Felt::Heard { what: Sound::Glass, percent, .. } if !quiet && *percent < SURE_OF_GLASS => return Ok(()),
        Felt::Loud { strongest, usual, .. } if *strongest < LOUD && !surprising(*strongest, *usual) => return Ok(()),
        Felt::Moved => ("moved", json!({})),
        Felt::Light { before, after } => (if after > before { "light_on" } else { "light_off" }, json!({"before": before, "after": after})),
        Felt::Field { before, after } => ("field", json!({"before": before, "after": after})),
        Felt::Loud { strongest, usual, seconds } => ("loud", json!({"strongest": strongest, "usual": usual, "seconds": seconds})),
        Felt::Heard { what, percent, level } => {
            let kind = match what {
                Sound::Voice => "voice",
                Sound::SmokeAlarm => "smoke",
                Sound::Glass => "glass",
            };
            (kind, json!({"percent": percent, "level": level}))
        }
        Felt::Other(kind) => ("other", json!({"kind": kind})),
        Felt::Shaking { .. } | Felt::Shaken { .. } => return Ok(()),
    };
    if !note(db, Some((event.boot, event.sequence)), at, kind, &data)? {
        return Ok(()); // sent again, because the confirmation was lost
    }
    let news = now - at <= NEWS;
    match &event.felt {
        Felt::Moved => {
            set(db, "drawer_lost", &json!(true))?;
            if news {
                let message = format!("At {}, somebody lifted, turned or carried it.", clock(at));
                alert(db, "moved", "warning", "The room sensor was moved", &message, PAUSE_MINUTES)?;
            }
        }
        Felt::Light { before, after } if after > before && news => {
            let message = format!("At {}, the level jumped from {before} to {after}.", clock(at));
            alert(db, "light", "info", "The light was turned on", &message, PAUSE_MINUTES)?;
        }
        Felt::Loud { strongest, usual, seconds } if news && surprising(*strongest, *usual) => {
            let message = format!("At {}, {strongest:.0} dB for {:.0} s; the usual was {usual:.0} dB. The sound itself is not kept.", clock(at), seconds.max(1.0));
            alert(db, "loud", "warning", "A loud noise in the quiet room", &message, LOUD_PAUSE_MINUTES)?;
        }
        // A voice is only listed: the phone in the hall already tells about voices.
        Felt::Heard { what: Sound::SmokeAlarm, .. } if news => {
            let message = format!("At {}, the sensor in the room heard beeps like those of a smoke alarm. Check it.", clock(at));
            alert(db, "smoke", "critical", "It sounds like a smoke alarm", &message, PAUSE_MINUTES)?;
        }
        Felt::Heard { what: Sound::Glass, level, .. } if news && quiet => {
            let message = format!("At {}, {level:.0} dB in the room, like glass that breaks.", clock(at));
            alert(db, "glass", "warning", "It sounds like breaking glass", &message, PAUSE_MINUTES)?;
        }
        Felt::Field { after, .. } => drawer(db, at, now, *after)?,
        _ => {}
    }
    Ok(())
}

/// The range of the field in each minute shows what disturbs it, like loudspeakers.
fn field_range(db: &Connection, at: i64, field: Vector) -> rusqlite::Result<()> {
    let minute = at / 60 * 60;
    let known: Option<(String, String)> =
        db.query_row("SELECT low_json, high_json FROM room_field WHERE at = ?1", [minute], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
    let read = |text: &str| serde_json::from_str::<Vector>(text).unwrap_or(field);
    let (low, high) = known.map_or((field, field), |(low, high)| (read(&low), read(&high)));
    let (mut lowest, mut highest) = (field, field);
    for i in 0..3 {
        lowest[i] = low[i].min(field[i]);
        highest[i] = high[i].max(field[i]);
    }
    db.execute("INSERT OR REPLACE INTO room_field (at, low_json, high_json) VALUES (?1, ?2, ?3)", params![minute, json!(lowest).to_string(), json!(highest).to_string()])?;
    Ok(())
}

/// Saves what the phone heard. `None`: the request is not valid. Packets that came before are skipped.
///
/// The answer can ask the phone to write something to the node, here the confirmation of the events.
pub(crate) fn receive(db: &Connection, body: &Value) -> rusqlite::Result<Option<Value>> {
    let Some(items) = body["items"].as_array().filter(|items| items.len() <= MAX_ITEMS) else {
        return Ok(None);
    };
    let now = Utc::now().timestamp();
    let rssi = body["rssi"].as_i64().filter(|v| (-127..=20).contains(v));
    let mut last: i64 = db.query_row("SELECT last_at FROM room_state WHERE id = 1", [], |r| r.get(0))?;
    // A clock that was once ahead must not silence the node.
    if last > (now + EARLY) * 1000 {
        last = 0;
    }
    let (mut saved, mut newest, mut confirmed) = (0, None, None);
    for item in items {
        let (Some(at), Some(kind), Some(data)) = (item["at"].as_i64(), item["c"].as_u64(), item["d"].as_str()) else {
            return Ok(None);
        };
        if !(now - OLDEST..=now + EARLY).contains(&(at / 1000)) {
            continue;
        }
        if kind == EVENT {
            if let Some(event) = unhex(data).and_then(|bytes| decode_event(&bytes)) {
                felt(db, &event, at - event.age, now)?;
                saved += 1;
                // The node sends its events in order, so the last one stands for all.
                confirmed = Some((event.boot, event.sequence));
            }
            continue;
        }
        if kind == NODE_WAVE || (PHONE_BEGAN..=PHONE_WAVE).contains(&kind) {
            if let Some(bytes) = unhex(data) {
                if kind == NODE_WAVE {
                    wave_part(db, &bytes)?;
                    saved += 1;
                } else if phone_felt(db, kind, at, &bytes)? {
                    saved += 1;
                }
            }
            continue;
        }
        if at <= last || kind != READING {
            continue;
        }
        if let Some(reading) = unhex(data).and_then(|bytes| decode(&bytes)) {
            save(db, at / 1000, &reading)?;
            if let Some(field) = reading.field {
                field_range(db, at / 1000, field)?;
                drawer(db, at / 1000, now, field)?;
            }
            (saved, last, newest) = (saved + 1, at, Some(reading));
        }
    }
    let reading = newest.map(|r| {
        json!({"at": last / 1000, "number": r.sequence, "uptime": r.uptime, "usb": r.usb, "temperature": r.air.map(|a| a.0),
               "humidity": r.air.map(|a| a.1), "pressure": r.air.map(|a| a.2), "gas": r.gas, "light": r.light, "battery_mv": r.battery.map(|b| b.0),
               "field": r.field, "lies": r.lies, "sound": r.sound.map(|s| s.0), "loudest": r.sound.map(|s| s.1)})
        .to_string()
    });
    db.execute(
        "UPDATE room_state SET last_at = ?1, contact_at = ?2, rssi = coalesce(?3, rssi), reading_json = coalesce(?4, reading_json) WHERE id = 1",
        params![last, now, rssi, reading],
    )?;
    let mut answer = json!({"saved": saved});
    if let Some((boot, sequence)) = confirmed {
        let bytes = [boot.to_le_bytes().to_vec(), sequence.to_le_bytes().to_vec()].concat();
        answer["write"] = json!({"c": CONFIRM, "d": bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()});
    }
    Ok(Some(answer))
}

// ---------------------------------------------------------------- once a minute

/// A lasting problem, turned into an alert by the agent like those of the server itself.
pub(crate) struct Trouble {
    pub key: &'static str,
    pub title: &'static str,
    pub message: String,
}

#[derive(Default)]
pub(crate) struct Watch {
    pub troubles: Vec<Trouble>,
    /// The reception on the phone should be started again.
    pub revive: bool,
}

/// `running`: minutes since the server started; before ten of them, silence means nothing.
pub(crate) fn watch(db: &Connection, now: i64, running: i64) -> rusqlite::Result<Watch> {
    let mut found = Watch::default();
    let last: i64 = db.query_row("SELECT last_at / 1000 FROM room_state WHERE id = 1", [], |r| r.get(0))?;
    if last == 0 {
        return Ok(found); // no node was ever heard
    }
    let (silent, wanted) = (now - last, wanted(db)?);
    let minutes = silent / 60;
    found.revive = running >= 5 && (matches!(minutes, 5 | 15 | 30) || minutes >= 60 && minutes % 60 == 0);
    if silent >= OFFLINE_AFTER {
        if wanted["offline"] == true && running * 60 >= OFFLINE_AFTER {
            found.troubles.push(Trouble {
                key: "room:offline",
                title: "The room sensor is silent",
                message: format!("Nothing was heard from it since {}. It may be off, out of range or without battery.", clock(last)),
            });
        }
        return Ok(found);
    }
    let (level, usb): (Option<f64>, Option<f64>) =
        db.query_row("SELECT avg(battery), avg(usb) FROM room_minutes WHERE at >= ?1", [now - 600], |r| Ok((r.get(0)?, r.get(1)?)))?;
    // Between the two limits the answer stays as it was, so the alert does not come and go.
    let was_low = setting(db, "battery_low")? == true;
    let low = level.is_some_and(|level| level < if was_low { 25.0 } else { 20.0 }) && usb.is_some_and(|usb| usb < 0.5);
    if low != was_low {
        set(db, "battery_low", &json!(low))?;
    }
    if low && wanted["battery"] == true {
        found.troubles.push(Trouble {
            key: "room:battery",
            title: "The room sensor needs charging",
            message: format!("Its battery is at about {:.0}%.", level.unwrap_or_default()),
        });
    }
    let humid: (i64, Option<f64>) = db.query_row(
        "SELECT count(humidity), min(humidity) FROM room_minutes WHERE at >= ?1",
        [now - 1800],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let reason = if air(db, now)?["state"] == "worse" {
        Some("There are more gases in the air than usual in this room.".to_owned())
    } else {
        humid.1.filter(|least| humid.0 >= 25 && *least >= HUMID).map(|least| format!("The humidity stayed over {least:.0}% for half an hour."))
    };
    if let Some(reason) = reason {
        alert(db, "airing", "info", "Time to air the room", &reason, AIRING_PAUSE_MINUTES)?;
    }
    Ok(found)
}

/// Kills only the reception, which runs in a process of its own, and starts it again.
pub(crate) const REVIVE: &str = "app=ro.cloudinbuzunar.monitor
pid=$(pidof $app:node)
[ -n \"$pid\" ] && kill -9 $pid
sleep 1
am start-foreground-service -n $app/.NodeService >/dev/null && echo restarted";

/// Old minutes become quarters of an hour.
fn thin(db: &mut Connection, now: i64) -> rusqlite::Result<usize> {
    let before = (now - KEEP_MINUTES) / QUARTER * QUARTER;
    let tx = db.transaction()?;
    tx.execute(
        "INSERT OR REPLACE INTO room_minutes
         SELECT at / ?2 * ?2, sum(samples), avg(usb), avg(temperature), avg(humidity), avg(pressure), avg(gas), avg(light), avg(battery), avg(sound), max(loudest)
         FROM room_minutes WHERE at < ?1 AND at / ?2 IN (SELECT at / ?2 FROM room_minutes WHERE at < ?1 AND at % ?2 <> 0)
         GROUP BY at / ?2",
        [before, QUARTER],
    )?;
    let gone = tx.execute("DELETE FROM room_minutes WHERE at < ?1 AND at % ?2 <> 0", [before, QUARTER])?;
    tx.execute("DELETE FROM room_field WHERE at < ?1", [now - KEEP_FIELD])?;
    tx.execute("DELETE FROM room_events WHERE at < ?1", [now - KEEP_EVENTS])?;
    // What only one device felt is kept for a while; its wave, only if it is among the last.
    tx.execute("DELETE FROM room_shakes WHERE quake_id IS NULL AND at_ms < ?1", [now * 1000 - KEEP_SHAKES_MS])?;
    tx.execute(
        "UPDATE room_shakes SET wave = NULL WHERE quake_id IS NULL AND wave IS NOT NULL
         AND id NOT IN (SELECT id FROM room_shakes WHERE wave IS NOT NULL ORDER BY at_ms DESC LIMIT ?1)",
        [KEEP_WAVES],
    )?;
    tx.execute(
        "DELETE FROM room_wave_parts WHERE NOT EXISTS (SELECT 1 FROM room_shakes s WHERE s.source = 'node' AND s.boot = room_wave_parts.boot
         AND s.wave_sequence = room_wave_parts.sequence AND s.wave IS NULL AND s.at_ms > ?1)",
        [(now - 86400) * 1000],
    )?;
    tx.commit()?;
    Ok(gone)
}

fn prepare(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(TABLES)?;
    let known: i64 = db.query_row("SELECT count(*) FROM pragma_table_info('room_minutes') WHERE name = 'loudest'", [], |r| r.get(0))?;
    if known == 0 {
        db.execute_batch("BEGIN; ALTER TABLE room_minutes ADD COLUMN sound REAL; ALTER TABLE room_minutes ADD COLUMN loudest REAL; COMMIT;")?;
    }
    Ok(())
}

pub fn start(data: &Path) {
    let path = data.join("cloud-in-buzunar.sqlite3");
    if let Err(problem) = open(&path, true).and_then(|db| prepare(&db)) {
        eprintln!("room: {problem}");
        return;
    }
    tokio::spawn(async move {
        loop {
            let path = path.clone();
            blocking(move || {
                let work = open(&path, true).and_then(|mut db| thin(&mut db, Utc::now().timestamp()));
                work.inspect_err(|problem| eprintln!("room: {problem}")).ok()
            })
            .await;
            tokio::time::sleep(Duration::from_secs(6 * 3600)).await;
        }
    });
}

// ---------------------------------------------------------------- showing

/// The gas resistance falls when the air gets worse. Only this room is compared with itself.
fn air(db: &Connection, now: i64) -> rusqlite::Result<Value> {
    let since = now - USUAL_DAYS * 86400;
    let known: i64 = db.query_row("SELECT count(gas) FROM room_minutes WHERE at >= ?1", [since], |r| r.get(0))?;
    let current: Option<f64> = db.query_row("SELECT avg(gas) FROM room_minutes WHERE at >= ?1", [now - 600], |r| r.get(0))?;
    if known < USUAL_MINUTES {
        return Ok(json!({"state": "learning", "known": known, "needed": USUAL_MINUTES}));
    }
    let usual: f64 = db.query_row(
        "SELECT gas FROM room_minutes WHERE at >= ?1 AND gas IS NOT NULL ORDER BY gas LIMIT 1 OFFSET ?2",
        [since, known / 2],
        |r| r.get(0),
    )?;
    Ok(match current {
        None => json!({"state": "unknown", "usual": usual.round()}),
        Some(gas) => {
            let ratio = gas / usual;
            let state = if ratio < 0.6 { "worse" } else if ratio > 1.5 { "better" } else { "usual" };
            json!({"state": state, "ratio": round(ratio, 2), "usual": usual.round()})
        }
    })
}

fn offsets(db: &Connection) -> rusqlite::Result<(Option<f64>, Option<f64>)> {
    db.query_row("SELECT offset_usb, offset_battery FROM room_state WHERE id = 1", [], |r| Ok((r.get(0)?, r.get(1)?)))
}

fn show(db: &Connection, from: i64, to: i64) -> rusqlite::Result<Value> {
    let now = Utc::now().timestamp();
    let (on_usb, on_battery) = offsets(db)?;
    let offset = |usb: f64| usb * on_usb.or(on_battery).unwrap_or(0.0) + (1.0 - usb) * on_battery.or(on_usb).unwrap_or(0.0);
    let step = ((to - from) / POINTS / 60 + 1) * 60;
    let mut query = db.prepare_cached(
        "SELECT at / ?3 * ?3, avg(usb), avg(temperature), avg(humidity), avg(pressure), avg(gas), avg(light), avg(battery), avg(sound), max(loudest)
         FROM room_minutes WHERE at >= ?1 AND at < ?2 GROUP BY at / ?3 ORDER BY 1",
    )?;
    let points = query
        .query_map([from, to, step], |r| {
            let usb: f64 = r.get(1)?;
            let raw: (Option<f64>, Option<f64>) = (r.get(2)?, r.get(3)?);
            let air = raw.0.zip(raw.1).map(|(t, h)| corrected(t, h, offset(usb)));
            let number = |i: usize, places: i32| r.get::<_, Option<f64>>(i).map(|v| v.map(|v| round(v, places)));
            Ok(json!([r.get::<_, i64>(0)?, air.map(|a| round(a.0, 2)), air.map(|a| round(a.1, 1)), number(4, 1)?, number(5, 0)?, number(6, 0)?, number(7, 0)?,
                      r.get::<_, Option<f64>>(8)?.map(|energy| round(10.0 * energy.max(1.0).log10(), 1)), number(9, 1)?]))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let (contact, rssi, saved): (i64, Option<i64>, Option<String>) =
        db.query_row("SELECT contact_at, rssi, reading_json FROM room_state WHERE id = 1", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    let mut last: Value = saved.and_then(|text| serde_json::from_str(&text).ok()).unwrap_or(Value::Null);
    if let (Some(t), Some(h)) = (last["temperature"].as_f64(), last["humidity"].as_f64()) {
        let (t, h) = corrected(t, h, offset(f64::from(u8::from(last["usb"] == true))));
        (last["temperature"], last["humidity"]) = (json!(round(t, 1)), json!(round(h, 0)));
    }
    if !last.is_null() {
        // One measurement of the battery jumps by several percent; five minutes together do not.
        let level: Option<f64> =
            db.query_row("SELECT avg(battery) FROM room_minutes WHERE at >= ?1", [last["at"].as_i64().unwrap_or(now) - 300], |r| r.get(0))?;
        last["battery"] = json!(level.map(f64::round));
    }
    let events = db
        .prepare_cached("SELECT at, kind, data_json FROM room_events WHERE at >= ?1 AND at < ?2 ORDER BY at DESC, id DESC LIMIT ?3")?
        .query_map([from, to, LISTED], |r| {
            let data: String = r.get(2)?;
            Ok(json!({"at": r.get::<_, i64>(0)?, "kind": r.get::<_, String>(1)?, "data": serde_json::from_str::<Value>(&data).unwrap_or(Value::Null)}))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let (shakes, quakes) = shakes(db)?;
    let learned = setting(db, "drawer")?;
    let drawer = json!({"closed": !learned["closed"].is_null(), "open": !learned["open"].is_null(), "state": setting(db, "drawer_state")?, "name": learned["name"],
                        "lost": setting(db, "drawer_lost")? == true});
    let first: Option<i64> = db.query_row("SELECT min(at) FROM room_minutes", [], |r| r.get(0))?;
    Ok(json!({
        "now": now, "step": step, "first": first, "points": points, "last": last, "rssi": rssi, "contact_at": contact,
        "online": last["at"].as_i64().is_some_and(|at| now - at <= SILENT), "air": air(db, now)?,
        "calibrated": {"usb": on_usb.is_some(), "battery": on_battery.is_some()},
        "events": events, "alerts": wanted(db)?, "drawer": drawer, "shakes": shakes, "quakes": quakes,
    }))
}

/// The offset is learned from the last minutes, separately for USB power, which warms the node more.
fn calibrate(db: &Connection, celsius: f64) -> rusqlite::Result<Option<Value>> {
    let now = Utc::now().timestamp();
    let recent: (Option<f64>, Option<f64>) =
        db.query_row("SELECT avg(temperature), avg(usb) FROM room_minutes WHERE at >= ?1", [now - 300], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let (Some(measured), Some(usb)) = recent else { return Ok(None) };
    let offset = round(measured - celsius, 2);
    if offset.abs() > MAX_OFFSET {
        return Ok(None);
    }
    let column = if usb >= 0.5 { "offset_usb" } else { "offset_battery" };
    db.execute(&format!("UPDATE room_state SET {column} = ?1 WHERE id = 1"), [offset])?;
    Ok(Some(json!({"offset": offset, "usb": usb >= 0.5})))
}

/// Remembers the field with the object in its place or away from it, as the node feels it now.
fn learn(db: &Connection, state: &str, name: Option<&str>) -> rusqlite::Result<Result<Value, &'static str>> {
    let saved: Option<String> = db.query_row("SELECT reading_json FROM room_state WHERE id = 1", [], |r| r.get(0))?;
    let last: Value = saved.and_then(|text| serde_json::from_str(&text).ok()).unwrap_or(Value::Null);
    let fresh = last["at"].as_i64().is_some_and(|at| Utc::now().timestamp() - at <= SILENT);
    let Some(field) = vector_of(&last["field"]).filter(|_| fresh) else {
        return Ok(Err("The sensor did not send its magnetic field in the last minute."));
    };
    let mut learned = setting(db, "drawer")?;
    if !learned.is_object() {
        learned = json!({});
    }
    let other = vector_of(&learned[if state == "open" { "closed" } else { "open" }]);
    let difference = other.map(|other| apart(field, other));
    if difference.is_some_and(|d| d < DRAWER_LEAST) {
        return Ok(Err("The sensor feels almost no difference. Bring the magnet closer to it and try again."));
    }
    learned[state] = json!(field);
    if let Some(name) = name {
        learned["name"] = json!(name);
    }
    set(db, "drawer", &learned)?;
    set(db, "drawer_state", &json!(state))?;
    set(db, "drawer_lost", &json!(false))?;
    Ok(Ok(json!({"learned": state, "difference": difference.map(|d| round(d / 10.0, 1))})))
}

fn change(db: &Connection, path: &str, body: &Map<String, Value>) -> rusqlite::Result<Response> {
    let bad = |text| error(StatusCode::BAD_REQUEST, text);
    Ok(match path {
        CALIBRATION => match body.get("celsius").and_then(Value::as_f64).filter(|c| (-30.0..=60.0).contains(c)) {
            None => bad("Write the temperature shown by the thermometer, in °C."),
            Some(celsius) => match calibrate(db, celsius)? {
                Some(done) => Json(done).into_response(),
                None => error(StatusCode::CONFLICT, "The sensor sent nothing in the last minutes, or the difference is over 15 °C."),
            },
        },
        ALERTS => {
            if body.is_empty() || body.iter().any(|(kind, on)| !KINDS.contains(&kind.as_str()) || !on.is_boolean()) {
                return Ok(bad("Invalid alert settings"));
            }
            let mut all = wanted(db)?;
            all.extend(body.clone());
            set(db, "alerts", &json!(all))?;
            Json(json!({"alerts": all})).into_response()
        }
        _ => match (body.get("learn").and_then(Value::as_str), body.get("forget")) {
            (Some(state @ ("open" | "closed")), None) => {
                let name = body.get("name").map(|name| name.as_str().map_or("", str::trim));
                if name.is_some_and(|name| name.is_empty() || name.chars().count() > 40 || name.chars().any(char::is_control)) {
                    return Ok(bad("Give the object a name of at most 40 characters."));
                }
                match learn(db, state, name)? {
                    Ok(done) => Json(done).into_response(),
                    Err(problem) => error(StatusCode::CONFLICT, problem),
                }
            }
            (None, Some(Value::Bool(true))) => {
                db.execute("DELETE FROM room_settings WHERE name IN ('drawer', 'drawer_state', 'drawer_lost')", [])?;
                Json(json!({"forgotten": true})).into_response()
            }
            _ => bad("Invalid drawer settings"),
        },
    })
}

pub async fn handle(files: Arc<Files>, req: Request) -> Result<Response, Request> {
    // The phone's own requests are answered by `device.rs`; anyone else learns only that a key is needed.
    let keyed = req.headers().contains_key(header::AUTHORIZATION) && !req.headers().contains_key(header::COOKIE);
    if req.uri().path() == "/api/monitor/node" && !keyed {
        return Ok(error(StatusCode::UNAUTHORIZED, "Monitor device authentication required"));
    }
    let writes = match (req.method(), req.uri().path()) {
        (&Method::GET, PATH | WAVE) => false,
        (&Method::POST, CALIBRATION | ALERTS | DRAWER) => true,
        _ => return Err(req),
    };
    let now = Utc::now();
    let Some(session) = files.web.session(req.headers(), now) else {
        return Ok(error(StatusCode::UNAUTHORIZED, "Authentication required"));
    };
    let path = req.uri().path().to_owned();
    let span = {
        let number = |name| query_param(req.uri().query(), name).flatten().and_then(|text| text.parse::<i64>().ok());
        number("from").zip(number("to")).filter(|(from, to)| *from > 0 && from < to && to - from <= LONGEST)
    };
    let shake = query_param(req.uri().query(), "id").flatten().and_then(|text| text.parse::<i64>().ok());
    let mut body = Map::new();
    if writes {
        let Ok((parts, bytes)) = crate::auth::buffer(req).await else {
            return Ok(error(StatusCode::BAD_REQUEST, "The request is incomplete."));
        };
        body = crate::auth::json_object(&parts.headers, &bytes).unwrap_or_default();
    }
    let (worker, user_id) = (files.clone(), session.user_id);
    let answer = blocking(move || {
        let mut db = open(&worker.db, writes).ok()?;
        let log = |problem: &rusqlite::Error| eprintln!("room: {problem}");
        let user = find_user(&db, user_id)?.filter(|u| u.active);
        Some(match (user, span) {
            (None, _) => error(StatusCode::UNAUTHORIZED, "Authentication required"),
            (Some(user), _) if user.role != "admin" => error(StatusCode::FORBIDDEN, "Administrator access required"),
            _ if writes => {
                let tx = db.transaction().inspect_err(log).ok()?;
                let response = change(&tx, &path, &body).inspect_err(log).ok()?;
                tx.commit().inspect_err(log).ok()?;
                response
            }
            _ if path == WAVE => match shake.map(|id| wave(&db, id)).transpose().inspect_err(log).ok()?.flatten() {
                Some(found) => Json(found).into_response(),
                None => error(StatusCode::NOT_FOUND, "There is no recording of this vibration."),
            },
            (_, Some((from, to))) => Json(show(&db, from, to).inspect_err(log).ok()?).into_response(),
            (_, None) => error(StatusCode::BAD_REQUEST, "Invalid interval"),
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

    /// The same bytes as in the tests of the firmware.
    const PACKET: &str = "011f0403020180510100f3fdd810cd8b010040e20100010000 01ffff070004105d";

    fn packet() -> String {
        PACKET.replace(' ', "")
    }

    fn database() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(TABLES).unwrap();
        db.execute_batch(
            "CREATE TABLE system_alert_settings (id INTEGER, enabled INTEGER); INSERT INTO system_alert_settings VALUES (1, 1);
             CREATE TABLE system_alert_events (id INTEGER PRIMARY KEY, alert_key TEXT, category TEXT, severity TEXT, title TEXT, message TEXT, event_type TEXT, created_at TEXT);",
        )
        .unwrap();
        db
    }

    fn alerts(db: &Connection) -> Vec<String> {
        let mut query = db.prepare("SELECT alert_key FROM system_alert_events ORDER BY id").unwrap();
        query.query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap()
    }

    fn event(kind: u8, sequence: u8, age: u8, data: &str) -> String {
        format!("01{kind:02x}cdab{sequence:02x}000000{age:02x}000000{data:0<24}")
    }

    fn send(db: &Connection, packets: &[String]) -> Value {
        let now = Utc::now().timestamp_millis();
        let items: Vec<Value> = packets.iter().map(|d| json!({"c": 3, "at": now, "d": d})).collect();
        receive(db, &json!({"items": items})).unwrap().unwrap()
    }

    fn field(vector: Vector) -> String {
        vector.iter().map(|v| v.to_le_bytes()).map(|b| format!("{:02x}{:02x}", b[0], b[1])).collect()
    }

    #[test]
    fn reads_the_events_of_the_node() {
        // The same bytes as in the tests of the firmware.
        let light = decode_event(&unhex("0102cdab010000001900000005002c010000000000000000").unwrap()).unwrap();
        assert_eq!(light, Event { boot: 0xabcd, sequence: 1, age: 2500, felt: Felt::Light { before: 5, after: 300 } });
        let moved = decode_event(&unhex(&event(1, 7, 0, "")).unwrap()).unwrap();
        assert_eq!((moved.sequence, moved.felt), (7, Felt::Moved));
        assert_eq!(decode_event(&unhex(&event(3, 1, 0, "ffff02000300")).unwrap()).unwrap().felt, Felt::Field { before: [-1, 2, 3], after: [0, 0, 0] });
        assert_eq!(decode_event(&unhex(&event(9, 1, 0, "")).unwrap()).unwrap().felt, Felt::Other(9));
        assert_eq!(decode_event(&unhex(&event(6, 1, 0, "bd03c9011000")).unwrap()).unwrap().felt, Felt::Loud { strongest: 85.0, usual: 35.0, seconds: 1.6 });
        assert!(decode_event(&[1; 23]).is_none() && decode_event(&[2; 24]).is_none());
    }

    #[test]
    fn an_event_is_one_alert_and_is_confirmed() {
        let db = database();
        let on = event(2, 1, 5, "05002c01");
        let answer = send(&db, &[on.clone()]);
        assert_eq!(answer, json!({"saved": 1, "write": {"c": 4, "d": "cdab01000000"}}));
        assert_eq!(alerts(&db), ["room:light"]);
        // Sent again, turned off, and on again within ten minutes: nothing new for the phone.
        assert_eq!(send(&db, &[on, event(2, 2, 0, "2c010500"), event(2, 3, 0, "05002c01")])["write"]["d"], "cdab03000000");
        assert_eq!(alerts(&db), ["room:light"]);
        assert_eq!(db.query_row("SELECT count(*) FROM room_events", [], |r| r.get::<_, i64>(0)).unwrap(), 3);
        send(&db, &[event(1, 4, 0, "")]);
        assert_eq!(alerts(&db), ["room:light", "room:moved"]);
        // Old news stays in the history only: the phone was away for longer than ten minutes.
        db.execute("DELETE FROM system_alert_events", []).unwrap();
        let old = "0101cdab05000000 e02e0000".replace(' ', "") + &"0".repeat(24);
        send(&db, &[old]);
        assert!(alerts(&db).is_empty());
        set(&db, "alerts", &json!({"light": false})).unwrap();
        send(&db, &[event(2, 6, 0, "05002c01"), event(1, 7, 0, "")]);
        assert_eq!(alerts(&db), ["room:moved"]);
    }

    #[test]
    fn a_loud_noise_is_told_without_the_sound() {
        let db = database();
        // 73 dB is nothing special, and 85 dB between voices is only listed.
        let answer = send(&db, &[event(6, 1, 0, "480390011000"), event(6, 2, 0, "bd0391021000")]);
        assert_eq!((alerts(&db).len(), &answer["write"]["d"]), (0, &json!("cdab02000000")));
        assert_eq!(db.query_row("SELECT count(*) FROM room_events", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
        send(&db, &[event(6, 3, 0, "bd03c9011000"), event(6, 4, 0, "bd03c9011000")]);
        assert_eq!(alerts(&db), ["room:loud"]);
        let message: String = db.query_row("SELECT message FROM system_alert_events", [], |r| r.get(0)).unwrap();
        assert!(message.ends_with("85 dB for 2 s; the usual was 35 dB. The sound itself is not kept."), "{message}");
    }

    #[test]
    fn recognised_sounds_are_listed_and_only_two_are_alerts() {
        let db = database();
        assert_eq!(decode_event(&unhex(&event(7, 1, 0, "025fbd03")).unwrap()).unwrap().felt, Felt::Heard { what: Sound::SmokeAlarm, percent: 95, level: 85.0 });
        assert_eq!(decode_event(&unhex(&event(7, 1, 0, "0963")).unwrap()).unwrap().felt, Felt::Other(7));
        send(&db, &[event(7, 1, 0, "015fbd03"), event(7, 2, 0, "025fbd03"), event(7, 3, 0, "035fbd03"), event(7, 4, 0, "025fbd03")]);
        assert_eq!(alerts(&db), ["room:smoke", "room:glass"]);
        assert_eq!(db.query_row("SELECT group_concat(kind) FROM room_events", [], |r| r.get::<_, String>(0)).unwrap(), "voice,smoke,glass,smoke");
        // Somebody washes the dishes: 57 dB for ten minutes.
        let db = database();
        let now = Utc::now().timestamp();
        db.execute("INSERT INTO room_minutes (at, samples, usb, sound, loudest) VALUES (?1, 6, 1, 500000, 70)", [now / 60 * 60 - 300]).unwrap();
        send(&db, &[event(7, 1, 0, "0360bd03"), event(7, 2, 0, "0363bd03")]);
        assert!(alerts(&db).is_empty());
        assert_eq!(db.query_row("SELECT group_concat(data_json) FROM room_events", [], |r| r.get::<_, String>(0)).unwrap(), r#"{"level":85.0,"percent":99}"#);
    }

    #[test]
    fn levels_are_averaged_as_energy_and_the_loudest_is_kept() {
        let mut db = database();
        // As it was before the microphone.
        db.execute_batch("DROP TABLE room_minutes; CREATE TABLE room_minutes (at INTEGER PRIMARY KEY, samples INTEGER NOT NULL, usb REAL NOT NULL,
                          temperature REAL, humidity REAL, pressure REAL, gas REAL, light REAL, battery REAL);").unwrap();
        prepare(&db).unwrap();
        prepare(&db).unwrap();
        let now = Utc::now().timestamp() / 60 * 60 - 120;
        let item = |second: i64, levels: &str| json!({"c": 2, "at": (now + second) * 1000, "d": format!("03ff{}{}{levels}", &packet()[4..], "0".repeat(24))});
        // Two levels 20 dB apart are together 3 dB below the higher one, not in the middle.
        receive(&db, &json!({"items": [item(0, "9001f401"), item(10, "5802bc02"), {"c": 2, "at": (now + 20) * 1000, "d": packet()}]})).unwrap();
        let point = show(&db, now - 60, now + 60).unwrap()["points"][0].clone();
        assert_eq!((&point[7], &point[8]), (&json!(46.3), &json!(59.3)));
        thin(&mut db, now + KEEP_MINUTES + 2 * QUARTER).unwrap();
        let kept = show(&db, now - QUARTER, now + 60).unwrap()["points"][0].clone();
        assert_eq!((&kept[7], &kept[8]), (&json!(46.3), &json!(59.3)));
    }

    #[test]
    fn the_drawer_is_known_by_its_magnet() {
        let db = database();
        let (closed, open): (Vector, Vector) = ([-200, 100, 900], [-210, 90, 450]);
        let feel = |sequence: u8, to: Vector| send(&db, &[event(3, sequence, 0, &(field([0; 3]) + &field(to)))]);
        feel(1, open);
        assert!(alerts(&db).is_empty(), "nothing was learned");
        let now = |field: Vector| {
            let reading = json!({"at": Utc::now().timestamp(), "field": field}).to_string();
            db.execute("UPDATE room_state SET reading_json = ?1", [reading]).unwrap();
        };
        assert!(learn(&db, "closed", None).unwrap().is_err(), "no field yet");
        now(closed);
        assert!(learn(&db, "closed", Some("Headphones")).unwrap().is_ok());
        now([-200, 100, 800]);
        assert!(learn(&db, "open", None).unwrap().is_err(), "too much alike");
        now(open);
        assert_eq!(learn(&db, "open", None).unwrap().unwrap()["difference"], 45.0);
        feel(2, [-190, 110, 880]);
        assert_eq!(setting(&db, "drawer_state").unwrap(), "closed");
        assert!(alerts(&db).is_empty());
        feel(3, [-200, 95, 680]);
        assert_eq!(setting(&db, "drawer_state").unwrap(), "closed", "halfway is not open");
        feel(4, [-205, 95, 470]);
        assert_eq!(alerts(&db), ["room:drawer"]);
        let title: String = db.query_row("SELECT title FROM system_alert_events", [], |r| r.get(0)).unwrap();
        assert_eq!(title, "Headphones: no longer in place");
        // The node was turned around: its field no longer tells anything, until it is back in its place.
        feel(5, closed);
        send(&db, &[event(1, 6, 0, "")]);
        feel(7, [900, 90, 100]);
        assert_eq!(setting(&db, "drawer_state").unwrap(), "closed");
        feel(8, [-205, 100, 890]);
        assert_eq!(setting(&db, "drawer_lost").unwrap(), false);
        let kinds: Vec<String> = db.prepare("SELECT kind FROM room_events WHERE boot IS NULL ORDER BY id").unwrap().query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap();
        assert_eq!(kinds, ["drawer_closed", "drawer_open", "drawer_closed"]);
    }

    fn words(values: &[u16]) -> String {
        values.iter().map(|v| v.to_le_bytes()).map(|b| format!("{:02x}{:02x}", b[0], b[1])).collect()
    }

    fn phone(db: &Connection, kind: u64, at: i64, data: &str) -> Value {
        receive(db, &json!({"items": [{"c": kind, "at": at, "d": data}]})).unwrap().unwrap()
    }

    #[test]
    fn only_a_vibration_felt_by_both_is_a_possible_earthquake() {
        let db = database();
        let now = Utc::now().timestamp_millis();
        // The desk alone, then the shelf of the phone alone, ten seconds after the desk was still again.
        let at = |sequence: u8, age: i64| format!("0104cdab{sequence:02x}000000{}{}", words(&[(age / 100) as u16, 0]), words(&[43, 0, 0, 0, 0, 0]));
        let still = |sequence: u8, began: u8| format!("0105cdab{sequence:02x}00000000000000{}", words(&[210, 40, 50, u16::from(began), 0, 0]));
        send(&db, &[at(1, 40_000), still(2, 1)]);
        phone(&db, PHONE_BEGAN, now - 25_000, &words(&[20]));
        phone(&db, PHONE_ENDED, now - 25_000, &words(&[95, 12, 40]));
        assert!(alerts(&db).is_empty());
        let row: (f64, f64, i64) = db
            .query_row("SELECT horizontal, vertical, duration_ms FROM room_shakes WHERE source = 'node'", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap();
        assert_eq!(row, (21.0, 4.0, 5000));

        // Both: the phone feels the first waves, the node only the strong ones, eight seconds later.
        phone(&db, PHONE_BEGAN, now - 12_000, &words(&[20]));
        assert!(alerts(&db).is_empty());
        send(&db, &[at(3, 4_000)]);
        assert_eq!(alerts(&db), ["room:earthquake"]);
        // Sent again, and a second strong part of the same earthquake.
        send(&db, &[at(3, 4_000), at(4, 1_000)]);
        assert_eq!(alerts(&db), ["room:earthquake"]);
        let quakes: Vec<(i64, String)> =
            db.prepare("SELECT at_ms, state FROM room_quakes").unwrap().query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().collect::<Result<_, _>>().unwrap();
        assert_eq!(quakes, [(now - 12_000, "waiting".to_owned())]);
        assert_eq!(db.query_row("SELECT count(*) FROM room_shakes WHERE quake_id IS NOT NULL", [], |r| r.get::<_, i64>(0)).unwrap(), 3);
    }

    #[test]
    fn the_catalogue_confirms_it_later() {
        let db = database();
        let felt = Utc::now().timestamp_millis() - 60_000;
        db.execute("INSERT INTO room_quakes (at_ms) VALUES (?1)", [felt]).unwrap();
        let quake = |id: &str, before: i64, magnitude: f64| Listed {
            id: id.into(),
            at: DateTime::from_timestamp_millis(felt - before).unwrap(),
            magnitude,
            region: "Romania".into(),
        };
        // Too long before, and one that came after it was felt.
        let now = felt + 60_000;
        assert!(confirm(&db, &[quake("old", 600_000, 6.0), quake("later", -30_000, 5.0)], now).unwrap().is_empty());
        assert!(alerts(&db).is_empty());
        let state = || db.query_row("SELECT state FROM room_quakes", [], |r| r.get::<_, String>(0)).unwrap();
        assert_eq!(state(), "waiting");
        assert!(confirm(&db, &[], felt + UNLISTED_AFTER_MS + 1).unwrap().is_empty());
        assert_eq!(state(), "unlisted");
        // It can still appear in the catalogue later.
        let listed = [quake("small", 40_000, 3.1), quake("right", 45_000, 5.2)];
        assert_eq!(confirm(&db, &listed, now).unwrap(), ["right"]);
        assert_eq!((state().as_str(), alerts(&db)), ("confirmed", vec!["room:earthquake:confirmed".to_owned()]));
        assert_eq!(confirm(&db, &listed, now).unwrap(), ["right"], "remembered at the next check");
        assert_eq!(alerts(&db).len(), 1, "announced only once");
        let title: String = db.query_row("SELECT title FROM system_alert_events", [], |r| r.get(0)).unwrap();
        assert_eq!(title, "Earthquake confirmed: M 5.2, Romania");
    }

    #[test]
    fn a_wave_is_put_together_from_its_parts() {
        let db = database();
        let now = Utc::now().timestamp_millis();
        let begin = format!("0104cdab0100000000000000{}", words(&[43, 0, 0, 0, 0, 0]));
        let end = format!("0105cdab0200000000000000{}", words(&[210, 40, 50, 1, 0, 9]));
        send(&db, &[begin, end]);
        let part = |part: u16, samples: std::ops::Range<u16>| {
            let values: Vec<u16> = samples.flat_map(|n| [n, 65535, 10_000]).collect();
            format!("cdab02000000{}{}", words(&[part, 2]), words(&values))
        };
        // Out of order and one of them twice.
        for data in [part(1, 7..9), part(1, 7..9)] {
            phone(&db, NODE_WAVE, now, &data);
        }
        let id: i64 = db.query_row("SELECT id FROM room_shakes", [], |r| r.get(0)).unwrap();
        assert!(wave(&db, id).unwrap().is_none());
        phone(&db, NODE_WAVE, now, &part(0, 0..7));
        let found = wave(&db, id).unwrap().unwrap();
        assert_eq!(found["tenths_mg"], json!([[0, 1, 2, 3, 4, 5, 6, 7, 8], [-1, -1, -1, -1, -1, -1, -1, -1, -1], vec![10_000; 9]]));
        assert_eq!(db.query_row("SELECT count(*) FROM room_wave_parts", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
        for bad in [String::new(), "cdab".into(), part(2, 0..1), part(0, 0..8)] {
            phone(&db, NODE_WAVE, now, &bad);
        }
        assert_eq!(db.query_row("SELECT count(*) FROM room_wave_parts", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
        // The wave of the phone comes in one piece.
        phone(&db, PHONE_BEGAN, now - 90_000, &words(&[20]));
        assert_eq!(phone(&db, PHONE_WAVE, now - 90_000, &words(&[1, 2, 3, 4, 5, 6]))["saved"], 1);
        assert_eq!(phone(&db, PHONE_WAVE, now - 90_000, &words(&[1, 2]))["saved"], 0);
        assert_eq!(wave(&db, id + 1).unwrap().unwrap()["tenths_mg"], json!([[1, 4], [2, 5], [3, 6]]));
    }

    #[test]
    fn silence_battery_and_bad_air_are_noticed() {
        let db = database();
        let now = Utc::now().timestamp() / 60 * 60;
        assert!(watch(&db, now, 100).unwrap().troubles.is_empty(), "there is no node");
        let heard = |at: i64| db.execute("UPDATE room_state SET last_at = ?1", [at * 1000]).unwrap();
        let keys = |found: Watch| found.troubles.iter().map(|t| t.key).collect::<Vec<_>>();
        let minute = |at: i64, usb: i64, humidity: i64, gas: i64, battery: i64| {
            db.execute("INSERT OR REPLACE INTO room_minutes (at, samples, usb, temperature, humidity, pressure, gas, light, battery) VALUES (?1, 6, ?2, 22, ?3, 1000, ?4, 5, ?5)", [at, usb, humidity, gas, battery]).unwrap();
        };
        heard(now - 320);
        let found = watch(&db, now, 100).unwrap();
        assert!(found.revive && found.troubles.is_empty());
        heard(now - 660);
        assert_eq!(keys(watch(&db, now, 100).unwrap()), ["room:offline"]);
        assert!(watch(&db, now, 3).unwrap().troubles.is_empty(), "the server has just started");
        heard(now);
        minute(now - 60, 0, 45, 50_000, 18);
        assert_eq!(keys(watch(&db, now, 100).unwrap()), ["room:battery"]);
        minute(now - 60, 0, 45, 50_000, 23);
        assert_eq!(keys(watch(&db, now, 100).unwrap()), ["room:battery"], "does not come and go");
        minute(now - 60, 1, 45, 50_000, 23);
        assert!(watch(&db, now, 100).unwrap().troubles.is_empty(), "it is charging");
        for back in 1..=30 {
            minute(now - back * 60, 1, 74, 50_000, 60);
        }
        watch(&db, now, 100).unwrap();
        watch(&db, now, 100).unwrap();
        assert_eq!(alerts(&db), ["room:airing"], "once in three hours");
    }

    #[test]
    fn reads_the_packet_of_the_node() {
        let reading = decode(&unhex(&packet()).unwrap()).unwrap();
        assert_eq!(
            reading,
            Reading {
                sequence: 0x0102_0304,
                uptime: 86400,
                usb: true,
                air: Some((-5.25, 43.12, 1013.25)),
                gas: Some(123_456.0),
                light: Some([1, 256, 65535, 7]),
                battery: Some((4100, 93)),
                field: None,
                lies: None,
                sound: None,
            }
        );
        // Version 2 adds the field and how the node lies.
        let second = decode(&unhex(&format!("027f{}d4fe0c00e803fbff0200e603", &packet()[4..])).unwrap()).unwrap();
        assert_eq!((second.sequence, second.field, second.lies), (0x0102_0304, Some([-300, 12, 1000]), Some([-5, 2, 998])));
        // Version 3 adds how loud it was; the same bytes are in the tests of the firmware.
        let third = decode(&unhex(&format!("03ff{}d4fe0c00e803fbff0200e6038101d102", &packet()[4..])).unwrap()).unwrap();
        assert_eq!((third.field, third.lies, third.sound), (second.field, second.lies, Some((27.8, 61.4))));
        let mut other = unhex(&packet()).unwrap();
        other[0] = 2;
        assert!(decode(&other).is_none() && decode(&other[..32]).is_none());
        (other[0], other[1]) = (1, 0);
        let empty = decode(&other).unwrap();
        assert!(!empty.usb && empty.air.is_none() && empty.gas.is_none() && empty.light.is_none() && empty.battery.is_none());
        assert!(unhex("0g").is_none() && unhex("abc").is_none() && unhex("é0").is_none());
    }

    #[test]
    fn a_minute_is_an_average_and_nothing_counts_twice() {
        let db = database();
        let now = Utc::now().timestamp() / 60 * 60 - 120;
        let item = |second: i64, light: &str| json!({"c": 2, "at": (now + second) * 1000, "d": packet().replacen("0001ffff", light, 1)});
        let body = json!({"items": [item(0, "6400ffff"), item(10, "c800ffff")], "rssi": -50});
        assert_eq!(receive(&db, &body).unwrap(), Some(json!({"saved": 2})));
        // The phone did not get the answer and sends the same again.
        assert_eq!(receive(&db, &body).unwrap(), Some(json!({"saved": 0})));
        let row: (i64, f64, f64) = db.query_row("SELECT samples, light, temperature FROM room_minutes", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap();
        assert_eq!(row, (2, 150.0, -5.25));
        let strange = json!({"items": [{"c": 9, "at": (now + 20) * 1000, "d": "00"}, {"c": 2, "at": 5, "d": packet()}, {"c": 2, "at": (now + 30) * 1000, "d": "zz"}]});
        assert_eq!(receive(&db, &strange).unwrap(), Some(json!({"saved": 0})));
        for bad in [json!({}), json!({"items": [{"at": 1}]}), json!({"items": vec![item(0, "0001ffff"); MAX_ITEMS + 1]})] {
            assert_eq!(receive(&db, &bad).unwrap(), None);
        }
    }

    #[test]
    fn calibration_corrects_the_temperature_and_the_humidity() {
        let db = database();
        let now = Utc::now().timestamp();
        assert_eq!(calibrate(&db, 22.0).unwrap(), None, "nothing measured yet");
        db.execute("INSERT INTO room_minutes (at, samples, usb, temperature, humidity, pressure, gas, light, battery) VALUES (?1, 6, 1, 25, 40, 1000, 5000, 9, 50)", [now / 60 * 60]).unwrap();
        assert_eq!(calibrate(&db, 5.0).unwrap(), None, "not believable");
        assert_eq!(calibrate(&db, 22.0).unwrap(), Some(json!({"offset": 3.0, "usb": true})));
        let shown = show(&db, now - 3600, now + 60).unwrap();
        assert_eq!(shown["points"][0][1], 22.0);
        let humidity = shown["points"][0][2].as_f64().unwrap();
        assert!((47.0..49.0).contains(&humidity), "{humidity}");
        assert_eq!((&shown["air"]["state"], &shown["online"]), (&json!("learning"), &json!(false)));
    }

    #[test]
    fn old_minutes_become_quarters_only_once() {
        let mut db = database();
        let now = 1_800_000_000;
        let old = (now - KEEP_MINUTES) / QUARTER * QUARTER - QUARTER;
        for minute in 0..15 {
            db.execute("INSERT INTO room_minutes (at, samples, usb, temperature, humidity, pressure, gas, light, battery) VALUES (?1, 6, 1, ?2, 40, 1000, NULL, 9, 50)", params![old + minute * 60, minute as f64]).unwrap();
        }
        db.execute("INSERT INTO room_minutes (at, samples, usb, temperature, humidity, pressure, gas, light, battery) VALUES (?1, 6, 1, 20, 40, 1000, NULL, 9, 50)", [now - 60]).unwrap();
        assert_eq!(thin(&mut db, now).unwrap(), 14);
        assert_eq!(thin(&mut db, now).unwrap(), 0);
        let row: (i64, i64, f64) = db.query_row("SELECT at, samples, temperature FROM room_minutes ORDER BY at", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap();
        assert_eq!(row, (old, 90, 7.0));
        assert_eq!(db.query_row("SELECT count(*) FROM room_minutes", [], |r| r.get::<_, i64>(0)).unwrap(), 2);
    }

    #[test]
    fn the_air_is_compared_with_the_usual_air_of_the_room() {
        let db = database();
        let now = 1_800_000_000;
        for minute in 0..800 {
            db.execute("INSERT INTO room_minutes (at, samples, usb, temperature, humidity, pressure, gas, light, battery) VALUES (?1, 6, 1, 20, 40, 1000, 50000, 9, 50)", [now - 3600 - minute * 60]).unwrap();
        }
        assert_eq!(air(&db, now).unwrap()["state"], "unknown");
        db.execute("INSERT INTO room_minutes (at, samples, usb, temperature, humidity, pressure, gas, light, battery) VALUES (?1, 6, 1, 20, 40, 1000, 20000, 9, 50)", [now - 60]).unwrap();
        assert_eq!(air(&db, now).unwrap(), json!({"state": "worse", "ratio": 0.4, "usual": 50000.0}));
    }
}
