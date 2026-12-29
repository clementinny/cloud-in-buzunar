//! The room, measured by the sensor node (a Thingy:53, see `firmware/thingy53`).
//!
//!   `POST /api/monitor/node`            packets of the node, from the phone that hears it (device token)
//!   `GET  /api/room?from=<s>&to=<s>`    the last reading and the history, administrators only
//!   `POST /api/room/calibration`        `{"celsius": 22.5}`: what a real thermometer shows now
//!
//! The phone passes the packets on as they came, so a new kind of packet needs no new app.
//! One row is kept for each minute, and after a month one for each quarter of an hour.

use crate::files::{Files, blocking, error, find_user, open, query_param, refresh};
use axum::{
    Json,
    extract::Request,
    http::{HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use chrono::Utc;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::{path::Path, sync::Arc, time::Duration};

const PATH: &str = "/api/room";
const CALIBRATION: &str = "/api/room/calibration";
/// Characteristic `7b0c0002-…` of the node.
const READING: u64 = 2;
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
    battery REAL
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
INSERT OR IGNORE INTO room_state (id) VALUES (1);";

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
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if text.len() % 2 != 0 || text.len() > 1024 || !text.is_ascii() {
        return None;
    }
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok()).collect()
}

/// The packet is described in `firmware/thingy53/README.md`.
fn decode(b: &[u8]) -> Option<Reading> {
    if b.len() != 33 || b[0] != 1 {
        return None;
    }
    let u16_at = |i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
    let u32_at = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    let has = |flag: u8| b[1] & flag != 0;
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
    })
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
    let columns = ["usb", "temperature", "humidity", "pressure", "gas", "light", "battery"].map(mean).join(", ");
    db.prepare_cached(&format!(
        "INSERT INTO room_minutes (at, samples, usb, temperature, humidity, pressure, gas, light, battery)
         VALUES (?1, 1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT (at) DO UPDATE SET {columns}, samples = samples + 1"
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
    ])?;
    Ok(())
}

/// Saves what the phone heard. `None`: the request is not valid. Packets that came before are skipped.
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
    let (mut saved, mut newest) = (0, None);
    for item in items {
        let (Some(at), Some(kind), Some(data)) = (item["at"].as_i64(), item["c"].as_u64(), item["d"].as_str()) else {
            return Ok(None);
        };
        if at <= last || kind != READING || !(now - OLDEST..=now + EARLY).contains(&(at / 1000)) {
            continue;
        }
        if let Some(reading) = unhex(data).and_then(|bytes| decode(&bytes)) {
            save(db, at / 1000, &reading)?;
            (saved, last, newest) = (saved + 1, at, Some(reading));
        }
    }
    let reading = newest.map(|r| {
        json!({"at": last / 1000, "number": r.sequence, "uptime": r.uptime, "usb": r.usb, "temperature": r.air.map(|a| a.0),
               "humidity": r.air.map(|a| a.1), "pressure": r.air.map(|a| a.2), "gas": r.gas, "light": r.light, "battery_mv": r.battery.map(|b| b.0)})
        .to_string()
    });
    db.execute(
        "UPDATE room_state SET last_at = ?1, contact_at = ?2, rssi = coalesce(?3, rssi), reading_json = coalesce(?4, reading_json) WHERE id = 1",
        params![last, now, rssi, reading],
    )?;
    Ok(Some(json!({"saved": saved})))
}

/// Old minutes become quarters of an hour.
fn thin(db: &mut Connection, now: i64) -> rusqlite::Result<usize> {
    let before = (now - KEEP_MINUTES) / QUARTER * QUARTER;
    let tx = db.transaction()?;
    tx.execute(
        "INSERT OR REPLACE INTO room_minutes
         SELECT at / ?2 * ?2, sum(samples), avg(usb), avg(temperature), avg(humidity), avg(pressure), avg(gas), avg(light), avg(battery)
         FROM room_minutes WHERE at < ?1 AND at / ?2 IN (SELECT at / ?2 FROM room_minutes WHERE at < ?1 AND at % ?2 <> 0)
         GROUP BY at / ?2",
        [before, QUARTER],
    )?;
    let gone = tx.execute("DELETE FROM room_minutes WHERE at < ?1 AND at % ?2 <> 0", [before, QUARTER])?;
    tx.commit()?;
    Ok(gone)
}

pub fn start(data: &Path) {
    let path = data.join("cloud-in-buzunar.sqlite3");
    if let Err(problem) = open(&path, true).and_then(|db| db.execute_batch(TABLES)) {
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
        "SELECT at / ?3 * ?3, avg(usb), avg(temperature), avg(humidity), avg(pressure), avg(gas), avg(light), avg(battery)
         FROM room_minutes WHERE at >= ?1 AND at < ?2 GROUP BY at / ?3 ORDER BY 1",
    )?;
    let points = query
        .query_map([from, to, step], |r| {
            let usb: f64 = r.get(1)?;
            let raw: (Option<f64>, Option<f64>) = (r.get(2)?, r.get(3)?);
            let air = raw.0.zip(raw.1).map(|(t, h)| corrected(t, h, offset(usb)));
            let number = |i: usize, places: i32| r.get::<_, Option<f64>>(i).map(|v| v.map(|v| round(v, places)));
            Ok(json!([r.get::<_, i64>(0)?, air.map(|a| round(a.0, 2)), air.map(|a| round(a.1, 1)), number(4, 1)?, number(5, 0)?, number(6, 0)?, number(7, 0)?]))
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
    let first: Option<i64> = db.query_row("SELECT min(at) FROM room_minutes", [], |r| r.get(0))?;
    Ok(json!({
        "now": now, "step": step, "first": first, "points": points, "last": last, "rssi": rssi, "contact_at": contact,
        "online": last["at"].as_i64().is_some_and(|at| now - at <= SILENT), "air": air(db, now)?,
        "calibrated": {"usb": on_usb.is_some(), "battery": on_battery.is_some()},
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

pub async fn handle(files: Arc<Files>, req: Request) -> Result<Response, Request> {
    // The phone's own requests are answered by `device.rs`; anyone else learns only that a key is needed.
    let keyed = req.headers().contains_key(header::AUTHORIZATION) && !req.headers().contains_key(header::COOKIE);
    if req.uri().path() == "/api/monitor/node" && !keyed {
        return Ok(error(StatusCode::UNAUTHORIZED, "Monitor device authentication required"));
    }
    let writes = match (req.method(), req.uri().path()) {
        (&Method::GET, PATH) => false,
        (&Method::POST, CALIBRATION) => true,
        _ => return Err(req),
    };
    let now = Utc::now();
    let Some(session) = files.web.session(req.headers(), now) else {
        return Ok(error(StatusCode::UNAUTHORIZED, "Authentication required"));
    };
    let span = {
        let number = |name| query_param(req.uri().query(), name).flatten().and_then(|text| text.parse::<i64>().ok());
        number("from").zip(number("to")).filter(|(from, to)| *from > 0 && from < to && to - from <= LONGEST)
    };
    let mut celsius = None;
    if writes {
        let Ok((parts, body)) = crate::auth::buffer(req).await else {
            return Ok(error(StatusCode::BAD_REQUEST, "The request is incomplete."));
        };
        celsius = crate::auth::json_object(&parts.headers, &body).and_then(|p| p.get("celsius")?.as_f64()).filter(|c| (-30.0..=60.0).contains(c));
    }
    let (worker, user_id) = (files.clone(), session.user_id);
    let answer = blocking(move || {
        let db = open(&worker.db, writes).ok()?;
        let log = |problem: &rusqlite::Error| eprintln!("room: {problem}");
        let user = find_user(&db, user_id)?.filter(|u| u.active);
        Some(match (user, writes, span, celsius) {
            (None, ..) => error(StatusCode::UNAUTHORIZED, "Authentication required"),
            (Some(user), ..) if user.role != "admin" => error(StatusCode::FORBIDDEN, "Administrator access required"),
            (_, false, Some((from, to)), _) => Json(show(&db, from, to).inspect_err(log).ok()?).into_response(),
            (_, false, None, _) => error(StatusCode::BAD_REQUEST, "Invalid interval"),
            (_, true, _, None) => error(StatusCode::BAD_REQUEST, "Write the temperature shown by the thermometer, in °C."),
            (_, true, _, Some(celsius)) => match calibrate(&db, celsius).inspect_err(log).ok()? {
                Some(done) => Json(done).into_response(),
                None => error(StatusCode::CONFLICT, "The sensor sent nothing in the last minutes, or the difference is over 15 °C."),
            },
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
        db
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
            }
        );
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
        db.execute("INSERT INTO room_minutes VALUES (?1, 6, 1, 25, 40, 1000, 5000, 9, 50)", [now / 60 * 60]).unwrap();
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
            db.execute("INSERT INTO room_minutes VALUES (?1, 6, 1, ?2, 40, 1000, NULL, 9, 50)", params![old + minute * 60, minute as f64]).unwrap();
        }
        db.execute("INSERT INTO room_minutes VALUES (?1, 6, 1, 20, 40, 1000, NULL, 9, 50)", [now - 60]).unwrap();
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
            db.execute("INSERT INTO room_minutes VALUES (?1, 6, 1, 20, 40, 1000, 50000, 9, 50)", [now - 3600 - minute * 60]).unwrap();
        }
        assert_eq!(air(&db, now).unwrap()["state"], "unknown");
        db.execute("INSERT INTO room_minutes VALUES (?1, 6, 1, 20, 40, 1000, 20000, 9, 50)", [now - 60]).unwrap();
        assert_eq!(air(&db, now).unwrap(), json!({"state": "worse", "ratio": 0.4, "usual": 50000.0}));
    }
}
