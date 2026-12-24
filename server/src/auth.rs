//! Autentificarea în Rust (etapa 3 din docs/rust-migration.md): login, logout,
//! cereri de cont și aprobarea lor, cu aceleași reguli ca app/main.py.
//!
//! Parolele rămân cele salvate de werkzeug (`scrypt:N:r:p$sare$hex`). Rust verifică
//! și generează exact acest format, deci Python și Rust acceptă aceleași parole.
//! Ca în etapa 2, orice caz neobișnuit merge la Python înainte de orice scriere:
//! corp ne-JSON, câmpuri de alt tip, caractere în afara ASCII în numele de
//! utilizator, alt algoritm de parolă, sesiune invalidă la rutele de administrator.

use crate::web::Web;
use axum::{
    Json,
    body::{Body, Bytes, to_bytes},
    extract::Request,
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use chrono::{DateTime, Duration as Span, SecondsFormat, Utc};
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::sync::Semaphore;

/// Adresa clientului ca `request.remote_addr` în Flask (vezi `TrustedLocalProxy` din app/main.py):
/// ultima valoare din `X-Forwarded-For`, pusă de Caddy. Rust ascultă doar pe 127.0.0.1, deci
/// antetul vine întotdeauna de la Caddy; fără antet, adresa e cea a conexiunii (127.0.0.1).
/// `None` (valori ne-ASCII): răspunde Python.
pub(crate) fn client_ip(headers: &HeaderMap) -> Option<String> {
    let mut values = Vec::new();
    for value in headers.get_all("x-forwarded-for") {
        values.push(value.to_str().ok()?);
    }
    if values.is_empty() {
        return Some("127.0.0.1".into());
    }
    let last = values.join(",").rsplit(',').next().unwrap_or("").trim().to_owned();
    Some(if last.is_empty() { "unknown".into() } else { last })
}
// Etapa 8g: răspunsurile SDP pot avea sute de KB; Flask acceptă până la 100 MB.
const BODY_LIMIT: usize = 8 * 1024 * 1024;
const SALT_CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    Login,
    Logout,
    Register,
    Approve(i64),
    Reject(i64),
}

fn request_id(text: &str) -> Option<i64> {
    let ok = !text.is_empty()
        && text.len() <= 15
        && text.bytes().all(|b| b.is_ascii_digit())
        && !(text.len() > 1 && text.starts_with('0'));
    ok.then(|| text.parse().ok()).flatten()
}

impl Action {
    pub fn parse(method: &Method, path: &str) -> Option<Self> {
        match (method, path) {
            (&Method::POST, "/api/auth/login") => Some(Self::Login),
            (&Method::POST, "/api/auth/logout") => Some(Self::Logout),
            (&Method::POST, "/api/auth/register") => Some(Self::Register),
            (&Method::POST, _) => path
                .strip_prefix("/api/admin/registrations/")?
                .strip_suffix("/approve")
                .and_then(request_id)
                .map(Self::Approve),
            (&Method::DELETE, _) => path
                .strip_prefix("/api/admin/registrations/")
                .and_then(request_id)
                .map(Self::Reject),
            _ => None,
        }
    }
}

// ------------------------------------------------------------------ parole

struct Scrypt {
    log_n: u8,
    r: u32,
    p: u32,
    salt: String,
    digest: Vec<u8>,
}

fn parse_hash(stored: &str) -> Option<Scrypt> {
    let mut parts = stored.splitn(3, '$');
    let (method, salt, hex) = (parts.next()?, parts.next()?, parts.next()?);
    let mut fields = method.strip_prefix("scrypt:")?.split(':');
    let n: u64 = fields.next()?.parse().ok()?;
    let r: u32 = fields.next()?.parse().ok()?;
    let p: u32 = fields.next()?.parse().ok()?;
    if fields.next().is_some() || !n.is_power_of_two() || !(2..=1 << 20).contains(&n) || r == 0 || r > 32 || p != 1 {
        return None;
    }
    if hex.len() != 128 || salt.is_empty() {
        return None;
    }
    let digest = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok())
        .collect::<Option<Vec<u8>>>()?;
    Some(Scrypt {
        log_n: n.trailing_zeros() as u8,
        r,
        p,
        salt: salt.to_owned(),
        digest,
    })
}

fn derive(password: &str, salt: &str, log_n: u8, r: u32, p: u32) -> Option<Vec<u8>> {
    let params = scrypt::Params::new(log_n, r, p, 64).ok()?;
    let mut out = vec![0u8; 64];
    scrypt::scrypt(password.as_bytes(), salt.as_bytes(), &params, &mut out).ok()?;
    Some(out)
}

fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// `generate_password_hash(password)` din werkzeug 3: scrypt N=32768, r=8, p=1, sare de 16 caractere.
pub(crate) fn generate_hash(password: &str) -> Option<String> {
    let mut random = [0u8; 64];
    let mut salt = String::new();
    while salt.len() < 16 {
        use std::io::Read;
        std::fs::File::open("/dev/urandom").ok()?.read_exact(&mut random).ok()?;
        // Respinge valorile peste 247 (4 × 62), ca alegerea să fie uniformă.
        for byte in random {
            if byte < 248 && salt.len() < 16 {
                salt.push(SALT_CHARS[(byte % 62) as usize] as char);
            }
        }
    }
    let digest = derive(password, &salt, 15, 8, 1)?;
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    Some(format!("scrypt:32768:8:1${salt}${hex}"))
}

// ----------------------------------------------------------------- cereri

pub(crate) fn json_error(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"error": message}))).into_response()
}

fn iso(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::Micros, false)
}

/// Numele de utilizator pe care Rust le tratează: ASCII vizibil și spații.
/// Restul (alte spații albe, Unicode) merg la Python, care are propriile reguli `strip()`.
fn simple_text(text: &str) -> bool {
    text.bytes().all(|b| b == b' ' || b.is_ascii_graphic())
}

/// Corpul cererii, păstrat ca să poată fi trimis la Python neschimbat.
pub(crate) async fn buffer(req: Request) -> Result<(axum::http::request::Parts, Bytes), Request> {
    let headers = req.headers();
    let length = match headers.get(header::CONTENT_LENGTH) {
        Some(v) => match v.to_str().ok().and_then(|v| v.parse::<usize>().ok()) {
            Some(n) if n <= BODY_LIMIT => n,
            _ => return Err(req),
        },
        None => usize::MAX,
    };
    let chunked = headers
        .get(header::TRANSFER_ENCODING)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("chunked"));
    if headers.contains_key(header::TRANSFER_ENCODING) && !(chunked && length == usize::MAX) {
        return Err(req);
    }
    // Fără `Content-Length` și fără `chunked`, corpul e gol.
    let length = if length == usize::MAX && !chunked { 0 } else { length };
    let (parts, body) = req.into_parts();
    match tokio::time::timeout(Duration::from_secs(10), to_bytes(body, BODY_LIMIT)).await {
        Ok(Ok(bytes)) if bytes.len() == length || length == usize::MAX => Ok((parts, bytes)),
        // Corpul nu se mai poate trimite intact; Python ar răspunde la fel la un corp trunchiat.
        _ => Err(Request::from_parts(parts, Body::empty())),
    }
}

/// `request.get_json(silent=True)` pentru cazul obișnuit: tip JSON și obiect UTF-8 valid.
pub(crate) fn json_object(headers: &HeaderMap, body: &[u8]) -> Option<serde_json::Map<String, Value>> {
    let mime = headers
        .get(header::CONTENT_TYPE)?
        .to_str()
        .ok()?
        .split(';')
        .next()?
        .trim()
        .to_ascii_lowercase();
    if mime != "application/json" {
        return None;
    }
    match serde_json::from_slice(body).ok()? {
        Value::Object(map) => Some(map),
        _ => None,
    }
}

fn open(path: &Path) -> rusqlite::Result<crate::db::Db> {
    crate::db::open(path, true, true, Duration::from_secs(5))
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Option<T> + Send + 'static) -> Option<T> {
    tokio::task::spawn_blocking(work).await.ok().flatten()
}

fn sqlite<T>(result: rusqlite::Result<T>) -> Option<T> {
    result
        .map_err(|e| eprintln!("auth sqlite error: {:?}", e.sqlite_error_code()))
        .ok()
}

pub struct Auth {
    pub web: Arc<Web>,
    pub db: PathBuf,
    /// scrypt folosește 32 MiB pe calcul; un singur calcul odată.
    pub hashing: Arc<Semaphore>,
}

enum Outcome {
    Done(Response),
    /// Python răspunde; nimic nu a fost scris.
    Python,
}

/// `Err(req)`: cererea merge la Python, neschimbată.
pub async fn handle(auth: Arc<Auth>, action: Action, req: Request) -> Result<Response, Request> {
    let (parts, body) = buffer(req).await?;
    let now = Utc::now();
    let session = auth.web.session(&parts.headers, now);
    let outcome = match action {
        Action::Logout => Outcome::Done(logout(&auth.web)),
        Action::Login => login(&auth, &parts.headers, &body, now).await,
        Action::Register => register(&auth, &parts.headers, &body).await,
        Action::Approve(id) | Action::Reject(id) => match &session {
            Some(session) => admin(&auth, action, id, session.user_id).await,
            None => Outcome::Python,
        },
    };
    let mut response = match outcome {
        Outcome::Done(response) => response,
        Outcome::Python => return Err(Request::from_parts(parts, Body::from(body))),
    };
    // Flask re-semnează o sesiune permanentă validă la fiecare răspuns (logout și login o înlocuiesc).
    if !matches!(action, Action::Logout | Action::Login) || response.status() != StatusCode::OK {
        if let Some(session) = session.filter(|s| s.permanent) {
            if let Some(cookie) = auth.web.cookie(&session.payload, now) {
                response.headers_mut().insert(header::SET_COOKIE, cookie);
                // Flask citește `session.permanent`, deci sesiunea e „accesată” și adaugă `Vary`.
                response.headers_mut().insert(header::VARY, HeaderValue::from_static("Cookie"));
            }
        }
    }
    if matches!(action, Action::Approve(_) | Action::Reject(_)) {
        response.headers_mut().insert(header::VARY, HeaderValue::from_static("Cookie"));
    }
    Ok(response)
}

fn logout(_web: &Web) -> Response {
    let mut response = Json(json!({"status": "logged_out"})).into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::SET_COOKIE,
        HeaderValue::from_static(
            "cloud_in_buzunar_session=; Expires=Thu, 01 Jan 1970 00:00:00 GMT; Max-Age=0; HttpOnly; Path=/; SameSite=Lax",
        ),
    );
    headers.insert(header::VARY, HeaderValue::from_static("Cookie"));
    response
}

async fn login(auth: &Arc<Auth>, headers: &HeaderMap, body: &[u8], now: DateTime<Utc>) -> Outcome {
    let Some(payload) = json_object(headers, body) else {
        return Outcome::Python;
    };
    let text = |name: &str| match payload.get(name) {
        None => Some(String::new()),
        Some(Value::String(v)) => Some(v.clone()),
        Some(_) => None,
    };
    // Python: `not isinstance(username, str) or not isinstance(password, str)` → 401, fără încercare.
    let (Some(username), Some(password)) = (text("username"), text("password")) else {
        return Outcome::Done(json_error(StatusCode::UNAUTHORIZED, "Invalid credentials"));
    };
    crate::honeypot::check_canary(headers, &username, &password).await;
    if !simple_text(&username) {
        return Outcome::Python;
    }
    let Some(ip) = client_ip(headers) else {
        return Outcome::Python;
    };
    let ip: String = ip.chars().take(64).collect();
    let ip_record = ip.clone();
    let lookup = username.trim().to_owned();
    let recorded: String = lookup.chars().take(64).collect();
    let db = auth.db.clone();
    let cutoff = iso(now - Span::minutes(10));
    let (lookup_name, recorded_name) = (lookup.clone(), recorded.clone());
    let Some((failed, user)) = blocking(move || {
        let db = sqlite(open(&db))?;
        let failed: i64 = sqlite(db.query_row(
            "SELECT COUNT(*) FROM login_attempts WHERE username = ?1 COLLATE NOCASE AND ip_address = ?2
             AND was_successful = 0 AND attempted_at >= ?3",
            params![recorded_name, ip, cutoff],
            |r| r.get(0),
        ))?;
        let user = sqlite(
            db.query_row(
                "SELECT id, username, password_hash, role, is_active FROM users WHERE username = ?1 COLLATE NOCASE",
                [lookup_name],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, Option<i64>>(4)?,
                    ))
                },
            )
            .optional(),
        )?;
        Some((failed, user))
    })
    .await
    else {
        return Outcome::Python;
    };
    if failed >= 5 {
        return Outcome::Done(json_error(
            StatusCode::TOO_MANY_REQUESTS,
            "Too many login attempts. Try again later.",
        ));
    }
    let valid = match &user {
        Some((_, _, stored, _, Some(active))) if *active != 0 => {
            let Some(hash) = parse_hash(stored) else {
                return Outcome::Python;
            };
            let Ok(_permit) = auth.hashing.clone().acquire_owned().await else {
                return Outcome::Python;
            };
            let Some(digest) =
                blocking(move || derive(&password, &hash.salt, hash.log_n, hash.r, hash.p).map(|d| (d, hash.digest)))
                    .await
            else {
                return Outcome::Python;
            };
            same(&digest.0, &digest.1)
        }
        _ => false,
    };
    let db = auth.db.clone();
    let stamp = iso(Utc::now());
    let written = blocking(move || {
        let db = sqlite(open(&db))?;
        sqlite(db.execute(
            "INSERT INTO login_attempts (username, ip_address, was_successful, attempted_at) VALUES (?1, ?2, ?3, ?4)",
            params![recorded, ip_record, valid as i64, stamp],
        ))
    })
    .await;
    if written.is_none() {
        // Python ar fi răspuns cu 500; fără scriere reușită nu creăm sesiunea.
        return Outcome::Done(json_error(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error"));
    }
    if !valid {
        return Outcome::Done(json_error(StatusCode::UNAUTHORIZED, "Invalid credentials"));
    }
    let Some((id, username, _, role, _)) = user else {
        return Outcome::Python;
    };
    let mut response = Json(json!({"user": {"id": id, "username": username, "role": role}})).into_response();
    if let Some(cookie) = auth.web.cookie(&Web::login_payload(id), now) {
        response.headers_mut().insert(header::SET_COOKIE, cookie);
    }
    response.headers_mut().insert(header::VARY, HeaderValue::from_static("Cookie"));
    Outcome::Done(response)
}

pub(crate) enum Confirmation {
    Right,
    Wrong,
    TooMany,
    Unavailable,
}

/// The password of someone already signed in, asked again before something dangerous. Counted
/// together with the sign-in attempts, so it cannot be used to guess more often.
pub(crate) async fn confirm_password(auth: &Arc<Auth>, headers: &HeaderMap, user_id: i64, password: String) -> Confirmation {
    let ip: String = client_ip(headers).unwrap_or_else(|| "unknown".into()).chars().take(64).collect();
    let (db, address) = (auth.db.clone(), ip.clone());
    let cutoff = iso(Utc::now() - Span::minutes(10));
    let found = blocking(move || {
        let db = sqlite(open(&db))?;
        let (name, stored): (String, String) = sqlite(db.query_row(
            "SELECT username, password_hash FROM users WHERE id = ?1 AND is_active = 1",
            [user_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        ))?;
        let failed: i64 = sqlite(db.query_row(
            "SELECT COUNT(*) FROM login_attempts WHERE username = ?1 COLLATE NOCASE AND ip_address = ?2
             AND was_successful = 0 AND attempted_at >= ?3",
            params![name, address, cutoff],
            |r| r.get(0),
        ))?;
        Some((name, parse_hash(&stored)?, failed))
    })
    .await;
    let Some((name, hash, failed)) = found else {
        return Confirmation::Unavailable;
    };
    if failed >= 5 {
        return Confirmation::TooMany;
    }
    let Ok(_permit) = auth.hashing.clone().acquire_owned().await else {
        return Confirmation::Unavailable;
    };
    let checked =
        blocking(move || derive(&password, &hash.salt, hash.log_n, hash.r, hash.p).map(|d| same(&d, &hash.digest))).await;
    let Some(right) = checked else {
        return Confirmation::Unavailable;
    };
    let (db, stamp) = (auth.db.clone(), iso(Utc::now()));
    let written = blocking(move || {
        let db = sqlite(open(&db))?;
        sqlite(db.execute(
            "INSERT INTO login_attempts (username, ip_address, was_successful, attempted_at) VALUES (?1, ?2, ?3, ?4)",
            params![name, ip, right as i64, stamp],
        ))
    })
    .await;
    match (written, right) {
        (None, _) => Confirmation::Unavailable,
        (_, true) => Confirmation::Right,
        (_, false) => Confirmation::Wrong,
    }
}

pub(crate) fn validate_username(username: &str) -> Result<String, &'static str> {
    let name = username.trim();
    if !(3..=32).contains(&name.len()) {
        return Err("The name must have between 3 and 32 characters.");
    }
    if !name.bytes().all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b)) {
        return Err("The name can contain only letters, digits, dots, hyphens and underscores.");
    }
    Ok(name.to_owned())
}

pub(crate) fn validate_password(password: &str) -> Result<(), &'static str> {
    let length = password.chars().count();
    if length < 12 {
        return Err("The password must have at least 12 characters.");
    }
    if length > 128 {
        return Err("The password cannot exceed 128 characters.");
    }
    Ok(())
}

async fn register(auth: &Arc<Auth>, headers: &HeaderMap, body: &[u8]) -> Outcome {
    let Some(payload) = json_object(headers, body) else {
        return Outcome::Python;
    };
    let (Some(Value::String(username)), Some(Value::String(password))) = (payload.get("username"), payload.get("password"))
    else {
        if payload.get("username").is_some_and(|v| !v.is_string())
            || payload.get("password").is_some_and(|v| !v.is_string())
            || payload.get("username").is_none()
            || payload.get("password").is_none()
        {
            return Outcome::Done(json_error(StatusCode::BAD_REQUEST, "Username and password are required."));
        }
        return Outcome::Python;
    };
    if !simple_text(username) {
        return Outcome::Python;
    }
    let Some(ip) = client_ip(headers) else {
        return Outcome::Python;
    };
    let (username, password) = (username.clone(), password.clone());
    let db = auth.db.clone();
    let cutoff = iso(Utc::now() - Span::minutes(10));
    let stamp = iso(Utc::now());
    let Some(recent) = blocking(move || {
        let db = sqlite(open(&db))?;
        let recent: i64 = sqlite(db.query_row(
            "SELECT COUNT(*) FROM registration_attempts WHERE ip_address = ?1 AND attempted_at >= ?2",
            params![ip, cutoff],
            |r| r.get(0),
        ))?;
        if recent < 5 {
            sqlite(db.execute(
                "INSERT INTO registration_attempts (ip_address, attempted_at) VALUES (?1, ?2)",
                params![ip, stamp],
            ))?;
        }
        Some(recent)
    })
    .await
    else {
        return Outcome::Python;
    };
    if recent >= 5 {
        return Outcome::Done(json_error(
            StatusCode::TOO_MANY_REQUESTS,
            "Too many requests. Try again in 10 minutes.",
        ));
    }
    let name = match validate_username(&username).and_then(|name| validate_password(&password).map(|_| name)) {
        Ok(name) => name,
        Err(message) => return Outcome::Done(json_error(StatusCode::BAD_REQUEST, message)),
    };
    let Ok(_permit) = auth.hashing.clone().acquire_owned().await else {
        return Outcome::Done(json_error(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error"));
    };
    let Some(hash) = blocking(move || generate_hash(&password)).await else {
        return Outcome::Done(json_error(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error"));
    };
    let db = auth.db.clone();
    let created = iso(Utc::now());
    let result = blocking(move || {
        let mut db = sqlite(open(&db))?;
        let tx = sqlite(db.transaction_with_behavior(TransactionBehavior::Immediate))?;
        let exists = sqlite(
            tx.query_row("SELECT 1 FROM users WHERE username = ?1 COLLATE NOCASE", [&name], |_| Ok(()))
                .optional(),
        )?;
        if exists.is_some() {
            return Some(Err((StatusCode::CONFLICT, "The username is not available.")));
        }
        let pending: i64 = sqlite(tx.query_row("SELECT COUNT(*) FROM registration_requests", [], |r| r.get(0)))?;
        if pending >= 100 {
            return Some(Err((
                StatusCode::BAD_REQUEST,
                "There are too many pending requests. Try again later.",
            )));
        }
        // Python dă 500 când numele are deja o cerere în așteptare (UNIQUE); Rust răspunde 409.
        match tx.execute(
            "INSERT INTO registration_requests (username, password_hash, created_at) VALUES (?1, ?2, ?3)",
            params![name, hash, created],
        ) {
            Ok(_) => {}
            Err(rusqlite::Error::SqliteFailure(e, _)) if e.code == rusqlite::ErrorCode::ConstraintViolation => {
                return Some(Err((StatusCode::CONFLICT, "The username is not available.")));
            }
            Err(e) => {
                sqlite::<()>(Err(e));
                return None;
            }
        }
        let id = tx.last_insert_rowid();
        sqlite(tx.commit())?;
        Some(Ok(id))
    })
    .await;
    Outcome::Done(match result {
        Some(Ok(id)) => (
            StatusCode::CREATED,
            Json(json!({
                "id": id,
                "status": "pending",
                "message": "The request was sent. You can sign in after an administrator approves it.",
            })),
        )
            .into_response(),
        Some(Err((status, message))) => json_error(status, message),
        None => json_error(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error"),
    })
}

async fn admin(auth: &Arc<Auth>, action: Action, id: i64, user_id: i64) -> Outcome {
    let db = auth.db.clone();
    let now = iso(Utc::now());
    let result = blocking(move || {
        let mut db = sqlite(open(&db))?;
        let admin = sqlite(
            db.query_row(
                "SELECT role, is_active FROM users WHERE id = ?1",
                [user_id],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<i64>>(1)?)),
            )
            .optional(),
        )?;
        if !matches!(admin, Some((role, Some(active))) if role == "admin" && active != 0) {
            return Some(None);
        }
        if let Action::Reject(_) = action {
            let deleted = sqlite(db.execute("DELETE FROM registration_requests WHERE id = ?1", [id]))?;
            return Some(Some(if deleted == 0 {
                json_error(StatusCode::NOT_FOUND, "The request no longer exists.")
            } else {
                Json(json!({"status": "rejected", "id": id})).into_response()
            }));
        }
        let tx = sqlite(db.transaction_with_behavior(TransactionBehavior::Immediate))?;
        let request = sqlite(
            tx.query_row(
                "SELECT username, password_hash FROM registration_requests WHERE id = ?1",
                [id],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .optional(),
        )?;
        let Some((username, hash)) = request else {
            return Some(Some(json_error(StatusCode::CONFLICT, "The request no longer exists.")));
        };
        match tx.execute(
            "INSERT INTO users (username, password_hash, role, created_at) VALUES (?1, ?2, 'user', ?3)",
            params![username, hash, now],
        ) {
            Ok(_) => {}
            Err(rusqlite::Error::SqliteFailure(e, _)) if e.code == rusqlite::ErrorCode::ConstraintViolation => {
                return Some(Some(json_error(StatusCode::CONFLICT, "The username is already in use.")));
            }
            Err(e) => {
                sqlite::<()>(Err(e));
                return None;
            }
        }
        let new_id = tx.last_insert_rowid();
        sqlite(tx.execute("DELETE FROM registration_requests WHERE id = ?1", [id]))?;
        sqlite(tx.commit())?;
        Some(Some(
            (
                StatusCode::CREATED,
                Json(json!({"status": "approved", "user": {"id": new_id, "username": username, "role": "user"}})),
            )
                .into_response(),
        ))
    })
    .await;
    match result {
        Some(Some(response)) => Outcome::Done(response),
        Some(None) => Outcome::Python,
        None => Outcome::Done(json_error(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn werkzeug_scrypt_hash_is_verified_and_generated() {
        // Generat cu werkzeug 3.1.8: generate_password_hash("parola-de-test-123", salt fix "AbCdEfGh12345678").
        let stored = include_str!("../tests/werkzeug-scrypt.txt").trim();
        let hash = parse_hash(stored).unwrap();
        let digest = derive("parola-de-test-123", &hash.salt, hash.log_n, hash.r, hash.p).unwrap();
        assert!(same(&digest, &hash.digest));
        let wrong = derive("parola-gresita-123", &hash.salt, hash.log_n, hash.r, hash.p).unwrap();
        assert!(!same(&wrong, &hash.digest));

        let generated = generate_hash("alta-parola-lunga").unwrap();
        let parsed = parse_hash(&generated).unwrap();
        assert_eq!(parsed.salt.len(), 16);
        assert!(parsed.salt.bytes().all(|b| SALT_CHARS.contains(&b)));
        let again = derive("alta-parola-lunga", &parsed.salt, parsed.log_n, parsed.r, parsed.p).unwrap();
        assert!(same(&again, &parsed.digest));
        assert!(parse_hash("pbkdf2:sha256:600000$abc$def").is_none());
    }

    #[test]
    fn client_ip_matches_flask() {
        let mut headers = HeaderMap::new();
        assert_eq!(client_ip(&headers).as_deref(), Some("127.0.0.1"));
        headers.insert("x-forwarded-for", HeaderValue::from_static("192.0.2.7"));
        assert_eq!(client_ip(&headers).as_deref(), Some("192.0.2.7"));
        headers.append("x-forwarded-for", HeaderValue::from_static("10.0.0.1, 2001:db8::5 "));
        assert_eq!(client_ip(&headers).as_deref(), Some("2001:db8::5"));
        headers.insert("x-forwarded-for", HeaderValue::from_static("192.0.2.7, "));
        assert_eq!(client_ip(&headers).as_deref(), Some("unknown"));
    }

    #[test]
    fn routes_and_validation() {
        assert_eq!(Action::parse(&Method::POST, "/api/auth/login"), Some(Action::Login));
        assert_eq!(Action::parse(&Method::POST, "/api/admin/registrations/12/approve"), Some(Action::Approve(12)));
        assert_eq!(Action::parse(&Method::DELETE, "/api/admin/registrations/7"), Some(Action::Reject(7)));
        assert_eq!(Action::parse(&Method::DELETE, "/api/admin/registrations/07"), None);
        assert_eq!(Action::parse(&Method::POST, "/api/admin/registrations/x/approve"), None);
        assert_eq!(Action::parse(&Method::GET, "/api/auth/login"), None);
        assert_eq!(validate_username(" ana.maria "), Ok("ana.maria".into()));
        assert!(validate_username("ab").is_err());
        assert!(validate_username("ana maria").is_err());
        assert!(validate_password("scurta").is_err());
        assert!(validate_password(&"ă".repeat(12)).is_ok());
        assert!(validate_password(&"a".repeat(129)).is_err());
        assert!(simple_text(" ana ") && !simple_text("ana\t") && !simple_text("ană"));
    }
}
