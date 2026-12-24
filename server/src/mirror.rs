//! The phone's own screen in the browser, with touch and keys. Administrators only, and only after
//! entering the password again: whoever holds this page holds the phone.
//!
//!   `POST /api/mirror/start`   `{"password"}` → `{"token"}`; one session at a time, the newest wins
//!   `GET  /api/mirror/stream`  the picture: frames of `kind (1 byte) length (4 bytes) data`
//!   `POST /api/mirror/input`   `{"commands": [["touch","down",0,x,y], ["key","back"], ["text","…"]]}`
//!   `POST /api/mirror/stop`
//!
//! The last three need the token in `X-Mirror-Token`, which never leaves that browser tab. The
//! work as root is done by `mirror_root.rs`, a process that lives as long as the stream.

use crate::{
    auth::{Auth, Confirmation, buffer, confirm_password, json_object},
    files::{Files, blocking, error, find_user, open},
    mirror_root,
};
use axum::{
    Json,
    body::Body,
    extract::Request,
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use chrono::Utc;
use serde_json::{Value, json};
use std::{
    process::Stdio,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader, DuplexStream},
    sync::{mpsc, oneshot},
    time::timeout,
};
use unicode_normalization::UnicodeNormalization as _;

const IDLE: Duration = Duration::from_secs(10 * 60);
const KEEP_ALIVE: Duration = Duration::from_secs(2);
/// A picture is complete when nothing more of it arrives for this long.
const FRAME_GAP: Duration = Duration::from_millis(10);
/// The phone app reports the lit screen a little later; until then it is still the mirror's doing.
const AFTERGLOW: Duration = Duration::from_secs(15);
const MAX_COMMANDS: usize = 200;
const MAX_TEXT: usize = 500;

const KIND_NOTHING: u8 = 0;
const KIND_PICTURE: u8 = 1;
const KIND_WHOLE_PICTURE: u8 = 3;
const KIND_MESSAGE: u8 = 2;

struct Viewer {
    commands: mpsc::Sender<String>,
    /// Dropping it ends the stream.
    _stop: oneshot::Sender<()>,
    number: u64,
}

struct Session {
    token: String,
    user_id: i64,
    used: Instant,
    viewer: Option<Viewer>,
    viewers: u64,
}

static SESSION: Mutex<Option<Session>> = Mutex::new(None);
static LAST_SEEN: Mutex<Option<Instant>> = Mutex::new(None);

/// The screen is lit because someone is using the mirror, not because someone touched the phone.
pub fn watching() -> bool {
    LAST_SEEN.lock().ok().and_then(|seen| *seen).is_some_and(|seen| seen.elapsed() < AFTERGLOW)
}

fn seen() {
    if let Ok(mut last) = LAST_SEEN.lock() {
        *last = Some(Instant::now());
    }
}

/// Works on the session with this token, if it still exists.
fn with_session<T>(headers: &HeaderMap, user_id: i64, work: impl FnOnce(&mut Session) -> T) -> Option<T> {
    let token = headers.get("x-mirror-token")?.to_str().ok()?;
    let mut current = SESSION.lock().ok()?;
    if current.as_ref().is_some_and(|session| session.used.elapsed() > IDLE) {
        *current = None;
    }
    let session = current.as_mut()?;
    let equal = session.token.len() == token.len()
        && session.token.bytes().zip(token.bytes()).fold(0, |all, (a, b)| all | (a ^ b)) == 0;
    (equal && session.user_id == user_id).then(|| work(session))
}

// ------------------------------------------------------------- the picture

/// Cuts the recorder's H.264 into pictures. A picture ends where the next one begins, or when
/// `flush` says that nothing more is coming.
#[derive(Default)]
struct Pictures {
    data: Vec<u8>,
    /// Where the search for the next start code continues.
    from: usize,
    has_slice: bool,
    whole: bool,
}

impl Pictures {
    fn take(&mut self, end: usize) -> Option<(bool, Vec<u8>)> {
        let rest = self.data.split_off(end);
        let picture = std::mem::replace(&mut self.data, rest);
        let whole = std::mem::take(&mut self.whole);
        self.from = 0;
        std::mem::take(&mut self.has_slice).then_some((whole, picture))
    }

    fn push(&mut self, bytes: &[u8]) -> Vec<(bool, Vec<u8>)> {
        self.data.extend_from_slice(bytes);
        let mut ready = Vec::new();
        // The byte after the start code (the kind) and the one after it have to be here too.
        while let Some(found) = memchr::memmem::find(&self.data[self.from..], &[0, 0, 1]) {
            let code = self.from + found;
            let (Some(kind), Some(slice)) = (self.data.get(code + 3).map(|b| b & 31), self.data.get(code + 4)) else {
                self.from = code;
                return ready;
            };
            // Kinds 1 and 5 are slices; the first slice of a picture starts with a 1 bit.
            let begins = matches!(kind, 6..=9) || (matches!(kind, 1 | 5) && slice & 0x80 != 0);
            let mut next = code + 4;
            if begins && self.has_slice {
                let start = if code > 0 && self.data[code - 1] == 0 { code - 1 } else { code };
                ready.extend(self.take(start));
                next -= start;
            }
            self.has_slice |= matches!(kind, 1 | 5);
            self.whole |= kind == 5;
            self.from = next;
        }
        self.from = self.from.max(self.data.len().saturating_sub(2));
        ready
    }

    fn flush(&mut self) -> Option<(bool, Vec<u8>)> {
        if self.has_slice { self.take(self.data.len()) } else { None }
    }
}

async fn send(out: &mut DuplexStream, kind: u8, data: &[u8]) -> std::io::Result<()> {
    let mut frame = Vec::with_capacity(5 + data.len());
    frame.push(kind);
    frame.extend_from_slice(&(data.len() as u32).to_be_bytes());
    frame.extend_from_slice(data);
    // A browser that stopped reading must not keep the phone recording.
    timeout(Duration::from_secs(20), out.write_all(&frame)).await?
}

async fn message(out: &mut DuplexStream, text: &str) {
    let _ = send(out, KIND_MESSAGE, json!({"message": text}).to_string().as_bytes()).await;
}

fn root_command(width: u32, rate: u32) -> Option<String> {
    let program = std::env::current_exe().ok()?;
    let program = program.to_str()?.trim_end_matches(" (deleted)").replace('\'', "'\\''");
    Some(format!("exec '{program}' mirror-root {width} {rate}"))
}

async fn show(mut out: DuplexStream, mut commands: mpsc::Receiver<String>, mut stop: oneshot::Receiver<()>, command: String) {
    let child = tokio::process::Command::new("su")
        .args(["-c", &command])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn();
    let Ok(mut child) = child else {
        return message(&mut out, "The phone refused root access.").await;
    };
    let (Some(mut input), Some(mut video), Some(notes)) = (child.stdin.take(), child.stdout.take(), child.stderr.take()) else {
        return;
    };
    // Separate, so that a slow connection delays the picture but never a finger being lifted.
    let typing = tokio::spawn(async move {
        while let Some(line) = commands.recv().await {
            if input.write_all(line.as_bytes()).await.is_err() {
                break;
            }
        }
    });
    let mut notes = BufReader::new(notes).lines();
    let mut notes_open = true;
    let mut pictures = Pictures::default();
    let mut chunk = vec![0u8; 64 * 1024];
    let mut sent = Instant::now();
    loop {
        seen();
        let wait = if pictures.has_slice { FRAME_GAP } else { KEEP_ALIVE };
        let result = tokio::select! {
            _ = &mut stop => break,
            line = notes.next_line(), if notes_open => {
                match line {
                    Ok(Some(line)) => match line.trim() {
                        "no touchscreen" => { message(&mut out, "No touchscreen was found on this phone.").await; break }
                        "recorder failed" => { message(&mut out, "Android could not record the screen.").await; break }
                        "keypad failed" => { message(&mut out, "The Back, Home and typing buttons are not available.").await; Ok(()) }
                        _ => Ok(()),
                    },
                    _ => { notes_open = false; Ok(()) }
                }
            }
            read = timeout(wait, video.read(&mut chunk)) => match read {
                Ok(Ok(0)) | Ok(Err(_)) => { message(&mut out, "The phone closed the picture.").await; break }
                Ok(Ok(count)) => {
                    let mut result = Ok(());
                    for (whole, picture) in pictures.push(&chunk[..count]) {
                        sent = Instant::now();
                        result = send(&mut out, if whole { KIND_WHOLE_PICTURE } else { KIND_PICTURE }, &picture).await;
                        if result.is_err() { break }
                    }
                    result
                }
                Err(_) => match pictures.flush() {
                    Some((whole, picture)) => {
                        sent = Instant::now();
                        send(&mut out, if whole { KIND_WHOLE_PICTURE } else { KIND_PICTURE }, &picture).await
                    }
                    None => Ok(()),
                },
            },
        };
        // Also how a closed tab is noticed while nothing moves on the screen.
        let result = if result.is_ok() && sent.elapsed() >= KEEP_ALIVE {
            sent = Instant::now();
            send(&mut out, KIND_NOTHING, &[]).await
        } else {
            result
        };
        if result.is_err() {
            break;
        }
        let idle = SESSION.lock().is_ok_and(|s| s.as_ref().is_some_and(|s| s.used.elapsed() > IDLE));
        if idle {
            message(&mut out, "Closed after 10 minutes without a touch.").await;
            break;
        }
    }
    // Closed input is the signal to stop recording and turn the screen off again.
    typing.abort();
    let _ = typing.await;
    drop(video);
    if timeout(Duration::from_secs(6), child.wait()).await.is_err() {
        let _ = child.kill().await;
    }
    seen();
}

// ---------------------------------------------------------------- requests

/// Letters Android cannot type this way lose their marks: „ș” becomes „s”.
fn plain(text: &str) -> String {
    text.nfd().filter(|c| *c == ' ' || c.is_ascii_graphic()).take(MAX_TEXT).collect()
}

/// One line for the root process, or nothing if the command is not exactly one of the known ones.
fn line(command: &Value) -> Option<String> {
    let parts = command.as_array()?;
    match (parts.first()?.as_str()?, parts.len()) {
        ("touch", 5) => {
            let action = parts[1].as_str().filter(|a| matches!(*a, "down" | "move" | "up"))?;
            let finger = parts[2].as_i64().filter(|f| (0..mirror_root::FINGERS).contains(f))?;
            let place = |value: &Value| value.as_i64().filter(|v| (0..=mirror_root::FULL).contains(v));
            Some(format!("touch {action} {finger} {} {}\n", place(&parts[3])?, place(&parts[4])?))
        }
        ("key", 2) => {
            let name = parts[1].as_str()?;
            mirror_root::key(name).map(|_| format!("key {name}\n"))
        }
        ("text", 2) => {
            let text = plain(parts[1].as_str()?);
            (!text.is_empty()).then(|| format!("text {text}\n"))
        }
        _ => None,
    }
}

async fn start(auth: &Arc<Auth>, req: Request, user_id: i64) -> Response {
    let Ok((parts, body)) = buffer(req).await else {
        return error(StatusCode::BAD_REQUEST, "The request is incomplete.");
    };
    let password = json_object(&parts.headers, &body).and_then(|p| p.get("password")?.as_str().map(str::to_owned));
    let Some(password) = password.filter(|p| !p.is_empty()) else {
        return error(StatusCode::BAD_REQUEST, "Enter your password.");
    };
    match confirm_password(auth, &parts.headers, user_id, password).await {
        Confirmation::Right => {}
        Confirmation::Wrong => return error(StatusCode::FORBIDDEN, "The password is not correct."),
        Confirmation::TooMany => {
            return error(StatusCode::TOO_MANY_REQUESTS, "Too many attempts. Try again in 10 minutes.");
        }
        Confirmation::Unavailable => return error(StatusCode::SERVICE_UNAVAILABLE, "The password could not be checked."),
    }
    let token = crate::backup::random_hex(32);
    if let Ok(mut current) = SESSION.lock() {
        // The previous session, with its viewer, ends here.
        *current = Some(Session { token: token.clone(), user_id, used: Instant::now(), viewer: None, viewers: 0 });
    }
    eprintln!("{} mirror opened by user {user_id}", Utc::now());
    Json(json!({"token": token})).into_response()
}

fn stream(headers: &HeaderMap, query: Option<&str>, user_id: i64) -> Response {
    let (width, rate) = if query == Some("quality=low") { (480, 1_200_000) } else { (720, 4_000_000) };
    let Some(command) = root_command(width, rate) else {
        return error(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error");
    };
    let (sender, receiver) = mpsc::channel(256);
    let (stop, stopped) = oneshot::channel();
    let opened = with_session(headers, user_id, |session| {
        session.viewers += 1;
        session.used = Instant::now();
        session.viewer = Some(Viewer { commands: sender, _stop: stop, number: session.viewers });
        session.viewers
    });
    let Some(number) = opened else {
        return error(StatusCode::FORBIDDEN, "This mirror session has ended.");
    };
    let (writer, reader) = tokio::io::duplex(256 * 1024);
    tokio::spawn(async move {
        show(writer, receiver, stopped, command).await;
        if let Ok(mut current) = SESSION.lock() {
            if let Some(session) = current.as_mut() {
                if session.viewer.as_ref().is_some_and(|viewer| viewer.number == number) {
                    session.viewer = None;
                }
            }
        }
    });
    let mut response = Response::new(Body::from_stream(tokio_util::io::ReaderStream::with_capacity(reader, 64 * 1024)));
    response.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/octet-stream"));
    response
}

async fn input(req: Request, user_id: i64) -> Response {
    let Ok((parts, body)) = buffer(req).await else {
        return error(StatusCode::BAD_REQUEST, "The request is incomplete.");
    };
    let payload = json_object(&parts.headers, &body);
    let lines: Option<Vec<String>> = payload
        .as_ref()
        .and_then(|p| p.get("commands")?.as_array())
        .filter(|commands| !commands.is_empty() && commands.len() <= MAX_COMMANDS)
        .and_then(|commands| commands.iter().map(line).collect());
    let Some(lines) = lines else {
        return error(StatusCode::BAD_REQUEST, "Unknown command.");
    };
    let viewer = with_session(&parts.headers, user_id, |session| {
        session.used = Instant::now();
        session.viewer.as_ref().map(|viewer| viewer.commands.clone())
    });
    match viewer {
        None => error(StatusCode::FORBIDDEN, "This mirror session has ended."),
        Some(None) => error(StatusCode::CONFLICT, "The picture is not open."),
        // One write for all, so that commands sent together stay together.
        Some(Some(commands)) => match timeout(Duration::from_secs(5), commands.send(lines.concat())).await {
            Ok(Ok(())) => Json(json!({"sent": lines.len()})).into_response(),
            _ => error(StatusCode::CONFLICT, "The picture is not open."),
        },
    }
}

pub async fn handle(files: &Arc<Files>, auth: &Arc<Auth>, req: Request) -> Result<Response, Request> {
    let action = match (req.method(), req.uri().path()) {
        (&Method::POST, "/api/mirror/start") => "start",
        (&Method::GET, "/api/mirror/stream") => "stream",
        (&Method::POST, "/api/mirror/input") => "input",
        (&Method::POST, "/api/mirror/stop") => "stop",
        _ => return Err(req),
    };
    let Some(session) = files.web.session(req.headers(), Utc::now()) else {
        return Ok(error(StatusCode::UNAUTHORIZED, "Authentication required"));
    };
    let (worker, user_id) = (files.clone(), session.user_id);
    let user = blocking(move || find_user(&*open(&worker.db, false).ok()?, user_id)).await;
    match user {
        None => return Ok(error(StatusCode::SERVICE_UNAVAILABLE, "The database is not responding.")),
        Some(Some(user)) if user.active && user.role == "admin" => {}
        Some(Some(user)) if user.active => return Ok(error(StatusCode::FORBIDDEN, "Administrator access required")),
        Some(_) => return Ok(error(StatusCode::UNAUTHORIZED, "Authentication required")),
    }
    let mut response = match action {
        "start" => start(auth, req, user_id).await,
        "stream" => stream(req.headers(), req.uri().query(), user_id),
        "input" => input(req, user_id).await,
        _ => {
            let ended = with_session(req.headers(), user_id, |session| session.used = Instant::now()).is_some();
            if ended {
                if let Ok(mut current) = SESSION.lock() {
                    *current = None;
                }
            }
            Json(json!({"stopped": ended})).into_response()
        }
    };
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response.headers_mut().insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    const START: [u8; 14] = [0, 0, 0, 1, 0x67, 66, 0, 0, 0, 1, 0x68, 1, 0, 0];

    fn sample() -> (Vec<u8>, Vec<(bool, Vec<u8>)>) {
        let first = [&START[..12], &[0, 0, 0, 1, 0x65, 0x88, 1, 2, 3]].concat();
        let second = vec![0, 0, 0, 1, 0x41, 0x9a, 7];
        let third = vec![0, 0, 1, 0x41, 0x9a, 8, 0, 0, 1, 0x41, 0x1a, 9];
        let all = [first.clone(), second.clone(), third.clone()].concat();
        (all, vec![(true, first), (false, second), (false, third)])
    }

    #[test]
    fn pictures_are_whole_however_the_bytes_arrive() {
        let (all, expected) = sample();
        for size in 1..=all.len() {
            let mut pictures = Pictures::default();
            let mut found: Vec<_> = all.chunks(size).flat_map(|chunk| pictures.push(chunk)).collect();
            found.extend(pictures.flush());
            assert_eq!(found, expected, "pieces of {size}");
            assert!(pictures.flush().is_none());
        }
    }

    #[test]
    fn a_flushed_picture_does_not_disturb_the_next() {
        let (_, expected) = sample();
        let mut pictures = Pictures::default();
        for (whole, data) in expected {
            assert!(pictures.push(&data).is_empty());
            assert_eq!(pictures.flush(), Some((whole, data)));
        }
    }

    #[test]
    fn only_known_commands_reach_the_phone() {
        assert_eq!(line(&json!(["touch", "down", 0, 0, 10000])).unwrap(), "touch down 0 0 10000\n");
        assert_eq!(line(&json!(["key", "home"])).unwrap(), "key home\n");
        assert_eq!(line(&json!(["text", "Bună ș\nkey power"])).unwrap(), "text Buna skey power\n");
        for bad in [
            json!(["touch", "down", 0, 0, 10001]),
            json!(["touch", "down", 3, 0, 0]),
            json!(["touch", "down\nkey power", 0, 0, 0]),
            json!(["touch", "down", 0, 0.5, 0]),
            json!(["key", "reboot"]),
            json!(["key", "home", 1]),
            json!(["text", "\n"]),
            json!(["shell", "id"]),
            json!("key"),
            json!([]),
        ] {
            assert!(line(&bad).is_none(), "{bad}");
        }
    }
}
