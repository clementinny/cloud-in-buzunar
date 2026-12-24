//! `GET /api/system/live`: live numbers as Server-Sent Events, for administrators only.
//!
//! One sampler feeds every open page through a broadcast channel. It starts with the first page
//! and stops shortly after the last one closes, so nobody watching costs nothing. Sensors that
//! need root are read by one persistent root shell, using shell builtins only: no process is
//! started per reading.
//!
//! Events: `vitals` every 2 s, `status` (the payload of `/api/system/status`) every 10 s,
//! `alert` when a new alert is stored, `history` once, with the recent `vitals`, on connecting.

use crate::{
    agent::RootShell,
    files::{Files, blocking, error, find_user, open},
    sensors, status,
};
use axum::{
    body::Body,
    extract::Request,
    http::{HeaderValue, Method, StatusCode, header},
    response::Response,
};
use chrono::Utc;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{
    io::AsyncWriteExt,
    sync::{broadcast, watch},
    time::{sleep, timeout},
};

const EVERY: Duration = Duration::from_secs(2);
/// The services are checked once in this many readings.
const STATUS_EVERY: u32 = 5;
/// Three minutes, so the charts of a page opened later are not empty.
const REMEMBERED: usize = 90;
/// Reloading a page must not restart the sampler.
const GRACE: u32 = 5;
const MAX_VIEWERS: usize = 16;
const CHECK_ACCESS: Duration = Duration::from_secs(60);

const SCRIPT: &str = r#"while read -r l; do case $l in cpu*) echo "C $l";; *) break;; esac; done < /proc/stat
while read -r l; do echo "N $l"; done < /proc/net/dev
for c in 0 1 2 3 4 5 6 7 8 9 10 11; do v=; read -r v < /sys/devices/system/cpu/cpu$c/cpufreq/scaling_cur_freq && echo "F $c $v"; done
v=; read -r v < /sys/class/kgsl/kgsl-3d0/gpubusy && echo "G busy $v"
v=; read -r v < /sys/class/kgsl/kgsl-3d0/gpuclk && echo "G clock $v"
for n in capacity temp status voltage_now current_now; do v=; read -r v < /sys/class/power_supply/battery/$n && echo "B $n $v"; done
if [ -z "$live_zones" ]; then for z in /sys/class/thermal/thermal_zone*; do t=; read -r t < $z/type; case $t in cpu*-usr|gpu*-usr) live_zones="$live_zones ${t%%[-s0-9]*}:$z/temp";; esac; done; fi
for z in $live_zones; do v=; read -r v < ${z#*:} && echo "T ${z%%:*} $v"; done"#;

/// Counters that only mean something as a difference between two readings.
struct Counters {
    at: Instant,
    /// `(total, idle)`: the whole processor first, then each core by its number.
    cpu: Vec<Option<(u64, u64)>>,
    network: (u64, u64),
}

fn busy(before: Option<(u64, u64)>, after: Option<(u64, u64)>) -> Option<f64> {
    let (before, after) = (before?, after?);
    let total = after.0.checked_sub(before.0).filter(|t| *t > 0)? as f64;
    let idle = after.1.saturating_sub(before.1) as f64;
    Some(((total - idle) / total * 1000.0).round().clamp(0.0, 1000.0) / 10.0)
}

/// Reads one answer of `SCRIPT`; `at` is when it was taken.
fn vitals(text: &str, at: Instant, before: Option<&Counters>) -> (Value, Option<Counters>) {
    let mut cpu: Vec<Option<(u64, u64)>> = Vec::new();
    let mut clocks: Vec<Option<u64>> = Vec::new();
    let (mut direct, mut every) = (None::<(u64, u64)>, (0u64, 0u64));
    let (mut gpu_usage, mut gpu_clock, mut cpu_heat, mut gpu_heat) = (None, None, None::<f64>, None::<f64>);
    let mut battery = std::collections::HashMap::new();
    for line in text.lines() {
        let Some((kind, rest)) = line.split_once(' ') else { continue };
        let words: Vec<&str> = rest.split_whitespace().collect();
        match (kind, words.as_slice()) {
            ("C", [name, numbers @ ..]) => {
                let numbers: Vec<u64> = numbers.iter().take(8).filter_map(|n| n.parse().ok()).collect();
                let index = match name.strip_prefix("cpu") {
                    Some("") => 0,
                    Some(core) => match core.parse::<usize>() {
                        Ok(core) if core < 64 => core + 1,
                        _ => continue,
                    },
                    None => continue,
                };
                if numbers.len() >= 5 {
                    if cpu.len() <= index {
                        cpu.resize(index + 1, None);
                    }
                    cpu[index] = Some((numbers.iter().sum(), numbers[3] + numbers[4]));
                }
            }
            ("N", _) => {
                let Some((name, numbers)) = rest.split_once(':') else { continue };
                let numbers: Vec<u64> = numbers.split_whitespace().filter_map(|n| n.parse().ok()).collect();
                if name.trim() == "lo" || numbers.len() < 16 {
                    continue;
                }
                every = (every.0 + numbers[0], every.1 + numbers[8]);
                // Traffic of a VPN also passes through the Wi-Fi interface: counted once.
                if name.trim().starts_with("wlan") || name.trim().starts_with("eth") {
                    let sum = direct.unwrap_or_default();
                    direct = Some((sum.0 + numbers[0], sum.1 + numbers[8]));
                }
            }
            ("F", [core, clock]) => {
                if let (Ok(core), Ok(clock)) = (core.parse::<usize>(), clock.parse::<u64>()) {
                    if clocks.len() <= core && core < 64 {
                        clocks.resize(core + 1, None);
                    }
                    if let Some(slot) = clocks.get_mut(core) {
                        *slot = Some(clock / 1000);
                    }
                }
            }
            ("G", ["busy", used, total]) => {
                if let (Ok(used), Ok(total)) = (used.parse::<f64>(), total.parse::<f64>()) {
                    gpu_usage = Some(if total > 0.0 { (used / total * 1000.0).round().clamp(0.0, 1000.0) / 10.0 } else { 0.0 });
                }
            }
            ("G", ["clock", clock]) => gpu_clock = clock.parse::<u64>().ok().map(|c| c / 1_000_000),
            ("B", [name, value @ ..]) => {
                battery.insert(*name, value.join(" "));
            }
            ("T", [name, value]) => {
                let heat = sensors::normalize_temperature(value.parse().ok()).filter(|t| (-40.0..=150.0).contains(t));
                let slot = if name.starts_with('g') { &mut gpu_heat } else { &mut cpu_heat };
                *slot = match (*slot, heat) {
                    (Some(a), Some(b)) => Some(a.max(b)),
                    (a, b) => a.or(b),
                };
            }
            _ => {}
        }
    }
    let number = |name: &str| battery.get(name).and_then(|v| v.parse::<f64>().ok());
    let volts = sensors::normalize_micro(number("voltage_now"));
    let amperes = sensors::normalize_micro(number("current_now"));
    let network = direct.unwrap_or(every);
    let seconds = before.map(|b| at.saturating_duration_since(b.at).as_secs_f64()).filter(|s| *s > 0.1);
    let rate = |now: u64, then: u64| seconds.map(|s| (now.saturating_sub(then) as f64 / s).round() as u64);
    let previous = |index: usize| before.and_then(|b| b.cpu.get(index).copied().flatten());
    let read = (!cpu.is_empty()).then(|| Counters { at, cpu: cpu.clone(), network });
    let value = json!({
        "cpu": busy(previous(0), cpu.first().copied().flatten()),
        "cores": (1..cpu.len()).map(|i| busy(previous(i), cpu[i])).collect::<Vec<_>>(),
        "mhz": clocks,
        "gpu": {"usage": gpu_usage, "mhz": gpu_clock},
        "heat": {"cpu": cpu_heat, "gpu": gpu_heat, "battery": sensors::normalize_temperature(number("temp"))},
        "net": {"down": before.and_then(|b| rate(network.0, b.network.0)), "up": before.and_then(|b| rate(network.1, b.network.1))},
        "battery": {"percent": number("capacity"), "status": battery.get("status"),
                    "watts": volts.zip(amperes).map(|(v, a)| (v * a * 100.0).round() / 100.0)},
    });
    (value, read)
}

struct Hub {
    data: PathBuf,
    db: PathBuf,
    events: broadcast::Sender<Arc<str>>,
    recent: Mutex<VecDeque<Value>>,
    last_status: Mutex<Option<Arc<str>>>,
    sampling: Mutex<bool>,
    viewers: AtomicUsize,
}

static HUB: OnceLock<Arc<Hub>> = OnceLock::new();
static CLOSING: OnceLock<watch::Sender<bool>> = OnceLock::new();

fn closing() -> &'static watch::Sender<bool> {
    CLOSING.get_or_init(|| watch::channel(false).0)
}

/// The server is stopping: open streams end, otherwise they would delay it.
pub fn close() {
    closing().send_replace(true);
}

pub fn start(data: &Path) {
    let _ = HUB.set(Arc::new(Hub {
        data: data.to_owned(),
        db: data.join("cloud-in-buzunar.sqlite3"),
        events: broadcast::channel(16).0,
        recent: Mutex::default(),
        last_status: Mutex::default(),
        sampling: Mutex::new(false),
        viewers: AtomicUsize::new(0),
    }));
}

fn event(name: &str, value: &Value) -> Arc<str> {
    format!("event: {name}\ndata: {value}\n\n").into()
}

struct Viewer(Arc<Hub>);

impl Drop for Viewer {
    fn drop(&mut self) {
        self.0.viewers.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Hub {
    /// Counts one more page and makes sure the sampler runs.
    fn join(self: &Arc<Self>) -> Option<Viewer> {
        if self.viewers.fetch_add(1, Ordering::SeqCst) >= MAX_VIEWERS {
            self.viewers.fetch_sub(1, Ordering::SeqCst);
            return None;
        }
        let viewer = Viewer(self.clone());
        let mut sampling = self.sampling.lock().unwrap_or_else(|e| e.into_inner());
        if !*sampling {
            *sampling = true;
            tokio::spawn(self.clone().sample());
        }
        Some(viewer)
    }

    /// True when the sampler may stop; decided under the lock used by `join`.
    fn finished(&self) -> bool {
        let mut sampling = self.sampling.lock().unwrap_or_else(|e| e.into_inner());
        if self.viewers.load(Ordering::SeqCst) > 0 && !*closing().borrow() {
            return false;
        }
        *sampling = false;
        if let Ok(mut recent) = self.recent.lock() {
            recent.clear();
        }
        if let Ok(mut last) = self.last_status.lock() {
            *last = None;
        }
        true
    }

    async fn sample(self: Arc<Self>) {
        let (mut shell, mut retry_root): (Option<RootShell>, Option<Instant>) = (None, None);
        let (mut before, mut last_alert, mut round, mut alone) = (None::<Counters>, None::<i64>, 0u32, 0u32);
        loop {
            let started = Instant::now();
            alone = if self.viewers.load(Ordering::SeqCst) == 0 { alone + 1 } else { 0 };
            if (alone > GRACE || *closing().borrow()) && self.finished() {
                return;
            }
            if shell.is_none() && retry_root.is_none_or(|at| started >= at) {
                shell = RootShell::spawn().ok();
                retry_root = Some(started + Duration::from_secs(30));
            }
            let text = match shell.as_mut() {
                Some(root) => root.run(SCRIPT, Duration::from_secs(5)).await.ok(),
                None => None,
            };
            if text.is_none() {
                shell = None;
            }
            let (mut value, counters) = vitals(text.as_deref().unwrap_or(""), Instant::now(), before.as_ref());
            before = counters;
            let (data, db) = (self.data.clone(), self.db.clone());
            let local = blocking(move || {
                let memory = sensors::meminfo();
                let total = memory.get("MemTotal").copied().unwrap_or(0);
                let used = total.saturating_sub(memory.get("MemAvailable").copied().unwrap_or(0));
                let newest = open(&db, false)
                    .ok()
                    .and_then(|db| db.query_row("SELECT coalesce(max(id), 0) FROM system_alert_events", [], |r| r.get::<_, i64>(0)).ok());
                Some((json!({"used": used, "total": total}), sensors::storage(&data), status::system_uptime(), newest))
            })
            .await;
            if let Some((memory, disk, uptime, newest)) = local {
                value["ram"] = memory;
                value["disk"] = disk;
                value["uptime"] = json!(uptime.map(|u| u as u64));
                if let Some(newest) = newest {
                    if last_alert.is_some_and(|last| newest > last) {
                        let _ = self.events.send(event("alert", &json!({"id": newest})));
                    }
                    last_alert = Some(newest);
                }
            }
            value["at"] = json!(Utc::now().timestamp_millis());
            let _ = self.events.send(event("vitals", &value));
            if let Ok(mut recent) = self.recent.lock() {
                recent.push_back(value);
                if recent.len() > REMEMBERED {
                    recent.pop_front();
                }
            }
            if round % STATUS_EVERY == 0 {
                // Its own task: a service that answers slowly must not delay the readings.
                let hub = self.clone();
                tokio::spawn(async move {
                    if let Some(found) = status::system_status(hub.data.clone(), hub.db.clone()).await {
                        let message = event("status", &found);
                        if let Ok(mut last) = hub.last_status.lock() {
                            *last = Some(message.clone());
                        }
                        let _ = hub.events.send(message);
                    }
                });
            }
            round = round.wrapping_add(1);
            sleep(EVERY.saturating_sub(started.elapsed())).await;
        }
    }

    fn opening(&self) -> String {
        let recent: Vec<Value> = self.recent.lock().map(|r| r.iter().cloned().collect()).unwrap_or_default();
        let status = self.last_status.lock().ok().and_then(|s| s.clone());
        format!("retry: 3000\n\n{}{}", event("history", &json!(recent)), status.as_deref().unwrap_or(""))
    }
}

/// An active administrator behind this session?
async fn access(files: &Files, user: i64) -> Result<(), Response> {
    let db = files.db.clone();
    match blocking(move || find_user(&*open(&db, false).ok()?, user)?).await.filter(|u| u.active) {
        None => Err(error(StatusCode::UNAUTHORIZED, "Authentication required")),
        Some(user) if user.role != "admin" => Err(error(StatusCode::FORBIDDEN, "Administrator access required")),
        Some(_) => Ok(()),
    }
}

pub async fn handle(files: Arc<Files>, req: Request) -> Result<Response, Request> {
    if req.method() != Method::GET || req.uri().path() != "/api/system/live" {
        return Err(req);
    }
    let Some(session) = files.web.session(req.headers(), Utc::now()) else {
        return Ok(error(StatusCode::UNAUTHORIZED, "Authentication required"));
    };
    let user = session.user_id;
    if let Err(refused) = access(&files, user).await {
        return Ok(refused);
    }
    let Some((hub, viewer)) = HUB.get().cloned().and_then(|hub| hub.join().map(|viewer| (hub, viewer))) else {
        return Ok(error(StatusCode::SERVICE_UNAVAILABLE, "Too many live pages are open."));
    };
    // Subscribed before the opening message: nothing can fall between them.
    let mut events = hub.events.subscribe();
    let opening = hub.opening();
    let (mut writer, reader) = tokio::io::duplex(128 * 1024);
    tokio::spawn(async move {
        let _viewer = viewer;
        let mut stop = closing().subscribe();
        if *stop.borrow_and_update() || writer.write_all(opening.as_bytes()).await.is_err() {
            return;
        }
        let mut check = tokio::time::interval_at(tokio::time::Instant::now() + CHECK_ACCESS, CHECK_ACCESS);
        loop {
            let message = tokio::select! {
                _ = stop.changed() => return,
                _ = check.tick() => None,
                message = events.recv() => Some(message),
            };
            let Some(message) = message else {
                if access(&files, user).await.is_err() {
                    return;
                }
                continue;
            };
            match message {
                // A page that stopped reading is let go; the browser reconnects by itself.
                Ok(message) => match timeout(Duration::from_secs(20), writer.write_all(message.as_bytes())).await {
                    Ok(Ok(())) => {}
                    _ => return,
                },
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => return,
            }
        }
    });
    let mut response = Response::new(Body::from_stream(tokio_util::io::ReaderStream::new(reader)));
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/event-stream; charset=utf-8"));
    // `no-transform`: a proxy that compresses would hold the events back.
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store, no-transform"));
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIRST: &str = "C cpu  100 0 100 800 0 0 0 0 0 0\nC cpu0 50 0 50 400 0 0 0 0 0 0\nN Inter-|   Receive\n\
        N   lo: 9 0 0 0 0 0 0 0 9 0 0 0 0 0 0 0\nN wlan0: 1000 0 0 0 0 0 0 0 500 0 0 0 0 0 0 0\n\
        N  tun0: 700 0 0 0 0 0 0 0 300 0 0 0 0 0 0 0\nF 0 1708800\nG busy 25 100\nG clock 290000000\n\
        B capacity 77\nB temp 265\nB status Not charging\nB voltage_now 4000000\nB current_now -500000\n\
        T cpu 44600\nT cpu 49700\nT gpu 41200\n";
    const SECOND: &str = "C cpu  150 0 150 900 0 0 0 0 0 0\nC cpu0 50 0 50 500 0 0 0 0 0 0\n\
        N wlan0: 5000 0 0 0 0 0 0 0 1500 0 0 0 0 0 0 0\n";

    #[test]
    fn one_reading_has_no_rates_but_two_have() {
        let at = Instant::now();
        let (first, counters) = vitals(FIRST, at, None);
        assert!(first["cpu"].is_null() && first["net"]["down"].is_null());
        assert_eq!(first["mhz"], json!([1708]));
        assert_eq!(first["gpu"], json!({"usage": 25.0, "mhz": 290}));
        assert_eq!(first["heat"], json!({"cpu": 49.7, "gpu": 41.2, "battery": 26.5}));
        assert_eq!(first["battery"], json!({"percent": 77.0, "status": "Not charging", "watts": -2.0}));
        let (second, _) = vitals(SECOND, at + Duration::from_secs(2), counters.as_ref());
        assert_eq!(second["cpu"], json!(50.0));
        assert_eq!(second["cores"], json!([0.0]));
        assert_eq!(second["net"], json!({"down": 2000, "up": 500}));
    }

    #[test]
    fn missing_sensors_stay_empty() {
        let (value, counters) = vitals("", Instant::now(), None);
        assert!(counters.is_none() && value["cpu"].is_null() && value["heat"]["cpu"].is_null());
        assert_eq!(value["cores"], json!([]));
        let (value, _) = vitals("C cpu x\nC cpu999 1 1 1 1 1\nF 99999999 5\nT cpu 999999999\nG busy 1 0\n", Instant::now(), None);
        assert_eq!(value["gpu"]["usage"], json!(0.0));
        assert!(value["heat"]["cpu"].is_null());
    }
}
