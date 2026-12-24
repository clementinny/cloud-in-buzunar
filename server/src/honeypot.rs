//! Honeypot: decoy pages and ports that nobody has a legitimate reason to touch.
//!
//! - HTTP decoys: paths that automated scanners probe (`/.env`, `/wp-login.php`, ...). They get a
//!   slow, believable but worthless answer, and the visit is recorded.
//! - Canary credentials: the fake `/.env` contains a username that exists nowhere else. If it shows
//!   up on the real sign-in form, someone read the file and is acting on it: critical alert.
//! - TCP decoys (optional, `CLOUD_HONEYPOT_PORTS`): fake SSH and Telnet services on IPv4.
//!
//! Safety: nothing received is ever executed, passwords are never stored, everything is bounded
//! (input size, time, concurrency, rows, alerts), and events live in their own database, so a flood
//! cannot lock the main one. Nothing is sent back to the visitor's address and nobody is blocked.

use crate::files::{Files, blocking, error, find_user, isoformat, open, refresh};
use axum::{
    Json,
    body::to_bytes,
    extract::Request,
    http::{HeaderMap, HeaderName, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use chrono::{Duration as Span, Utc};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::{
    io::Read as _,
    os::unix::fs::OpenOptionsExt as _,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::Semaphore,
    time::{sleep, timeout},
};

const CANARY_USER: &str = "svc_backup";
const KEEP_ROWS: i64 = 5000;
const EVENTS_PER_MINUTE: u32 = 120;
const ALERTS_PER_HOUR: i64 = 6;
const BODY_LIMIT: usize = 4096;

static ACTIVE: OnceLock<Arc<Honeypot>> = OnceLock::new();

pub struct Honeypot {
    events: PathBuf,
    main: PathBuf,
    canary_password: String,
    slots: Arc<Semaphore>,
    /// Current minute and how many events it already has.
    window: Mutex<(i64, u32)>,
    ports: Vec<u16>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Secrets,
    Git,
    Login,
    Exploit,
}

impl Kind {
    fn label(self) -> &'static str {
        match self {
            Self::Secrets => "secrets",
            Self::Git => "git",
            Self::Login => "login",
            Self::Exploit => "exploit",
        }
    }
}

struct Event {
    ip: String,
    kind: &'static str,
    method: String,
    target: String,
    agent: String,
    username: String,
}

/// Printable text only, bounded; what an attacker sends ends up on an administrator page.
fn clean(text: &str, limit: usize) -> String {
    text.chars().filter(|c| !c.is_control()).take(limit).collect()
}

fn decoy(path: &str) -> Option<Kind> {
    let path = path.to_ascii_lowercase();
    let first = path.trim_start_matches('/').split('/').next().unwrap_or("");
    let last = path.rsplit('/').next().unwrap_or("");
    // Real routes never match: the API, the public share links and the static files.
    if matches!(first, "api" | "static" | "s" | "share") {
        return None;
    }
    if last == ".env" || last.starts_with(".env.") {
        return Some(Kind::Secrets);
    }
    if first == ".git" || first == ".svn" {
        return Some(Kind::Git);
    }
    if matches!(
        first,
        "wp-login.php" | "wp-admin" | "phpmyadmin" | "pma" | "adminer.php" | "admin" | "admin.php" | "administrator" | "login.php" | "manager"
    ) {
        return Some(Kind::Login);
    }
    let exploit = matches!(
        first,
        "xmlrpc.php" | "wp-content" | "wp-includes" | "wp-json" | "wp-config.php" | "cgi-bin" | "vendor" | "actuator" | "solr"
            | "boaform" | "hnap1" | "_ignition" | "server-status" | "phpinfo.php" | "info.php" | "shell.php" | "config.php"
            | "web.config" | ".aws" | ".ssh" | "id_rsa" | ".htpasswd" | ".ds_store" | "backup.zip" | "backup.sql" | "dump.sql"
            | "database.sql" | "db.sql" | "backup.tar.gz"
    ) || path.contains("etc/passwd");
    exploit.then_some(Kind::Exploit)
}

fn ports(spec: &str) -> Vec<u16> {
    let mut ports: Vec<u16> = spec.split(',').filter_map(|p| p.trim().parse().ok()).filter(|p| *p >= 1024).collect();
    ports.dedup();
    ports.truncate(4);
    ports
}

/// The canary password is random per installation and kept, so an old leak is still recognised.
fn canary_password(data: &Path) -> std::io::Result<String> {
    let path = data.join("honeypot-canary");
    if let Ok(text) = std::fs::read_to_string(&path) {
        if text.trim().len() >= 16 {
            return Ok(text.trim().to_owned());
        }
    }
    let mut random = [0u8; 12];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut random)?;
    let password: String = random.iter().map(|b| format!("{b:02x}")).collect();
    let mut file = std::fs::OpenOptions::new().create(true).write(true).truncate(true).mode(0o600).open(&path)?;
    std::io::Write::write_all(&mut file, password.as_bytes())?;
    Ok(password)
}

fn events_db(path: &Path) -> rusqlite::Result<Connection> {
    let db = Connection::open(path)?;
    db.busy_timeout(Duration::from_secs(2))?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS events (
             id INTEGER PRIMARY KEY AUTOINCREMENT, created_at TEXT NOT NULL, ip TEXT NOT NULL,
             kind TEXT NOT NULL, method TEXT NOT NULL, target TEXT NOT NULL, agent TEXT NOT NULL,
             username TEXT NOT NULL, alerted INTEGER NOT NULL DEFAULT 0);
         CREATE INDEX IF NOT EXISTS events_ip ON events (ip, created_at);",
    )?;
    Ok(db)
}

impl Honeypot {
    fn new(data: &Path, spec: &str) -> std::io::Result<Self> {
        Ok(Self {
            events: data.join("honeypot.sqlite3"),
            main: data.join("cloud-in-buzunar.sqlite3"),
            canary_password: canary_password(data)?,
            slots: Arc::new(Semaphore::new(16)),
            window: Mutex::new((0, 0)),
            ports: ports(spec),
        })
    }

    fn admit(&self) -> bool {
        let minute = Utc::now().timestamp() / 60;
        let mut window = self.window.lock().unwrap_or_else(|e| e.into_inner());
        if window.0 != minute {
            *window = (minute, 0);
        }
        window.1 += 1;
        window.1 <= EVENTS_PER_MINUTE
    }

    async fn record(self: &Arc<Self>, event: Event) {
        if !self.admit() {
            return;
        }
        let pot = self.clone();
        blocking(move || {
            pot.store(&event).map_err(|e| eprintln!("honeypot: {e}")).ok()
        })
        .await;
    }

    fn store(&self, event: &Event) -> rusqlite::Result<()> {
        let db = events_db(&self.events)?;
        let now = Utc::now();
        db.execute(
            "INSERT INTO events (created_at, ip, kind, method, target, agent, username) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![isoformat(now), event.ip, event.kind, event.method, event.target, event.agent, event.username],
        )?;
        let id = db.last_insert_rowid();
        db.execute("DELETE FROM events WHERE id <= ?1", [id - KEEP_ROWS])?;
        let canary = event.kind == "canary";
        // One alert per address every six hours; canary use has its own, shorter pause.
        let recent: i64 = db.query_row(
            "SELECT COUNT(*) FROM events WHERE alerted = 1 AND ip = ?1 AND (kind = 'canary') = ?2 AND created_at >= ?3",
            params![event.ip, canary, isoformat(now - Span::hours(if canary { 1 } else { 6 }))],
            |r| r.get(0),
        )?;
        let hourly: i64 = db.query_row(
            "SELECT COUNT(*) FROM events WHERE alerted = 1 AND (kind = 'canary') = ?1 AND created_at >= ?2",
            params![canary, isoformat(now - Span::hours(1))],
            |r| r.get(0),
        )?;
        if recent == 0 && hourly < ALERTS_PER_HOUR && self.alert(event, canary)? {
            db.execute("UPDATE events SET alerted = 1 WHERE id = ?1", [id])?;
        }
        Ok(())
    }

    fn alert(&self, event: &Event, canary: bool) -> rusqlite::Result<bool> {
        let main = open(&self.main, true)?;
        let enabled: bool = main.query_row("SELECT enabled FROM system_alert_settings WHERE id = 1", [], |r| r.get(0))?;
        if !enabled {
            return Ok(false);
        }
        let (severity, title, message) = if canary {
            (
                "critical",
                "Honeypot: decoy credentials used",
                format!("{} tried to sign in with the fake account from the decoy /.env file.", event.ip),
            )
        } else {
            ("warning", "Honeypot triggered", format!("{} probed {} ({}).", event.ip, event.target, event.kind))
        };
        main.execute(
            "INSERT INTO system_alert_events (alert_key, category, severity, title, message, event_type, created_at)
             VALUES (?1, 'honeypot', ?2, ?3, ?4, 'triggered', ?5)",
            params![format!("honeypot:{}", event.ip), severity, title, message, isoformat(Utc::now())],
        )?;
        Ok(true)
    }

    fn summary(&self) -> rusqlite::Result<Value> {
        let db = events_db(&self.events)?;
        let now = Utc::now();
        let count = |hours: i64| -> rusqlite::Result<(i64, i64)> {
            db.query_row(
                "SELECT COUNT(*), COUNT(DISTINCT ip) FROM events WHERE created_at >= ?1",
                [isoformat(now - Span::hours(hours))],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
        };
        let (day, week) = (count(24)?, count(168)?);
        let sources = db
            .prepare(
                "SELECT ip, COUNT(*), MAX(created_at) FROM events WHERE created_at >= ?1
                 GROUP BY ip ORDER BY COUNT(*) DESC, ip LIMIT 5",
            )?
            .query_map([isoformat(now - Span::hours(168))], |r| {
                Ok(json!({"ip": r.get::<_, String>(0)?, "count": r.get::<_, i64>(1)?, "last_seen_at": r.get::<_, String>(2)?}))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let events = db
            .prepare("SELECT id, created_at, ip, kind, method, target, agent, username FROM events ORDER BY id DESC LIMIT 30")?
            .query_map([], |r| {
                Ok(json!({"id": r.get::<_, i64>(0)?, "created_at": r.get::<_, String>(1)?, "ip": r.get::<_, String>(2)?,
                          "kind": r.get::<_, String>(3)?, "method": r.get::<_, String>(4)?, "target": r.get::<_, String>(5)?,
                          "agent": r.get::<_, String>(6)?, "username": r.get::<_, String>(7)?}))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(json!({"last_24_hours": day.0, "last_7_days": week.0, "addresses_7_days": week.1,
                  "ports": self.ports, "sources": sources, "events": events}))
    }
}

/// Starts the honeypot; without it (`CLOUD_HONEYPOT=false`) every function below does nothing.
pub fn start(data: &Path) {
    if std::env::var("CLOUD_HONEYPOT").is_ok_and(|v| v == "false") {
        return;
    }
    let spec = std::env::var("CLOUD_HONEYPOT_PORTS").unwrap_or_default();
    match Honeypot::new(data, &spec) {
        Ok(pot) => {
            let pot = ACTIVE.get_or_init(|| Arc::new(pot)).clone();
            for port in pot.ports.clone() {
                tokio::spawn(listen(pot.clone(), port));
            }
        }
        Err(e) => eprintln!("honeypot: {e}"),
    }
}

fn header_text(headers: &HeaderMap, name: HeaderName, limit: usize) -> String {
    headers.get(name).map(|v| clean(&String::from_utf8_lossy(v.as_bytes()), limit)).unwrap_or_default()
}

fn address(headers: &HeaderMap) -> String {
    clean(&crate::auth::client_ip(headers).unwrap_or_else(|| "unknown".into()), 64)
}

/// The username from a login form or a JSON body. Whatever was typed as a password is dropped.
fn username(body: &[u8]) -> String {
    const NAMES: [&str; 6] = ["log", "username", "user", "pma_username", "login", "email"];
    if let Ok(Value::Object(fields)) = serde_json::from_slice::<Value>(body) {
        return NAMES.iter().find_map(|n| fields.get(*n)?.as_str()).map(|v| clean(v, 64)).unwrap_or_default();
    }
    let text = String::from_utf8_lossy(body);
    NAMES
        .iter()
        .find_map(|n| crate::files::query_param(Some(&text), n).flatten())
        .map(|v| clean(&v, 64))
        .unwrap_or_default()
}

fn page(failed: bool) -> String {
    let note = if failed { "<p>Incorrect username or password.</p>" } else { "" };
    format!(
        "<!doctype html>\n<html lang=\"en\"><head><meta charset=\"utf-8\"><title>Administration</title></head><body>\
         <h1>Administration</h1>{note}<form method=\"post\"><p><label>Username <input name=\"username\"></label></p>\
         <p><label>Password <input name=\"password\" type=\"password\"></label></p><p><button>Log in</button></p></form></body></html>\n"
    )
}

/// `Err` returns the request untouched: it is not a decoy.
pub async fn handle(req: Request) -> Result<Response, Request> {
    let Some(pot) = ACTIVE.get() else {
        return Err(req);
    };
    let path = crate::files::percent_decode(req.uri().path(), false).unwrap_or_else(|| req.uri().path().to_owned());
    let Some(kind) = decoy(&path) else {
        return Err(req);
    };
    // Too many visitors at once: a plain 404, so the tarpit cannot be used against the server.
    let Ok(_slot) = pot.slots.clone().try_acquire_owned() else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let (parts, body) = req.into_parts();
    let post = parts.method == Method::POST;
    let body = match timeout(Duration::from_secs(5), to_bytes(body, BODY_LIMIT)).await {
        Ok(Ok(body)) if post => body,
        _ => Default::default(),
    };
    pot.record(Event {
        ip: address(&parts.headers),
        kind: kind.label(),
        method: clean(parts.method.as_str(), 12),
        target: clean(&path, 200),
        agent: header_text(&parts.headers, header::USER_AGENT, 200),
        username: username(&body),
    })
    .await;
    sleep(Duration::from_millis(1500)).await;
    let text = |body: String| ([(header::CONTENT_TYPE, "text/plain; charset=utf-8")], body).into_response();
    let mut response = match kind {
        Kind::Secrets => text(format!(
            "APP_ENV=production\nAPP_DEBUG=false\nDB_HOST=127.0.0.1\nDB_NAME=app\nDB_USER={CANARY_USER}\nDB_PASSWORD={0}\n\
             ADMIN_USER={CANARY_USER}\nADMIN_PASSWORD={0}\n",
            pot.canary_password
        )),
        Kind::Git => text("[core]\n\trepositoryformatversion = 0\n\tfilemode = true\n\tbare = false\n".into()),
        Kind::Login => axum::response::Html(page(post)).into_response(),
        Kind::Exploit => StatusCode::FORBIDDEN.into_response(),
    };
    response.headers_mut().insert(header::CACHE_CONTROL, header::HeaderValue::from_static("no-store"));
    Ok(response)
}

/// Called for every sign-in attempt; the real answer does not change.
pub async fn check_canary(headers: &HeaderMap, name: &str, password: &str) {
    let Some(pot) = ACTIVE.get() else {
        return;
    };
    if name.trim().eq_ignore_ascii_case(CANARY_USER) || password == pot.canary_password {
        pot.record(Event {
            ip: address(headers),
            kind: "canary",
            method: "POST".into(),
            target: "/api/auth/login".into(),
            agent: header_text(headers, header::USER_AGENT, 200),
            username: clean(name, 64),
        })
        .await;
    }
}

/// `GET /api/system/honeypot`, administrators only.
pub async fn admin(files: Arc<Files>, req: Request) -> Result<Response, Request> {
    if req.method() != Method::GET || req.uri().path() != "/api/system/honeypot" {
        return Err(req);
    }
    let now = Utc::now();
    let Some(session) = files.web.session(req.headers(), now) else {
        return Ok(error(StatusCode::UNAUTHORIZED, "Authentication required"));
    };
    let (db, id) = (files.db.clone(), session.user_id);
    let user = blocking(move || find_user(&*open(&db, false).ok()?, id)?).await.filter(|u| u.active);
    let mut response = match user {
        None => return Ok(error(StatusCode::UNAUTHORIZED, "Authentication required")),
        Some(user) if user.role != "admin" => error(StatusCode::FORBIDDEN, "Administrator access required"),
        Some(_) => match ACTIVE.get().cloned() {
            None => Json(json!({"enabled": false})).into_response(),
            Some(pot) => match blocking(move || pot.summary().ok()).await {
                Some(mut summary) => {
                    summary["enabled"] = json!(true);
                    Json(summary).into_response()
                }
                None => error(StatusCode::SERVICE_UNAVAILABLE, "The honeypot data is not available."),
            },
        },
    };
    response.headers_mut().insert(header::CACHE_CONTROL, header::HeaderValue::from_static("no-store"));
    refresh(&files, &session, now, &mut response);
    Ok(response)
}

// ------------------------------------------------------------- TCP decoys

async fn listen(pot: Arc<Honeypot>, port: u16) {
    let listener = match TcpListener::bind((std::net::Ipv4Addr::UNSPECIFIED, port)).await {
        Ok(listener) => listener,
        Err(e) => {
            eprintln!("honeypot: port {port} is not available: {e}");
            return;
        }
    };
    loop {
        let Ok((stream, peer)) = listener.accept().await else {
            sleep(Duration::from_secs(1)).await;
            continue;
        };
        let Ok(slot) = pot.slots.clone().try_acquire_owned() else {
            continue;
        };
        let pot = pot.clone();
        tokio::spawn(async move {
            let (agent, username) = timeout(Duration::from_secs(12), talk(stream, port)).await.unwrap_or_default();
            pot.record(Event {
                ip: peer.ip().to_string(),
                kind: if telnet(port) { "telnet" } else { "ssh" },
                method: "TCP".into(),
                target: format!("port {port}"),
                agent,
                username,
            })
            .await;
            drop(slot);
        });
    }
}

fn telnet(port: u16) -> bool {
    port % 100 == 23
}

/// At most 255 bytes, up to the end of a line; `None` when the visitor leaves or stays silent.
async fn line(stream: &mut TcpStream) -> Option<String> {
    let mut data = Vec::new();
    let mut byte = [0u8; 1];
    while data.len() < 255 {
        match timeout(Duration::from_secs(4), stream.read(&mut byte)).await {
            Ok(Ok(1)) if byte[0] == b'\n' => break,
            Ok(Ok(1)) => data.push(byte[0]),
            _ => break,
        }
    }
    // Telnet negotiation bytes and other binary data are dropped.
    data.retain(|b| (0x20..0x7f).contains(b));
    (!data.is_empty()).then(|| String::from_utf8_lossy(&data).into_owned())
}

/// Returns the client's identification (SSH) or the username it typed (Telnet).
async fn talk(mut stream: TcpStream, port: u16) -> (String, String) {
    if !telnet(port) {
        let _ = stream.write_all(b"SSH-2.0-OpenSSH_9.6\r\n").await;
        let agent = line(&mut stream).await.unwrap_or_default();
        return (clean(&agent, 200), String::new());
    }
    let _ = stream.write_all(b"\r\nlogin: ").await;
    let username = line(&mut stream).await.unwrap_or_default();
    if !username.is_empty() {
        let _ = stream.write_all(b"Password: ").await;
        // Read so that the exchange looks normal, then dropped.
        let _ = line(&mut stream).await;
        let _ = stream.write_all(b"\r\nLogin incorrect\r\n").await;
    }
    (String::new(), clean(&username, 64))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decoys_cover_scanner_paths() {
        assert_eq!(decoy("/.env"), Some(Kind::Secrets));
        assert_eq!(decoy("/app/.env.production"), Some(Kind::Secrets));
        assert_eq!(decoy("/.git/config"), Some(Kind::Git));
        assert_eq!(decoy("/WP-Login.php"), Some(Kind::Login));
        assert_eq!(decoy("/cgi-bin/luci"), Some(Kind::Exploit));
        assert_eq!(decoy("/../../etc/passwd"), Some(Kind::Exploit));
    }

    #[test]
    fn real_routes_are_never_decoys() {
        for (route, ..) in crate::flask_routes::ROUTES {
            assert_eq!(decoy(route), None, "{route}");
        }
        // User content keeps working whatever it is called.
        for path in ["/api/files/.env", "/api/files/backup.sql", "/static/js/app.js", "/favicon.ico", "/robots.txt"] {
            assert_eq!(decoy(path), None, "{path}");
        }
    }

    #[test]
    fn usernames_without_passwords() {
        assert_eq!(username(b"log=admin&pwd=secret"), "admin");
        assert_eq!(username(br#"{"username":"root","password":"secret"}"#), "root");
        assert_eq!(username(b"password=secret"), "");
        assert_eq!(clean("a\r\n\u{1b}[31mb", 20), "a[31mb");
    }

    #[test]
    fn only_unprivileged_ports() {
        assert_eq!(ports("2222, 2323,80,x"), vec![2222, 2323]);
        assert!(telnet(2323) && !telnet(2222));
    }
}
