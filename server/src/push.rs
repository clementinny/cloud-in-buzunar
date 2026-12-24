//! Push notifications that reach the phone away from the tailnet, through Firebase Cloud Messaging.
//!
//! Google only carries them: every message is sealed here with AES-256-GCM, under a key that the
//! phone received once over the private network, so Firebase sees neither the text nor the event.
//! The sealed message also names the current home network prefix (IPv6 /64), which lets the phone
//! stay silent on the home Wi-Fi without needing the location permission.
//!
//! Setup: `push/service-account.json` and `push/google-services.json` in the data directory.
//! Without them the feature is off and nothing is sent anywhere.

use crate::{
    files::{Files, blocking, error, open},
    web::{b64_decode, b64_encode},
};
use axum::{
    Json,
    body::to_bytes,
    extract::Request,
    http::{HeaderMap, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use chrono::{DateTime, Duration as Span, Utc};
use hmac::{Hmac, Mac};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    io::{Read as _, Write as _},
    net::Ipv6Addr,
    os::unix::fs::OpenOptionsExt as _,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};
use tokio::io::AsyncWriteExt as _;

const AAD: &[u8] = b"cloud-push-1";
const POLL: Duration = Duration::from_secs(3);
/// Older events are history, not news: they stay in the notification centre only.
const MAX_AGE_MINUTES: i64 = 60;

static ACTIVE: OnceLock<Arc<Push>> = OnceLock::new();

/// The few libcrypto (OpenSSL) calls needed: RS256 for Google sign-in and AES-256-GCM.
///
/// The library is opened when it is first needed instead of being linked: a system upgrade that
/// replaces it can then disable notifications at worst, never keep the server from starting.
mod crypto {
    use std::ffi::{CStr, c_char, c_int, c_void};
    use std::ptr::null_mut;
    use std::sync::OnceLock;

    type Pointer = *mut c_void;
    type Constant = *const c_void;

    macro_rules! library {
        ($($name:ident: fn($($argument:ty),*) -> $result:ty;)*) => {
            #[allow(non_snake_case, dead_code)]
            struct Library { $($name: unsafe extern "C" fn($($argument),*) -> $result,)* }

            impl Library {
                fn open() -> Option<Self> {
                    let handle = [c"libcrypto.so.3", c"libcrypto.so.4", c"libcrypto.so"]
                        .into_iter()
                        // SAFETY: valid C strings; loading libcrypto runs only its own initialisers.
                        .map(|name| unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) })
                        .find(|handle| !handle.is_null())?;
                    Some(Self { $($name: {
                        let symbol = symbol(handle, &std::ffi::CString::new(stringify!($name)).ok()?)?;
                        // SAFETY: the signatures below are those documented by OpenSSL 3 and 4.
                        unsafe { std::mem::transmute::<Pointer, unsafe extern "C" fn($($argument),*) -> $result>(symbol) }
                    },)* })
                }
            }
        };
    }

    fn symbol(handle: Pointer, name: &CStr) -> Option<Pointer> {
        // SAFETY: `handle` comes from a successful dlopen and is never closed.
        let symbol = unsafe { libc::dlsym(handle, name.as_ptr()) };
        (!symbol.is_null()).then_some(symbol)
    }

    library! {
        BIO_new_mem_buf: fn(Constant, c_int) -> Pointer;
        BIO_free: fn(Pointer) -> c_int;
        PEM_read_bio_PrivateKey: fn(Pointer, *mut Pointer, Constant, Pointer) -> Pointer;
        EVP_PKEY_free: fn(Pointer) -> ();
        EVP_MD_CTX_new: fn() -> Pointer;
        EVP_MD_CTX_free: fn(Pointer) -> ();
        EVP_sha256: fn() -> Constant;
        EVP_DigestSignInit: fn(Pointer, *mut Pointer, Constant, Pointer, Pointer) -> c_int;
        EVP_DigestSign: fn(Pointer, *mut u8, *mut usize, *const u8, usize) -> c_int;
        EVP_CIPHER_CTX_new: fn() -> Pointer;
        EVP_CIPHER_CTX_free: fn(Pointer) -> ();
        EVP_aes_256_gcm: fn() -> Constant;
        EVP_EncryptInit_ex: fn(Pointer, Constant, Pointer, *const u8, *const u8) -> c_int;
        EVP_EncryptUpdate: fn(Pointer, *mut u8, *mut c_int, *const u8, c_int) -> c_int;
        EVP_EncryptFinal_ex: fn(Pointer, *mut u8, *mut c_int) -> c_int;
        EVP_CIPHER_CTX_ctrl: fn(Pointer, c_int, c_int, Pointer) -> c_int;
        EVP_DigestVerifyInit: fn(Pointer, *mut Pointer, Constant, Pointer, Pointer) -> c_int;
        EVP_DigestVerify: fn(Pointer, *const u8, usize, *const u8, usize) -> c_int;
    }

    fn library() -> Option<&'static Library> {
        static LIBRARY: OnceLock<Option<Library>> = OnceLock::new();
        LIBRARY.get_or_init(Library::open).as_ref()
    }

    pub fn available() -> bool {
        library().is_some()
    }

    const GET_TAG: c_int = 0x10;

    /// Never prompts for a passphrase: an encrypted key is simply refused.
    extern "C" fn no_passphrase(_: *mut c_char, _: c_int, _: c_int, _: *mut c_void) -> c_int {
        0
    }

    /// RSASSA-PKCS1-v1_5 with SHA-256 over `data`, using an unencrypted PEM private key.
    pub fn sign(pem: &str, data: &[u8]) -> Option<Vec<u8>> {
        let c = library()?;
        // SAFETY: every pointer is checked before use and freed once; the BIO only reads `pem`,
        // which outlives it, and the signature buffer has the size that OpenSSL asked for.
        unsafe {
            let bio = (c.BIO_new_mem_buf)(pem.as_ptr().cast(), c_int::try_from(pem.len()).ok()?);
            if bio.is_null() {
                return None;
            }
            let key = (c.PEM_read_bio_PrivateKey)(bio, null_mut(), no_passphrase as *const c_void, null_mut());
            (c.BIO_free)(bio);
            if key.is_null() {
                return None;
            }
            let context = (c.EVP_MD_CTX_new)();
            let mut length = 0usize;
            let mut signature = Vec::new();
            let mut done = !context.is_null()
                && (c.EVP_DigestSignInit)(context, null_mut(), (c.EVP_sha256)(), null_mut(), key) == 1
                && (c.EVP_DigestSign)(context, null_mut(), &mut length, data.as_ptr(), data.len()) == 1;
            if done {
                signature.resize(length, 0);
                done = (c.EVP_DigestSign)(context, signature.as_mut_ptr(), &mut length, data.as_ptr(), data.len()) == 1;
            }
            (c.EVP_MD_CTX_free)(context);
            (c.EVP_PKEY_free)(key);
            signature.truncate(length);
            done.then_some(signature)
        }
    }

    /// AES-256-GCM: the ciphertext followed by the 16-byte tag.
    pub fn seal(key: &[u8; 32], nonce: &[u8; 12], aad: &[u8], text: &[u8]) -> Option<Vec<u8>> {
        let (aad_length, text_length) = (c_int::try_from(aad.len()).ok()?, c_int::try_from(text.len()).ok()?);
        let c = library()?;
        let mut output = vec![0u8; text.len() + 16];
        // SAFETY: GCM is a stream mode, so the ciphertext is exactly as long as the text; the tag
        // is written into the 16 bytes reserved after it.
        unsafe {
            let context = (c.EVP_CIPHER_CTX_new)();
            if context.is_null() {
                return None;
            }
            let mut written: c_int = 0;
            let done = (c.EVP_EncryptInit_ex)(context, (c.EVP_aes_256_gcm)(), null_mut(), key.as_ptr(), nonce.as_ptr()) == 1
                && (c.EVP_EncryptUpdate)(context, null_mut(), &mut written, aad.as_ptr(), aad_length) == 1
                && (c.EVP_EncryptUpdate)(context, output.as_mut_ptr(), &mut written, text.as_ptr(), text_length) == 1
                && written == text_length
                && (c.EVP_EncryptFinal_ex)(context, output.as_mut_ptr().add(text.len()), &mut written) == 1
                && (c.EVP_CIPHER_CTX_ctrl)(context, GET_TAG, 16, output.as_mut_ptr().add(text.len()).cast()) == 1;
            (c.EVP_CIPHER_CTX_free)(context);
            done.then_some(output)
        }
    }

    /// A generated key and the matching check, for the unit test.
    #[cfg(test)]
    pub fn verify(pem: &str, data: &[u8], signature: &[u8]) -> bool {
        let c = library().unwrap();
        unsafe {
            let bio = (c.BIO_new_mem_buf)(pem.as_ptr().cast(), pem.len() as c_int);
            let key = (c.PEM_read_bio_PrivateKey)(bio, null_mut(), no_passphrase as *const c_void, null_mut());
            (c.BIO_free)(bio);
            let context = (c.EVP_MD_CTX_new)();
            assert_eq!((c.EVP_DigestVerifyInit)(context, null_mut(), (c.EVP_sha256)(), null_mut(), key), 1);
            let valid =
                (c.EVP_DigestVerify)(context, signature.as_ptr(), signature.len(), data.as_ptr(), data.len()) == 1;
            (c.EVP_MD_CTX_free)(context);
            (c.EVP_PKEY_free)(key);
            valid
        }
    }

    #[cfg(test)]
    pub fn new_key() -> String {
        type Generate = unsafe extern "C" fn(Pointer, *const c_char, *const c_char, ...) -> Pointer;
        type Write = unsafe extern "C" fn(Pointer, Pointer, Constant, *const u8, c_int, Constant, Pointer) -> c_int;
        assert!(available());
        unsafe {
            let handle = [c"libcrypto.so.3", c"libcrypto.so.4", c"libcrypto.so"]
                .into_iter()
                .map(|name| libc::dlopen(name.as_ptr(), libc::RTLD_NOW))
                .find(|handle| !handle.is_null())
                .unwrap();
            let find = |name| symbol(handle, name).unwrap();
            let generate: Generate = std::mem::transmute(find(c"EVP_PKEY_Q_keygen"));
            let write: Write = std::mem::transmute(find(c"PEM_write_bio_PrivateKey"));
            let memory: unsafe extern "C" fn() -> Constant = std::mem::transmute(find(c"BIO_s_mem"));
            let create: unsafe extern "C" fn(Constant) -> Pointer = std::mem::transmute(find(c"BIO_new"));
            let read: unsafe extern "C" fn(Pointer, Pointer, c_int) -> c_int = std::mem::transmute(find(c"BIO_read"));
            let key = generate(null_mut(), std::ptr::null(), c"RSA".as_ptr(), 2048usize);
            let bio = create(memory());
            assert_eq!(write(bio, key, std::ptr::null(), std::ptr::null(), 0, std::ptr::null(), null_mut()), 1);
            let mut data = vec![0u8; 8192];
            let length = read(bio, data.as_mut_ptr().cast(), 8192);
            data.truncate(length as usize);
            String::from_utf8(data).unwrap()
        }
    }
}

struct Account {
    email: String,
    key: String,
    token_url: String,
    send_url: String,
}

/// What the phone needs to receive messages: public identifiers of the Firebase app.
struct Client {
    project_id: String,
    application_id: String,
    api_key: String,
    sender_id: String,
}

#[derive(Default)]
struct State {
    master: Vec<u8>,
    cursor: Option<i64>,
    tokens: BTreeMap<i64, String>,
}

pub struct Push {
    data: PathBuf,
    account: Account,
    client: Client,
    state: Mutex<State>,
    access: Mutex<Option<(String, Instant)>>,
}

struct Event {
    id: i64,
    key: String,
    category: String,
    severity: String,
    title: String,
    message: String,
    created_at: String,
}

enum Outcome {
    Sent,
    /// The app was removed or its registration changed: forget the token.
    Gone,
    Retry,
}

fn random(length: usize) -> std::io::Result<Vec<u8>> {
    let mut bytes = vec![0u8; length];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// The first four groups of a global IPv6 address: the home network, not a device.
fn prefix(address: &str) -> Option<String> {
    let parts = address.parse::<Ipv6Addr>().ok()?.segments();
    (parts[0] & 0xe000 == 0x2000).then(|| format!("{:x}:{:x}:{:x}:{:x}", parts[0], parts[1], parts[2], parts[3]))
}

/// Text placed in a curl configuration line: quotes and backslashes escaped, one line only.
fn quoted(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            '\n' | '\r' => {}
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

/// POST through curl. The secrets go through stdin, never through the visible command line.
async fn post(url: &str, headers: &[String], body: &str) -> Option<(u16, String)> {
    let mut config = format!("url = {}\ndata-raw = {}\nwrite-out = \"\\n%{{http_code}}\"\n", quoted(url), quoted(body));
    for line in headers {
        config.push_str(&format!("header = {}\n", quoted(line)));
    }
    let mut child = tokio::process::Command::new("curl")
        .args(["-q", "-sS", "--proto", "=http,https", "--connect-timeout", "10", "--max-time", "25", "--config", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .ok()?;
    let mut stdin = child.stdin.take()?;
    stdin.write_all(config.as_bytes()).await.ok()?;
    drop(stdin);
    let output = child.wait_with_output().await.ok()?;
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    let (body, status) = text.rsplit_once('\n')?;
    Some((status.trim().parse().ok().filter(|s| *s > 0)?, body.to_owned()))
}

impl Push {
    fn load(data: &Path) -> Option<Self> {
        let folder = data.join("push");
        let account = read_json(&folder.join("service-account.json"))?;
        let app = read_json(&folder.join("google-services.json"))?;
        let text = |value: &Value| value.as_str().filter(|v| !v.is_empty()).map(str::to_owned);
        let project = text(&account["project_id"])?;
        let client = app["client"].as_array()?.iter().find(|c| {
            c["client_info"]["android_client_info"]["package_name"] == "ro.cloudinbuzunar.monitor"
        })?;
        // Only the automated tests replace Google, and only with this same machine.
        let local = std::env::var("CLOUD_PUSH_TEST_ENDPOINT").ok().filter(|v| v.starts_with("http://127.0.0.1:"));
        let (oauth, messaging) = match &local {
            Some(base) => (base.clone(), base.clone()),
            None => ("https://oauth2.googleapis.com".into(), "https://fcm.googleapis.com".into()),
        };
        let push = Self {
            account: Account {
                email: text(&account["client_email"])?,
                key: text(&account["private_key"])?,
                token_url: format!("{oauth}/token"),
                send_url: format!("{messaging}/v1/projects/{project}/messages:send"),
            },
            client: Client {
                application_id: text(&client["client_info"]["mobilesdk_app_id"])?,
                api_key: text(&client["api_key"][0]["current_key"])?,
                sender_id: text(&app["project_info"]["project_number"])?,
                project_id: project,
            },
            data: data.to_owned(),
            state: Mutex::default(),
            access: Mutex::default(),
        };
        let mut state = State::default();
        if let Some(saved) = read_json(&push.state_path()) {
            state.master = saved["master"].as_str().and_then(b64_decode).unwrap_or_default();
            state.cursor = saved["cursor"].as_i64();
            for (device, token) in saved["tokens"].as_object().into_iter().flatten() {
                if let (Ok(device), Some(token)) = (device.parse(), token.as_str()) {
                    state.tokens.insert(device, token.to_owned());
                }
            }
        }
        if state.master.len() != 32 {
            state.master = random(32).ok()?;
            push.save(&state).ok()?;
        }
        *push.state.lock().ok()? = state;
        Some(push)
    }

    fn state_path(&self) -> PathBuf {
        self.data.join("push").join("state.json")
    }

    fn save(&self, state: &State) -> std::io::Result<()> {
        let tokens: serde_json::Map<String, Value> =
            state.tokens.iter().map(|(device, token)| (device.to_string(), json!(token))).collect();
        let saved = json!({"master": b64_encode(&state.master), "cursor": state.cursor, "tokens": tokens});
        let (path, temporary) = (self.state_path(), self.state_path().with_extension("new"));
        let mut file = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&temporary)?;
        file.write_all(saved.to_string().as_bytes())?;
        file.sync_all()?;
        std::fs::rename(temporary, path)
    }

    /// Changes the saved state; a failed write is reported to the caller, not hidden.
    fn update(&self, change: impl FnOnce(&mut State)) -> Option<()> {
        let mut state = self.state.lock().ok()?;
        change(&mut state);
        self.save(&state).ok()
    }

    /// Each phone has its own key, so losing one phone does not expose the others.
    fn device_key(&self, device: i64) -> Option<[u8; 32]> {
        let state = self.state.lock().ok()?;
        let mut mac = Hmac::<Sha256>::new_from_slice(&state.master).ok()?;
        mac.update(format!("push-device-{device}").as_bytes());
        Some(mac.finalize().into_bytes().into())
    }

    fn home(&self) -> Option<String> {
        let network = read_json(&self.data.join("runtime").join("network-ipv6.json"))?;
        let saved = &network["last_stable_global"];
        prefix(saved.as_str().or_else(|| saved[0].as_str())?)
    }

    fn configuration(&self, device: i64) -> Option<Value> {
        Some(json!({
            "enabled": true,
            "project_id": self.client.project_id,
            "application_id": self.client.application_id,
            "api_key": self.client.api_key,
            "sender_id": self.client.sender_id,
            "key": b64_encode(&self.device_key(device)?),
            "home": self.home(),
        }))
    }

    fn sealed(&self, device: i64, event: &Event) -> Option<String> {
        let cut = |text: &str, limit: usize| text.chars().take(limit).collect::<String>();
        let text = json!({
            "id": event.id, "key": event.key, "category": event.category, "severity": event.severity,
            "title": cut(&event.title, 150), "message": cut(&event.message, 500),
            "at": event.created_at, "home": self.home(),
        })
        .to_string();
        let nonce: [u8; 12] = random(12).ok()?.try_into().ok()?;
        let mut packet = nonce.to_vec();
        packet.extend(crypto::seal(&self.device_key(device)?, &nonce, AAD, text.as_bytes())?);
        Some(b64_encode(&packet))
    }

    async fn access_token(&self) -> Option<String> {
        if let Some((token, until)) = self.access.lock().ok()?.as_ref() {
            if Instant::now() < *until {
                return Some(token.clone());
            }
        }
        let now = Utc::now().timestamp();
        let claims = json!({
            "iss": self.account.email, "scope": "https://www.googleapis.com/auth/firebase.messaging",
            "aud": "https://oauth2.googleapis.com/token", "iat": now, "exp": now + 3600,
        });
        let unsigned = format!(
            "{}.{}",
            b64_encode(br#"{"alg":"RS256","typ":"JWT"}"#),
            b64_encode(claims.to_string().as_bytes())
        );
        let Some(signature) = crypto::sign(&self.account.key, unsigned.as_bytes()) else {
            eprintln!("push: the private key in service-account.json cannot be used");
            return None;
        };
        let signature = b64_encode(&signature);
        let body = format!("grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer&assertion={unsigned}.{signature}");
        let (status, reply) = post(&self.account.token_url, &[], &body).await?;
        let reply: Value = serde_json::from_str(&reply).unwrap_or(Value::Null);
        let Some(token) = reply["access_token"].as_str().filter(|_| status == 200) else {
            eprintln!("push: Google refused the sign-in (HTTP {status})");
            return None;
        };
        let valid = reply["expires_in"].as_u64().unwrap_or(3600).saturating_sub(300);
        *self.access.lock().ok()? = Some((token.to_owned(), Instant::now() + Duration::from_secs(valid)));
        Some(token.to_owned())
    }

    async fn send(&self, device: i64, token: &str, event: &Event) -> Outcome {
        let (Some(access), Some(sealed)) = (self.access_token().await, self.sealed(device, event)) else {
            return Outcome::Retry;
        };
        let body = json!({"message": {
            "token": token, "data": {"p": sealed}, "android": {"priority": "HIGH", "ttl": "3600s"},
        }})
        .to_string();
        let headers = [format!("Authorization: Bearer {access}"), "Content-Type: application/json".into()];
        match post(&self.account.send_url, &headers, &body).await {
            Some((200, _)) => Outcome::Sent,
            Some((404, _)) => Outcome::Gone,
            Some((status, reply)) => {
                if status == 401 {
                    if let Ok(mut access) = self.access.lock() {
                        *access = None;
                    }
                }
                eprintln!("push: delivery failed (HTTP {status})");
                // A malformed token never becomes valid; anything else may be temporary.
                if status == 400 && reply.contains("registration token") { Outcome::Gone } else { Outcome::Retry }
            }
            None => Outcome::Retry,
        }
    }

    /// New alerts and the phones that should hear about them.
    fn pending(&self, database: &Path) -> Option<(Vec<Event>, Vec<(i64, String)>)> {
        let db = open(database, false).ok()?;
        let cursor = self.state.lock().ok()?.cursor;
        let Some(cursor) = cursor else {
            let last = db.query_row("SELECT coalesce(max(id), 0) FROM system_alert_events", [], |r| r.get(0)).ok()?;
            self.update(|state| state.cursor = Some(last))?;
            return Some((Vec::new(), Vec::new()));
        };
        let mut query = db
            .prepare_cached(
                "SELECT id, alert_key, category, severity, title, message, created_at, event_type
                 FROM system_alert_events WHERE id > ?1 ORDER BY id LIMIT 20",
            )
            .ok()?;
        let rows = query
            .query_map([cursor], |r| {
                Ok((
                    Event {
                        id: r.get(0)?,
                        key: r.get(1)?,
                        category: r.get(2)?,
                        severity: r.get(3)?,
                        title: r.get(4)?,
                        message: r.get(5)?,
                        created_at: r.get(6)?,
                    },
                    r.get::<_, String>(7)?,
                ))
            })
            .ok()?
            .collect::<rusqlite::Result<Vec<_>>>()
            .ok()?;
        let Some(last) = rows.last().map(|(event, _)| event.id) else {
            return Some((Vec::new(), Vec::new()));
        };
        let events: Vec<Event> =
            rows.into_iter().filter(|(event, kind)| wanted(event, kind, Utc::now())).map(|(event, _)| event).collect();
        if events.is_empty() {
            self.update(|state| state.cursor = Some(last))?;
            return Some((Vec::new(), Vec::new()));
        }
        let tokens = self.state.lock().ok()?.tokens.clone();
        let devices = tokens.into_iter().filter(|(device, _)| allowed(&db, *device)).collect();
        Some((events, devices))
    }
}

/// Only new problems: no reminders, no "resolved" messages, no web page changes.
fn wanted(event: &Event, kind: &str, now: DateTime<Utc>) -> bool {
    matches!(kind, "triggered" | "test")
        && event.category != "watcher"
        && DateTime::parse_from_rfc3339(&event.created_at)
            .is_ok_and(|at| now.signed_duration_since(at) < Span::minutes(MAX_AGE_MINUTES))
}

fn allowed(db: &Connection, device: i64) -> bool {
    db.query_row(
        "SELECT 1 FROM monitor_devices d JOIN users u ON u.id = d.user_id
         WHERE d.id = ?1 AND d.revoked_at IS NULL AND u.is_active = 1 AND u.role = 'admin'",
        [device],
        |_| Ok(()),
    )
    .optional()
    .is_ok_and(|row| row.is_some())
}

/// The paired phone that signed this request with its token: `(id, name)`.
pub(crate) fn device(db: &Connection, headers: &HeaderMap) -> Option<(i64, String)> {
    let token = headers.get(header::AUTHORIZATION)?.to_str().ok()?.strip_prefix("Bearer ")?.trim();
    if token.is_empty() {
        return None;
    }
    db.query_row(
        "SELECT d.id, d.device_name FROM monitor_devices d JOIN users u ON u.id = d.user_id
         WHERE d.token_hash = ?1 AND d.revoked_at IS NULL AND u.is_active = 1 AND u.role = 'admin'",
        params![format!("{:x}", Sha256::digest(token.as_bytes()))],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .ok()
}

/// `POST /api/system/push/register`, for paired phones. `token`: null only asks for the settings,
/// an empty text stops the notifications, anything else is the phone's Firebase address.
pub async fn handle(files: Arc<Files>, req: Request) -> Result<Response, Request> {
    if req.method() != Method::POST || req.uri().path() != "/api/system/push/register" {
        return Err(req);
    }
    let headers = req.headers().clone();
    let database = files.db.clone();
    let Some((id, _)) = blocking(move || device(&*open(&database, false).ok()?, &headers)).await else {
        return Ok(error(StatusCode::UNAUTHORIZED, "Monitor device authentication required"));
    };
    let body = match tokio::time::timeout(Duration::from_secs(10), to_bytes(req.into_body(), 8192)).await {
        Ok(Ok(bytes)) => serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null),
        _ => Value::Null,
    };
    let token = match &body["token"] {
        Value::Null if body.is_object() => None,
        Value::String(token) if token.len() <= 4096 && token.bytes().all(|b| b.is_ascii_graphic()) => Some(token.clone()),
        _ => return Ok(error(StatusCode::BAD_REQUEST, "The push registration is invalid.")),
    };
    let Some(push) = ACTIVE.get().cloned() else {
        return Ok(Json(json!({"enabled": false})).into_response());
    };
    let reply = blocking(move || {
        if let Some(token) = token {
            let known = push.state.lock().ok()?.tokens.get(&id).cloned().unwrap_or_default();
            if known != token {
                push.update(|state| {
                    // The same installation paired again keeps a single registration.
                    state.tokens.retain(|_, old| *old != token);
                    if token.is_empty() {
                        state.tokens.remove(&id);
                    } else {
                        state.tokens.insert(id, token);
                    }
                })?;
            }
        }
        push.configuration(id)
    })
    .await;
    let mut response = match reply {
        Some(reply) => Json(reply).into_response(),
        None => error(StatusCode::SERVICE_UNAVAILABLE, "The push settings are not available."),
    };
    response.headers_mut().insert(header::CACHE_CONTROL, header::HeaderValue::from_static("no-store"));
    Ok(response)
}

async fn run(push: Arc<Push>) {
    let database = push.data.join("cloud-in-buzunar.sqlite3");
    let mut wait = POLL;
    loop {
        tokio::time::sleep(wait).await;
        wait = POLL;
        let (reader, path) = (push.clone(), database.clone());
        let Some((events, mut devices)) = blocking(move || reader.pending(&path)).await else {
            wait = Duration::from_secs(30);
            continue;
        };
        for event in events {
            let (mut retry, mut gone) = (false, Vec::new());
            for (device, token) in &devices {
                match push.send(*device, token, &event).await {
                    Outcome::Sent => {}
                    Outcome::Gone => {
                        gone.push(*device);
                        push.update(|state| {
                            state.tokens.remove(device);
                        });
                    }
                    Outcome::Retry => retry = true,
                }
            }
            devices.retain(|(device, _)| !gone.contains(device));
            if retry {
                // The phone ignores an event it already showed, so repeating is harmless.
                wait = Duration::from_secs(20);
                break;
            }
            push.update(|state| state.cursor = Some(event.id));
        }
    }
}

pub fn start(data: &Path) {
    let Some(push) = Push::load(data) else {
        return;
    };
    if !crypto::available() {
        eprintln!("push: libcrypto is missing, notifications are off");
        return;
    }
    let push = Arc::new(push);
    if ACTIVE.set(push.clone()).is_ok() {
        tokio::spawn(run(push));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signature_is_valid_rs256() {
        let key = crypto::new_key();
        let signature = crypto::sign(&key, b"header.claims").unwrap();
        assert_eq!(signature.len(), 256);
        assert!(crypto::verify(&key, b"header.claims", &signature));
        assert!(!crypto::verify(&key, b"header.other", &signature));
        assert!(crypto::sign("not a key", b"x").is_none());
    }

    #[test]
    fn sealing_matches_the_gcm_specification() {
        // NIST GCM test case 14: zero key, zero nonce, one zero block.
        let hex: String =
            crypto::seal(&[0; 32], &[0; 12], b"", &[0; 16]).unwrap().iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, "cea7403d4d606b6e074ec5d3baf39d18d0d1c8a799996bf0265b98b5d48ab919");
    }

    #[test]
    fn only_new_problems_are_pushed() {
        let now = Utc::now();
        let event = |category: &str, minutes: i64| Event {
            id: 1,
            key: "k".into(),
            category: category.into(),
            severity: "warning".into(),
            title: String::new(),
            message: String::new(),
            created_at: (now - Span::minutes(minutes)).to_rfc3339(),
        };
        assert!(wanted(&event("charger", 1), "triggered", now));
        assert!(wanted(&event("test", 1), "test", now));
        assert!(!wanted(&event("charger", 1), "resolved", now));
        assert!(!wanted(&event("charger", 1), "repeated", now));
        assert!(!wanted(&event("watcher", 1), "triggered", now));
        assert!(!wanted(&event("charger", 61), "triggered", now));
    }

    #[test]
    fn home_prefix_and_curl_quoting() {
        assert_eq!(prefix("2001:db8:12:3400:1::5").as_deref(), Some("2001:db8:12:3400"));
        assert_eq!(prefix("fe80::1"), None);
        assert_eq!(prefix("fd7a:115c:a1e0::1"), None);
        assert_eq!(quoted("a\"b\\c\nd"), r#""a\"b\\cd""#);
    }
}
