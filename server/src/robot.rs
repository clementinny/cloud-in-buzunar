//! The rover: a small robot at home that is seen and driven from here. Administrators only.
//!
//!   `GET  /api/robot`         paired or not, what it said last and its battery over the last day
//!   `POST /api/robot/pair`    `{}` → `{"code"}` to paste into the robot's own page; replaces the old key
//!   `POST /api/robot/forget`  the key no longer works
//!   `GET  /api/robot/drive`   WebSocket of the page
//!   `GET  /api/robot/link`    WebSocket of the robot, with its key
//!
//! The robot connects to the server, never the other way round. This module only passes on what is
//! on the short list in `command`; the robot checks it again, and its own safety rules (the edge of
//! the table, a stuck track, the battery) cannot be changed from here. A driving command carries the
//! robot's clock as the page last saw it, so that the robot drops a command that arrives late.
//! Pictures are asked for one by one by the page: nobody watching means that the camera is off.

use crate::{
    files::{Files, blocking, error, find_user, open, refresh},
    ws::{self, Message},
};
use axum::{
    Json,
    extract::Request,
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use chrono::Utc;
use rusqlite::{Connection, OptionalExtension as _, params};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::{
    net::{IpAddr, Ipv4Addr, UdpSocket},
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, watch};

const PING: Duration = Duration::from_secs(5);
const SILENT: Duration = Duration::from_secs(15);
const CHECK_ACCESS: Duration = Duration::from_secs(60);
/// A page left open does not keep the camera on for ever.
const IDLE: Duration = Duration::from_secs(10 * 60);
const MAX_STATUS: usize = 600;
const MAX_PICTURE: usize = 200_000;
const MAX_COMMAND: usize = 40;
const SAMPLE: i64 = 300;
const KEEP: i64 = 30 * 86400;

/// Codes for the page: why it was closed.
const REPLACED: u16 = 4001;
const LEFT_OPEN: u16 = 4002;
const NO_ACCESS: u16 = 4003;

const EXPRESSIONS: [&str; 9] = ["neutru", "bucuros", "curios", "somnoros", "suparat", "speriat", "trist", "mirat", "hotarat"];
const GESTURES: [&str; 8] = ["salut", "bucurie", "da", "curios", "intinde", "prinde", "lasa", "odihna"];

const TABLES: &str = "
CREATE TABLE IF NOT EXISTS robot (id INTEGER PRIMARY KEY CHECK (id = 1), key_hash TEXT NOT NULL, paired_at INTEGER NOT NULL, seen_at INTEGER);
CREATE TABLE IF NOT EXISTS robot_samples (at INTEGER PRIMARY KEY, battery INTEGER NOT NULL, charging INTEGER NOT NULL);";

type Picture = Arc<Vec<u8>>;

struct Link {
    number: u64,
    commands: mpsc::Sender<String>,
}

struct Viewer {
    number: u64,
    /// Dropping it ends the connection of the page.
    _stop: watch::Sender<()>,
}

struct Hub {
    link: Option<Link>,
    viewer: Option<Viewer>,
    count: u64,
    status: watch::Sender<Option<Arc<str>>>,
    picture: watch::Sender<Option<Picture>>,
}

static HUB: Mutex<Option<Hub>> = Mutex::new(None);

fn hub<T>(work: impl FnOnce(&mut Hub) -> T) -> T {
    let mut hub = HUB.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    work(hub.get_or_insert_with(|| Hub { link: None, viewer: None, count: 0, status: watch::channel(None).0, picture: watch::channel(None).0 }))
}

/// To the robot, if it is connected and keeps up. What does not fit is dropped, not kept for later.
fn tell(text: &str) -> bool {
    hub(|hub| hub.link.as_ref().is_some_and(|link| link.commands.try_send(text.to_owned()).is_ok()))
}

// ------------------------------------------------------------- what may pass

fn whole(text: &str, from: i64, to: i64) -> bool {
    let digits = text.strip_prefix('-').unwrap_or(text);
    (1..=10).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit()) && text.parse::<i64>().is_ok_and(|n| (from..=to).contains(&n))
}

/// Not on the list, although the robot's own page has them: the microphone, driving without the
/// rule for unseen ground, the calibration and clearing a fault. Those need somebody next to it.
fn command(text: &str) -> bool {
    match text.split(' ').collect::<Vec<_>>()[..] {
        ["S" | "D" | "Z" | "W" | "cadru"] => true,
        ["M", speed, turn, clock] => whole(speed, -200, 200) && whole(turn, -4000, 4000) && whole(clock, 0, i64::from(u32::MAX)),
        ["N", angle] => whole(angle, -16, 35),
        ["E", name] => EXPRESSIONS.contains(&name),
        ["G", name] => GESTURES.contains(&name),
        _ => false,
    }
}

/// Whole numbers or nothing, under exactly these names: the page may rely on it.
fn status(text: &str) -> Option<Value> {
    const NAMES: [&str; 15] = ["t", "s", "r", "k", "b", "mv", "c", "d", "x", "a", "v", "vm", "tc", "h", "l"];
    let value: Value = serde_json::from_str(text).ok()?;
    let object = value.as_object().filter(|o| o.len() == NAMES.len())?;
    let fine = |name: &str| match object.get(name) {
        Some(Value::Null) => matches!(name, "tc" | "l"),
        Some(number) => number.as_i64().is_some_and(|n| n.abs() <= i64::from(u32::MAX)),
        None => false,
    };
    (NAMES.iter().all(|name| fine(name)) && object["b"].as_i64().is_some_and(|b| (0..=100).contains(&b))).then_some(value)
}

// ---------------------------------------------------------------- database

fn prepare(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(TABLES)
}

pub fn start(data: &Path) {
    if let Err(problem) = open(&data.join("cloud-in-buzunar.sqlite3"), true).and_then(|db| prepare(&db)) {
        eprintln!("robot: {problem}");
    }
}

fn hash(key: &str) -> String {
    format!("{:x}", Sha256::digest(key.as_bytes()))
}

fn known(db: &Connection, key: &str) -> rusqlite::Result<bool> {
    let kept: Option<String> = db.query_row("SELECT key_hash FROM robot WHERE id = 1", [], |r| r.get(0)).optional()?;
    let given = hash(key);
    Ok(kept.is_some_and(|kept| kept.len() == given.len() && kept.bytes().zip(given.bytes()).fold(0, |all, (a, b)| all | (a ^ b)) == 0))
}

fn sample(db: &Connection, now: i64, status: &Value) -> rusqlite::Result<()> {
    db.execute("UPDATE robot SET seen_at = ?1 WHERE id = 1", [now])?;
    // While the head cannot hear the body, the battery is not known.
    if status["a"] == 1 {
        db.execute(
            "INSERT OR REPLACE INTO robot_samples (at, battery, charging) VALUES (?1, ?2, ?3)",
            params![now - now % SAMPLE, status["b"].as_i64(), status["c"].as_i64()],
        )?;
    }
    db.execute("DELETE FROM robot_samples WHERE at < ?1", [now - KEEP])?;
    Ok(())
}

fn show(db: &Connection, now: i64) -> rusqlite::Result<Value> {
    let robot = db.query_row("SELECT paired_at, seen_at FROM robot WHERE id = 1", [], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<i64>>(1)?))).optional()?;
    let mut rows = db.prepare("SELECT at, battery, charging FROM robot_samples WHERE at >= ?1 ORDER BY at")?;
    let battery = rows
        .query_map([now - 86400], |r| Ok(json!([r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?])))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let (online, last) = hub(|hub| (hub.link.is_some(), hub.status.borrow().clone()));
    let last = last.and_then(|text| serde_json::from_str::<Value>(&text).ok());
    let status = last.filter(|_| online);
    Ok(json!({"paired": robot.is_some(), "paired_at": robot.map(|r| r.0), "seen_at": robot.and_then(|r| r.1), "online": online,
        "status": status, "battery": battery, "now": now}))
}

// ----------------------------------------------------------------- pairing

/// `NAME=value` as `printf %q` writes it.
fn setting(config: &str, name: &str) -> Option<String> {
    let line = config.lines().find_map(|line| line.strip_prefix(name)?.strip_prefix('='))?;
    Some(line.replace('\\', "").trim_matches('\'').to_owned())
}

/// The robot stays at home, so it needs the address in the home network, one that the certificate has.
fn address(config: &str, here: Option<Ipv4Addr>) -> Option<(String, u16)> {
    let hosts = format!("{} {}", setting(config, "HTTPS_HOST")?, setting(config, "HTTPS_ADDITIONAL_HOSTS").unwrap_or_default());
    let home = |host: &&str| host.parse::<Ipv4Addr>().is_ok_and(|ip| ip.is_private());
    let own = here.map(|ip| ip.to_string());
    let host = hosts.split_whitespace().find(|host| own.as_deref() == Some(*host)).or_else(|| hosts.split_whitespace().find(home))?;
    Some((host.to_owned(), setting(config, "HTTPS_PORT")?.parse().ok()?))
}

fn certificate(pem: &str) -> Option<String> {
    let body = pem.split_once("-----BEGIN CERTIFICATE-----")?.1.split_once("-----END CERTIFICATE-----")?.0;
    let line: String = body.split_whitespace().collect();
    (line.len() > 130 && line.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))).then_some(line)
}

/// Nothing is sent: connecting only asks the system which address it would use.
fn own_address() -> Option<Ipv4Addr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    match socket.local_addr().ok()?.ip() {
        IpAddr::V4(ip) if ip.is_private() => Some(ip),
        _ => None,
    }
}

fn pair(db: &Connection, data: &Path, now: i64) -> rusqlite::Result<Response> {
    let caddy = data.join("caddy");
    let config = std::fs::read_to_string(caddy.join("proxy.conf")).unwrap_or_default();
    let root = std::fs::read_to_string(caddy.join("data/caddy/pki/authorities/local/root.crt")).unwrap_or_default();
    let (Some((host, port)), Some(root)) = (address(&config, own_address()), certificate(&root)) else {
        return Ok(error(StatusCode::CONFLICT, "The robot needs HTTPS with the server's own certificate and an address in the home network."));
    };
    let key = crate::backup::random_hex(32);
    db.execute("INSERT OR REPLACE INTO robot (id, key_hash, paired_at, seen_at) VALUES (1, ?1, ?2, NULL)", params![hash(&key), now])?;
    hub(|hub| hub.link = None);
    Ok(Json(json!({"code": format!("rover1 {host} {port} {key} {root}")})).into_response())
}

// ------------------------------------------------------------- connections

/// Reads in a task of its own, because a half-read message cannot be put back.
fn listen(mut reader: ws::Reader, most: usize) -> mpsc::Receiver<Message> {
    let (sender, receiver) = mpsc::channel(4);
    tokio::spawn(async move {
        while let Ok(message) = ws::read(&mut reader, most).await {
            if sender.send(message).await.is_err() {
                break;
            }
        }
    });
    receiver
}

async fn robot(files: Arc<Files>, upgrade: hyper::upgrade::OnUpgrade) {
    let Some((reader, mut writer)) = ws::open(upgrade).await else { return };
    let mut messages = listen(reader, MAX_PICTURE);
    let (sender, mut commands) = mpsc::channel(16);
    let (number, watched) = hub(|hub| {
        hub.count += 1;
        // An older connection of the same robot ends when its sender is dropped.
        hub.link = Some(Link { number: hub.count, commands: sender });
        (hub.count, hub.viewer.is_some())
    });
    eprintln!("{} robot connected", Utc::now());
    let mut heard = Instant::now();
    let mut stored = None::<Instant>;
    let mut ping = tokio::time::interval(PING);
    let mut fine = !watched || ws::text(&mut writer, "privit 1").await.is_ok();
    while fine {
        fine = tokio::select! {
            text = commands.recv() => match text {
                Some(text) => ws::text(&mut writer, &text).await.is_ok(),
                None => false,
            },
            _ = ping.tick() => heard.elapsed() < SILENT && ws::ping(&mut writer).await.is_ok(),
            message = messages.recv() => {
                heard = Instant::now();
                match message {
                    None => false,
                    Some(Message::Alive) => true,
                    Some(Message::Binary(picture)) => {
                        if picture.starts_with(&[0xff, 0xd8, 0xff]) {
                            hub(|hub| hub.picture.send_replace(Some(Arc::new(picture))));
                        }
                        true
                    }
                    Some(Message::Text(text)) if text.len() > MAX_STATUS => false,
                    Some(Message::Text(text)) => {
                        if let Some(value) = status(&text) {
                            hub(|hub| hub.status.send_replace(Some(text.into())));
                            if stored.is_none_or(|at| at.elapsed() >= Duration::from_secs(60)) {
                                stored = Some(Instant::now());
                                let worker = files.clone();
                                tokio::spawn(blocking(move || {
                                    let save = open(&worker.db, true).and_then(|db| sample(&db, Utc::now().timestamp(), &value));
                                    save.inspect_err(|problem| eprintln!("robot: {problem}")).ok()
                                }));
                            }
                        }
                        true
                    }
                }
            }
        };
    }
    hub(|hub| {
        if hub.link.as_ref().is_some_and(|link| link.number == number) {
            hub.link = None;
            hub.status.send_replace(None);
            hub.picture.send_replace(None);
        }
    });
    eprintln!("{} robot disconnected", Utc::now());
    ws::close(&mut writer, 1000).await;
}

async fn administrator(files: &Arc<Files>, user_id: i64) -> Result<(), Response> {
    let worker = files.clone();
    match blocking(move || find_user(&*open(&worker.db, false).ok()?, user_id)).await {
        None => Err(error(StatusCode::SERVICE_UNAVAILABLE, "The database is not responding.")),
        Some(Some(user)) if user.active && user.role == "admin" => Ok(()),
        Some(Some(user)) if user.active => Err(error(StatusCode::FORBIDDEN, "Administrator access required")),
        Some(_) => Err(error(StatusCode::UNAUTHORIZED, "Authentication required")),
    }
}

/// What the page sees. A task of its own: a picture on a slow connection must not delay a command.
async fn display(mut writer: ws::Writer, mut end: watch::Receiver<u16>, mut statuses: watch::Receiver<Option<Arc<str>>>, mut pictures: watch::Receiver<Option<Picture>>) {
    // The last picture may be from long ago; the page asks for its own.
    pictures.mark_unchanged();
    statuses.mark_changed();
    let mut ping = tokio::time::interval(PING);
    loop {
        let sent = tokio::select! {
            _ = end.changed() => break,
            _ = ping.tick() => ws::ping(&mut writer).await,
            _ = statuses.changed() => {
                let last = statuses.borrow_and_update().clone();
                ws::text(&mut writer, last.as_deref().unwrap_or("null")).await
            }
            _ = pictures.changed() => {
                let last = pictures.borrow_and_update().clone();
                match last {
                    Some(picture) => ws::binary(&mut writer, &picture).await,
                    None => Ok(()),
                }
            }
        };
        if sent.is_err() {
            return;
        }
    }
    let code = *end.borrow();
    ws::close(&mut writer, code).await;
}

async fn viewer(files: Arc<Files>, user_id: i64, upgrade: hyper::upgrade::OnUpgrade) {
    let Some((reader, writer)) = ws::open(upgrade).await else { return };
    let mut messages = listen(reader, MAX_COMMAND);
    let (stop, mut stopped) = watch::channel(());
    // One page at a time: the newest wins, and the older one is told.
    let (number, statuses, pictures) = hub(|hub| {
        hub.count += 1;
        hub.viewer = Some(Viewer { number: hub.count, _stop: stop });
        (hub.count, hub.status.subscribe(), hub.picture.subscribe())
    });
    tell("privit 1");
    eprintln!("{} robot opened by user {user_id}", Utc::now());
    let (end, ended) = watch::channel(1000u16);
    let mut display = tokio::spawn(display(writer, ended, statuses, pictures));
    let mut heard = Instant::now();
    let mut used = Instant::now();
    let mut look = tokio::time::interval(PING);
    let mut check = tokio::time::interval_at(tokio::time::Instant::now() + CHECK_ACCESS, CHECK_ACCESS);
    let code = loop {
        tokio::select! {
            // Only ever ends by being dropped.
            _ = stopped.changed() => break REPLACED,
            _ = &mut display => break 1000,
            _ = look.tick() => {
                if heard.elapsed() > SILENT {
                    break 1000;
                }
                if used.elapsed() > IDLE {
                    break LEFT_OPEN;
                }
            }
            _ = check.tick() => {
                if administrator(&files, user_id).await.is_err() {
                    break NO_ACCESS;
                }
            }
            message = messages.recv() => {
                heard = Instant::now();
                match message {
                    Some(Message::Alive) => {}
                    Some(Message::Text(text)) if command(&text) => {
                        if text != "cadru" {
                            used = Instant::now();
                        }
                        tell(&text);
                    }
                    _ => break 1000,
                }
            }
        }
    };
    hub(|hub| {
        if hub.viewer.as_ref().is_some_and(|viewer| viewer.number == number) {
            hub.viewer = None;
            if let Some(link) = &hub.link {
                let _ = link.commands.try_send("privit 0".into());
            }
        }
    });
    let _ = end.send(code);
}

// ---------------------------------------------------------------- requests

/// Another site open in the same browser must not drive the robot.
fn same_origin(headers: &HeaderMap) -> bool {
    let text = |name| headers.get(name).and_then(|v: &HeaderValue| v.to_str().ok());
    match (text(header::ORIGIN), text(header::HOST)) {
        (Some(origin), Some(host)) => origin.split_once("://").is_some_and(|(_, from)| from.eq_ignore_ascii_case(host)),
        _ => false,
    }
}

async fn link(files: Arc<Files>, mut req: Request) -> Response {
    let key = req.headers().get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")).map(str::to_owned);
    let Some(key) = key.filter(|key| key.len() == 64) else {
        return error(StatusCode::UNAUTHORIZED, "Robot authentication required");
    };
    let worker = files.clone();
    match blocking(move || open(&worker.db, false).and_then(|db| known(&db, &key)).inspect_err(|problem| eprintln!("robot: {problem}")).ok()).await {
        Some(true) => {}
        Some(false) => return error(StatusCode::UNAUTHORIZED, "Robot authentication required"),
        None => return error(StatusCode::SERVICE_UNAVAILABLE, "The database is not responding."),
    }
    let Some((response, upgrade)) = ws::accept(&mut req) else {
        return error(StatusCode::BAD_REQUEST, "A WebSocket is expected here.");
    };
    tokio::spawn(robot(files, upgrade));
    response
}

pub async fn handle(files: Arc<Files>, mut req: Request) -> Result<Response, Request> {
    let action = match (req.method(), req.uri().path()) {
        (&Method::GET, "/api/robot/link") => return Ok(link(files, req).await),
        (&Method::GET, "/api/robot") => "show",
        (&Method::GET, "/api/robot/drive") => "drive",
        (&Method::POST, "/api/robot/pair") => "pair",
        (&Method::POST, "/api/robot/forget") => "forget",
        _ => return Err(req),
    };
    let now = Utc::now();
    let Some(session) = files.web.session(req.headers(), now) else {
        return Ok(error(StatusCode::UNAUTHORIZED, "Authentication required"));
    };
    if let Err(refused) = administrator(&files, session.user_id).await {
        return Ok(refused);
    }
    if action == "drive" {
        if !same_origin(req.headers()) {
            return Ok(error(StatusCode::FORBIDDEN, "This page may not drive the robot."));
        }
        let Some((response, upgrade)) = ws::accept(&mut req) else {
            return Ok(error(StatusCode::BAD_REQUEST, "A WebSocket is expected here."));
        };
        tokio::spawn(viewer(files, session.user_id, upgrade));
        return Ok(response);
    }
    if action != "show" {
        // Only a page of this server can send JSON here.
        let body = crate::auth::buffer(req).await.ok().and_then(|(parts, bytes)| crate::auth::json_object(&parts.headers, &bytes));
        if body.is_none() {
            return Ok(error(StatusCode::BAD_REQUEST, "Expected JSON body"));
        }
    }
    let worker = files.clone();
    let answer = blocking(move || {
        let db = open(&worker.db, action != "show").ok()?;
        let result = match action {
            "show" => show(&db, now.timestamp()).map(|value| Json(value).into_response()),
            "pair" => pair(&db, worker.db.parent()?, now.timestamp()),
            _ => db.execute_batch("DELETE FROM robot; DELETE FROM robot_samples;").map(|()| {
                hub(|hub| hub.link = None);
                Json(json!({"forgotten": true})).into_response()
            }),
        };
        result.inspect_err(|problem| eprintln!("robot: {problem}")).ok()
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
    fn only_the_short_list_passes() {
        for fine in ["S", "D", "Z", "W", "cadru", "M 0 0 0", "M -200 4000 4294967295", "N -16", "N 35", "E bucuros", "G salut"] {
            assert!(command(fine), "{fine}");
        }
        for bad in [
            "", " ", "s", "V 1", "P 1", "C", "I", "S ", "S\n", "privit 0", "M 0 0", "M 201 0 0", "M 0 0 -1", "M 0 0 4294967296", "M +5 0 0", "M  0 0", "M 1e2 0 0", "M 0 0 0 0", "N 36", "N -",
            "E doarme", "E", "G nimic", "G salut S",
        ] {
            assert!(!command(bad), "{bad}");
        }
    }

    #[test]
    fn the_status_is_numbers() {
        let good = r#"{"t":4294967295,"s":1,"r":512,"k":0,"b":78,"mv":3900,"c":0,"d":1,"x":0,"a":1,"v":0,"vm":15,"tc":-123,"h":41,"l":null}"#;
        assert!(status(good).is_some());
        for (from, to) in [("\"b\":78", "\"b\":101"), ("\"s\":1", "\"s\":\"<b>\""), ("\"s\":1", "\"s\":null"), ("\"s\":1", "\"z\":1"), ("\"s\":1", "\"s\":1.5"), ("}", ",\"more\":1}")] {
            assert!(status(&good.replace(from, to)).is_none(), "{to}");
        }
        assert!(status("null").is_none());
    }

    #[test]
    fn the_address_at_home() {
        let config = "HTTPS_HOST=100.64.0.7\nHTTPS_ADDITIONAL_HOSTS=192.168.7.5\\ cloud.home\\ 192.168.7.20\\ 127.0.0.1\nHTTPS_PORT=8443\n";
        let at = |here: Option<[u8; 4]>| address(config, here.map(Ipv4Addr::from));
        assert_eq!(at(Some([192, 168, 7, 20])), Some(("192.168.7.20".into(), 8443)));
        assert_eq!(at(None), Some(("192.168.7.5".into(), 8443)));
        assert_eq!(address("HTTPS_HOST=cloud.home\nHTTPS_PORT=8443\n", None), None);
        assert_eq!(address("", None), None);
        let body = "A".repeat(64);
        let pem = format!("-----BEGIN CERTIFICATE-----\n{body}\n{body}\n{body}\n-----END CERTIFICATE-----\n");
        assert_eq!(certificate(&pem).as_deref(), Some("A".repeat(192).as_str()));
        assert_eq!(certificate("no"), None);
    }

    #[test]
    fn who_may_open_it() {
        let ask = |origin: &str, host: &str| {
            let mut headers = HeaderMap::new();
            headers.insert(header::ORIGIN, origin.parse().unwrap());
            headers.insert(header::HOST, host.parse().unwrap());
            same_origin(&headers)
        };
        assert!(ask("https://cloud.home", "cloud.home"));
        assert!(ask("https://192.168.7.20:8443", "192.168.7.20:8443"));
        assert!(!ask("https://cloud.home.example", "cloud.home"));
        assert!(!ask("null", "cloud.home"));
        assert!(!same_origin(&HeaderMap::new()));
    }

    #[test]
    fn keys_and_samples() {
        let db = Connection::open_in_memory().unwrap();
        prepare(&db).unwrap();
        assert!(!known(&db, "key").unwrap());
        db.execute("INSERT INTO robot VALUES (1, ?1, 1000, NULL)", [hash("key")]).unwrap();
        assert!(known(&db, "key").unwrap());
        assert!(!known(&db, "other").unwrap());
        let day = 86400 * 40;
        for (at, battery, body) in [(10, 50, 1), (day, 80, 1), (day + 60, 79, 1), (day + 400, 0, 0)] {
            sample(&db, at, &json!({"a": body, "b": battery, "c": 0})).unwrap();
        }
        let shown = show(&db, day + 500).unwrap();
        assert_eq!(shown["battery"], json!([[day, 79, 0]]));
        assert_eq!(shown["seen_at"], json!(day + 400));
    }
}
