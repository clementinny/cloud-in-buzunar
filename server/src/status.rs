//! `/api/system/status` și `/api/ai/status` în Rust (etapa 2b din docs/rust-migration.md).
//!
//! Port al colectorilor din app/system_status.py și app/ai_runtime.py, cu aceleași
//! texte și praguri. Unde Python ar afișa textul unei erori (RPC aria2/Transmission
//! eșuat, director ilizibil, bază de date inaccesibilă) sau bateria nu are o citire
//! recentă de la agent, funcțiile întorc `None`, iar cererea merge la Python.

use crate::agent;
use chrono::{DateTime, SecondsFormat, Utc};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};

/// Citirea agentului e la cel mult un ciclu distanță (60 s); peste 150 s răspunde Python.
const BATTERY_MAX_AGE: Duration = Duration::from_secs(150);

static STARTED: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();

/// Ca `SERVER_STARTED_AT` din Python: rezerva pentru uptime când `/proc/uptime` nu se citește.
pub fn mark_start() {
    STARTED.get_or_init(Instant::now);
}

pub const MODELS: [(&str, &str, &str, &str, &str); 2] = [
    (
        "rapid",
        "Qwen2.5 1.5B Instruct Q4_K_M",
        "Fast · 1.5B",
        "Faster answers and low resource usage.",
        "qwen2.5-1.5b-instruct-q4_k_m.gguf",
    ),
    (
        "quality",
        "Qwen2.5 3B Instruct Q4_K_M",
        "Quality · 3B",
        "Better answers, but generated more slowly.",
        "qwen2.5-3b-instruct-q4_k_m.gguf",
    ),
];

pub fn format_bytes(value: f64) -> String {
    let units = ["B", "KB", "MB", "GB", "TB"];
    let mut size = value.max(0.0);
    let mut unit = units[0];
    for candidate in units {
        unit = candidate;
        if size < 1024.0 || candidate == "TB" {
            break;
        }
        size /= 1024.0;
    }
    if unit == "B" {
        format!("{size:.0} {unit}")
    } else {
        format!("{size:.1} {unit}")
    }
}

pub fn format_duration(seconds: f64) -> String {
    let total = seconds.max(0.0) as i64;
    let (days, rest) = (total / 86400, total % 86400);
    let (hours, minutes) = (rest / 3600, rest % 3600 / 60);
    if days > 0 {
        format!("{days}d {hours}h")
    } else if hours > 0 {
        format!("{hours}h {minutes}m")
    } else {
        format!("{minutes}m")
    }
}

fn metric(label: &str, value: impl ToString) -> Value {
    json!({"label": label, "value": value.to_string()})
}

fn service(id: &str, name: &str, state: &str, summary: &str, metrics: Vec<Value>, impact: &str) -> Value {
    json!({"id": id, "name": name, "state": state, "summary": summary, "metrics": metrics, "impact": impact})
}

/// `datetime.fromtimestamp(t, timezone.utc).isoformat()` din Python.
pub fn python_iso(timestamp: f64) -> Option<String> {
    let mut seconds = timestamp.trunc() as i64;
    let mut micros = ((timestamp - timestamp.trunc()) * 1e6).round_ties_even() as i64;
    if micros >= 1_000_000 {
        seconds += 1;
        micros -= 1_000_000;
    }
    let time = DateTime::<Utc>::from_timestamp(seconds, 0)?;
    let base = time.format("%Y-%m-%dT%H:%M:%S");
    Some(if micros == 0 {
        format!("{base}+00:00")
    } else {
        format!("{base}.{micros:06}+00:00")
    })
}

fn read(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

// ------------------------------------------------------------------ AI

pub(crate) fn llama_pids() -> Vec<(u32, String)> {
    let port = format!("--port {}", crate::ai::llama_port());
    let own = std::process::id();
    let mut found = Vec::new();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return found;
    };
    for entry in entries.flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else {
            continue;
        };
        if pid == own {
            continue;
        }
        let Ok(bytes) = std::fs::read(entry.path().join("cmdline")) else {
            continue;
        };
        // `pgrep -f 'llama-server.*--port 8081'`: comanda completă, cu spații între argumente.
        let command = String::from_utf8_lossy(&bytes).replace('\0', " ");
        if let Some(position) = command.find("llama-server") {
            if command[position..].contains(&port) {
                found.push((pid, command));
            }
        }
    }
    found.sort();
    found
}

fn idle_timeout_minutes(config: Option<&str>) -> i64 {
    let mut configured = None;
    for line in config.unwrap_or("").lines() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((name, value)) = line.split_once('=') else {
            continue;
        };
        if name.trim() == "AI_IDLE_TIMEOUT_MINUTES" {
            configured = Some(value.trim().to_owned());
        }
    }
    match configured.and_then(|v| v.parse::<i64>().ok()) {
        Some(0) => 0,
        Some(m) if (1..=24 * 60).contains(&m) => m,
        _ => 15,
    }
}

/// `get_runtime_status()` din app/ai_runtime.py.
pub async fn ai_runtime(data: &Path) -> Option<Value> {
    let pids = llama_pids();
    let stored = read(&data.join("ai").join("model-mode"))
        .map(|m| m.trim().to_owned())
        .filter(|m| MODELS.iter().any(|(mode, ..)| mode == m))
        .unwrap_or_else(|| "rapid".into());
    let running = pids.iter().find_map(|(_, command)| {
        MODELS
            .iter()
            .find(|(.., file)| command.contains(file))
            .map(|(mode, ..)| mode.to_string())
    });
    let mode = running.unwrap_or(stored);
    let (_, label, _, _, file) = MODELS.iter().find(|(m, ..)| *m == mode)?;
    let online = !pids.is_empty() && agent::ai_healthy().await;
    let last_activity = match read(&data.join("ai").join("last-activity")) {
        Some(text) => {
            let value: f64 = text.trim().parse().ok()?;
            if !value.is_finite() {
                return None;
            }
            (value > 0.0).then_some(value)
        }
        None => None,
    };
    let timeout_minutes = idle_timeout_minutes(read(&data.join("autostart.conf")).as_deref());
    let model_available = data.join("models").join(file).is_file();
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .ok()?
        .as_secs_f64();
    let idle_seconds = match last_activity {
        Some(last) if online && timeout_minutes > 0 => json!(((now - last) as i64).max(0)),
        _ => Value::Null,
    };
    let last_activity_at = match last_activity {
        Some(last) => json!(python_iso(last)?),
        None => Value::Null,
    };
    Some(json!({
        "online": online,
        "sleeping": pids.is_empty() && model_available,
        "auto_start": model_available,
        "mode": mode,
        "model": label,
        "pid": pids.first().map(|(pid, _)| *pid),
        "idle_timeout_minutes": timeout_minutes,
        "idle_seconds": idle_seconds,
        "last_activity_at": last_activity_at,
    }))
}

pub fn model_profiles() -> Value {
    MODELS
        .iter()
        .map(|(mode, _, short, description, _)| json!({"mode": mode, "label": short, "description": description}))
        .collect()
}

// --------------------------------------------------------------- servicii

async fn http_post(port: u16, path: &str, headers: &str, body: &str) -> Option<(u16, String, String)> {
    let exchange = async {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.ok()?;
        let request = format!(
            "POST {path} HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\n{headers}Content-Length: {}\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(request.as_bytes()).await.ok()?;
        // Citește până la Content-Length (sau închiderea conexiunii), cel mult 1 MiB.
        let mut response = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            let read = stream.read(&mut chunk).await.ok()?;
            response.extend_from_slice(&chunk[..read]);
            if response.len() > 1 << 20 {
                return None;
            }
            let Some(end) = response.windows(4).position(|w| w == b"\r\n\r\n") else {
                if read == 0 {
                    return None;
                }
                continue;
            };
            let head = String::from_utf8_lossy(&response[..end]).into_owned();
            let length = head.lines().find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.trim().eq_ignore_ascii_case("Content-Length").then(|| value.trim().parse::<usize>().ok())?
            });
            let body = &response[end + 4..];
            if read == 0 || length.is_some_and(|n| body.len() >= n) {
                let body = &body[..length.unwrap_or(body.len()).min(body.len())];
                let status = head.split_whitespace().nth(1)?.parse().ok()?;
                return Some((status, head, String::from_utf8_lossy(body).into_owned()));
            }
        }
    };
    timeout(Duration::from_secs(5), exchange).await.ok().flatten()
}

fn version(result: &Value) -> Option<String> {
    if !result.is_object() {
        return None;
    }
    match result.get("version") {
        None => Some("Unknown".into()),
        Some(Value::String(v)) => Some(v.clone()),
        Some(_) => None,
    }
}

async fn aria2_version(data: &Path) -> Option<String> {
    let secret = read(&data.join("aria2").join("rpc-secret"))?;
    let secret = secret.trim();
    if secret.is_empty() {
        return None;
    }
    let body = json!({"jsonrpc": "2.0", "id": "cloud-in-buzunar", "method": "aria2.getVersion",
                      "params": [format!("token:{secret}")]})
    .to_string();
    let (status, _, body) = http_post(crate::downloads::port("CLOUD_RUST_ARIA2_PORT", 6800), "/jsonrpc", "", &body).await?;
    let reply: Value = serde_json::from_str(&body).ok()?;
    if status != 200 || reply.get("error").is_some() {
        return None;
    }
    match reply.get("result") {
        None | Some(Value::Null) => Some("Unknown".into()),
        Some(result) if result.as_object().is_some_and(|o| o.is_empty()) => Some("Unknown".into()),
        Some(result) => version(result),
    }
}

async fn transmission_version() -> Option<String> {
    let body = json!({"jsonrpc": "2.0", "id": "cloud-in-buzunar", "method": "session_get", "params": {}}).to_string();
    let mut session = String::new();
    for attempt in 0..2 {
        let (status, head, reply) = http_post(crate::downloads::port("CLOUD_RUST_TRANSMISSION_PORT", 9091), "/transmission/rpc", &session, &body).await?;
        if status == 409 && attempt == 0 {
            let id = head.lines().find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.trim()
                    .eq_ignore_ascii_case("X-Transmission-Session-Id")
                    .then(|| value.trim().to_owned())
            })?;
            if id.is_empty() || id.contains(['\r', '\n']) {
                return None;
            }
            session = format!("X-Transmission-Session-Id: {id}\r\n");
            continue;
        }
        let reply: Value = serde_json::from_str(&reply).ok()?;
        if status != 200 || reply.get("error").is_some() {
            return None;
        }
        return match reply.get("result") {
            None | Some(Value::Null) => Some("Unknown".into()),
            Some(result) => version(result),
        };
    }
    None
}

fn statvfs(path: &Path) -> Option<(f64, f64)> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let path = CString::new(path.as_os_str().as_bytes()).ok()?;
    // SAFETY: `statvfs` scrie doar în structura locală, inițializată cu zero.
    let mut stats: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(path.as_ptr(), &mut stats) } != 0 {
        return None;
    }
    Some((
        stats.f_blocks as f64 * stats.f_frsize as f64,
        stats.f_bavail as f64 * stats.f_frsize as f64,
    ))
}

fn storage(data: &Path) -> Option<Value> {
    let (total, free) = statvfs(data)?;
    let percent = if total > 0.0 { (total - free) / total * 100.0 } else { 0.0 };
    let (state, summary) = if percent >= 95.0 {
        ("critical", "Storage is almost completely full.")
    } else if percent >= 85.0 {
        ("warning", "Free space is starting to run low.")
    } else {
        ("healthy", "There is enough free space.")
    };
    Some(service(
        "storage",
        "Storage",
        state,
        summary,
        vec![
            metric("Free", format_bytes(free)),
            metric("Used", format!("{percent:.1}%")),
            metric("Total", format_bytes(total)),
        ],
        "critical",
    ))
}

fn memory() -> Value {
    let values = read(Path::new("/proc/meminfo")).and_then(|text| {
        let mut map = std::collections::HashMap::new();
        for line in text.lines() {
            let (name, raw) = line.split_once(':')?;
            map.insert(name.to_owned(), raw.split_whitespace().next()?.parse::<f64>().ok()? * 1024.0);
        }
        Some(map)
    });
    let Some((total, available, swap_total, swap_free)) = values.and_then(|m| {
        Some((
            *m.get("MemTotal")?,
            *m.get("MemAvailable")?,
            m.get("SwapTotal").copied().unwrap_or(0.0),
            m.get("SwapFree").copied().unwrap_or(0.0),
        ))
    }) else {
        return service(
            "memory",
            "Memory",
            "unavailable",
            "RAM data is not available in this environment.",
            vec![],
            "none",
        );
    };
    let percent = if total > 0.0 { available / total * 100.0 } else { 0.0 };
    let (state, summary) = if percent < 7.0 {
        ("critical", "Available memory is critically low.")
    } else if percent < 15.0 {
        ("warning", "Available memory is low.")
    } else {
        ("healthy", "Available memory is within normal limits.")
    };
    let mut metrics = vec![
        metric("Available", format_bytes(available)),
        metric("Total RAM", format_bytes(total)),
    ];
    if swap_total != 0.0 {
        metrics.push(metric("Swap used", format_bytes(swap_total - swap_free)));
    }
    service("memory", "Memory", state, summary, metrics, "critical")
}

fn battery() -> Option<Value> {
    let (stamp, reading) = agent::LATEST_BATTERY.lock().ok()?.clone()?;
    if stamp.elapsed() > BATTERY_MAX_AGE {
        return None;
    }
    let status = reading.status.filter(|s| !s.is_empty());
    let temperature = reading.temperature_c;
    let (state, summary) = match temperature {
        Some(t) if t >= 45.0 => ("critical", "The phone is too hot; stop the heavy workloads."),
        Some(t) if t >= 40.0 => ("warning", "The phone is warm; keep an eye on the temperature."),
        _ => ("healthy", "The battery temperature is normal."),
    };
    let mut metrics = Vec::new();
    if let Some(percentage) = reading.percentage {
        metrics.push(metric("Charging", format!("{percentage}%")));
    }
    if let Some(t) = temperature {
        metrics.push(metric("Temperature", format!("{t:.1} °C")));
    }
    if let Some(status) = status {
        metrics.push(metric("Status", status));
    }
    Some(service("battery", "Battery and temperature", state, summary, metrics, "critical"))
}

fn backup(data: &Path) -> Option<Value> {
    let (prefix, suffix) = ("cloud-in-buzunar-", ".tar.gz");
    let mut archives = Vec::new();
    match std::fs::read_dir(data.join("backups")) {
        Ok(entries) => {
            for entry in entries {
                let entry = entry.ok()?;
                let name = entry.file_name();
                let Some(name) = name.to_str() else { continue };
                if name.len() >= prefix.len() + suffix.len() && name.starts_with(prefix) && name.ends_with(suffix) {
                    let meta = std::fs::metadata(entry.path()).ok()?;
                    archives.push((meta.modified().ok()?, meta.len()));
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return None,
    }
    let Some(newest) = archives.iter().map(|(time, _)| *time).max() else {
        return Some(service("backup", "Backup", "warning", "There is no backup.", vec![], "warning"));
    };
    let age = SystemTime::now()
        .duration_since(newest)
        .map_or(0.0, |d| d.as_secs_f64());
    let stale = age > 36.0 * 3600.0;
    let total: u64 = archives.iter().map(|(_, size)| size).sum();
    Some(service(
        "backup",
        "Backup",
        if stale { "warning" } else { "healthy" },
        if stale {
            "The latest backup is older than 36 hours."
        } else {
            "The latest backup is recent."
        },
        vec![
            metric("Latest", format!("{} ago", format_duration(age))),
            metric("Backups kept", archives.len()),
            metric("Space used", format_bytes(total as f64)),
        ],
        "warning",
    ))
}

async fn aria2(data: &Path, config: Option<&str>) -> Option<Value> {
    if !agent::autostart_flag(config, "START_ARIA2", true) {
        return Some(service("aria2", "aria2", "idle", "Stopped on purpose from the resource monitor.", vec![], "none"));
    }
    if !agent::port_open(6800).await {
        return Some(service(
            "aria2",
            "aria2",
            "offline",
            "The HTTP and magnet link service is not responding.",
            vec![],
            "warning",
        ));
    }
    let version = aria2_version(data).await?;
    Some(service(
        "aria2",
        "aria2",
        "healthy",
        "The download service is connected.",
        vec![metric("Version", version)],
        "warning",
    ))
}

async fn transmission(config: Option<&str>) -> Option<Value> {
    if !agent::autostart_flag(config, "START_TRANSMISSION", true) {
        return Some(service(
            "transmission",
            "Transmission",
            "idle",
            "Stopped on purpose from Download Manager.",
            vec![],
            "none",
        ));
    }
    if !agent::port_open(9091).await {
        return Some(service(
            "transmission",
            "Transmission",
            "offline",
            "The BitTorrent service is not responding.",
            vec![],
            "warning",
        ));
    }
    let version = transmission_version().await?;
    Some(service(
        "transmission",
        "Transmission",
        "healthy",
        "The BitTorrent service is connected.",
        vec![metric("Version", version)],
        "warning",
    ))
}

async fn ai(data: &Path, config: Option<&str>) -> Option<Value> {
    let status = ai_runtime(data).await?;
    let model = status["model"].as_str()?.to_owned();
    if status["online"] != true {
        if agent::autostart_flag(config, "START_AI", false) {
            return Some(service(
                "ai",
                "Local AI",
                "offline",
                "AI is enabled, but its process is not responding.",
                vec![metric("Configured model", model)],
                "warning",
            ));
        }
        return Some(service(
            "ai",
            "Local AI",
            "idle",
            "The model is stopped to save resources.",
            vec![metric("Model ready", model)],
            "none",
        ));
    }
    Some(service(
        "ai",
        "Local AI",
        "healthy",
        "llama.cpp is responding on the phone.",
        vec![metric("Model", model), metric("PID", &status["pid"])],
        "none",
    ))
}

fn adguard_port(settings: Option<&str>, name: &str, default: u16) -> u16 {
    let prefix = format!("{name}=");
    for line in settings.unwrap_or("").lines() {
        if let Some(value) = line.strip_prefix(&prefix) {
            let value = value.trim().trim_matches(['\'', '"']);
            return match value.parse::<i64>() {
                Ok(port) if (1..=65535).contains(&port) => port as u16,
                _ => default,
            };
        }
    }
    default
}

async fn tcp_open(port: u16) -> bool {
    matches!(
        timeout(Duration::from_secs(1), TcpStream::connect(("127.0.0.1", port))).await,
        Ok(Ok(_))
    )
}

async fn adguard(data: &Path) -> Value {
    let base = data.join("adguardhome");
    if !base.join("app").join("AdGuardHome").is_file() {
        return service(
            "adguardhome",
            "AdGuard Home",
            "idle",
            "DNS filtering for the home network is not installed.",
            vec![],
            "none",
        );
    }
    let settings = read(&base.join("adguardhome.env"));
    let admin_port = adguard_port(settings.as_deref(), "ADGUARD_ADMIN_PORT", 3000);
    let dns_port = adguard_port(settings.as_deref(), "ADGUARD_DNS_PORT", 1053);
    let (admin, dns) = tokio::join!(tcp_open(admin_port), tcp_open(dns_port));
    let ports = || vec![metric("Dashboard", admin_port), metric("Internal DNS", dns_port)];
    if admin && !base.join("config").join("AdGuardHome.yaml").is_file() {
        return service(
            "adguardhome",
            "AdGuard Home",
            "warning",
            "The service is waiting for its initial setup to be completed.",
            ports(),
            "warning",
        );
    }
    if admin && dns {
        return service("adguardhome", "AdGuard Home", "healthy", "Network DNS filtering is active.", ports(), "critical");
    }
    let online = |up: bool| if up { "online" } else { "offline" };
    service(
        "adguardhome",
        "AdGuard Home",
        "offline",
        "The home DNS is not responding; devices may lose name resolution.",
        vec![metric("Dashboard", online(admin)), metric("DNS", online(dns))],
        "critical",
    )
}

fn ffmpeg_available() -> bool {
    std::env::var_os("PATH").is_some_and(|paths| {
        std::env::split_paths(&paths).any(|dir| {
            let path = dir.join("ffmpeg");
            std::fs::metadata(&path).is_ok_and(|m| {
                use std::os::unix::fs::PermissionsExt;
                m.is_file() && m.permissions().mode() & 0o111 != 0
            })
        })
    })
}

/// Sursa Monitor activă (cu aceleași ștergeri ca `get_active_monitor_source`) și setările REC.
fn monitor_rows(db: &Path) -> rusqlite::Result<(Option<(String, Option<String>)>, Option<(String, String)>)> {
    let mut db = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    db.busy_timeout(Duration::from_secs(3))?;
    let cutoff = (Utc::now() - chrono::Duration::seconds(30)).to_rfc3339_opts(SecondsFormat::Micros, false);
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute("DELETE FROM monitor_sources WHERE last_seen_at < ?1", [cutoff])?;
    let source = tx
        .query_row(
            "SELECT monitor_sources.actual_state, monitor_sources.error_message
             FROM monitor_sources JOIN users ON users.id = monitor_sources.user_id
             ORDER BY monitor_sources.created_at DESC LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if source.is_none() {
        tx.execute("DELETE FROM monitor_sessions", [])?;
    }
    tx.commit()?;
    let recording = db
        .query_row(
            "SELECT desired_mode, actual_mode FROM monitor_recording_settings WHERE id = 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    Ok((source, recording))
}

async fn monitor(db: PathBuf) -> Option<Value> {
    let voices = db.parent().is_some_and(crate::speech::installed);
    let (source, recording) = tokio::task::spawn_blocking(move || monitor_rows(&db)).await.ok()?.ok()?;
    let (desired, actual) = recording.unwrap_or_else(|| ("off".into(), "off".into()));
    let speech = match (ffmpeg_available(), voices) {
        (true, true) => "human voice",
        (true, false) => "active",
        (false, _) => "FFmpeg missing",
    };
    let Some((source_state, error)) = source else {
        return Some(service(
            "monitor",
            "Monitor Android",
            "idle",
            "The Android app is not armed right now.",
            vec![metric("REC configured", desired), metric("Speech analysis", speech)],
            "none",
        ));
    };
    let failed = source_state == "error";
    let summary = match (&error, failed) {
        (Some(message), true) if !message.is_empty() => message.clone(),
        _ => "The Android app is armed and communicating with the server.".into(),
    };
    Some(service(
        "monitor",
        "Monitor Android",
        if failed { "warning" } else { "healthy" },
        &summary,
        vec![
            metric("Source", source_state),
            metric("REC requested", desired),
            metric("REC active", actual),
            metric("Speech analysis", speech),
        ],
        "warning",
    ))
}

fn last_line(path: &Path) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path).ok()?;
    let length = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(length.saturating_sub(16 * 1024))).ok()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let line = text.lines().last().filter(|line| !line.is_empty())?;
    let chars: Vec<char> = line.chars().collect();
    Some(chars[chars.len().saturating_sub(180)..].iter().collect())
}

fn supervisor(data: &Path) -> Value {
    if !data.join("autostart.conf").is_file() {
        return service(
            "supervisor",
            "Autostart and watchdog",
            "idle",
            "Automatic startup is not configured yet.",
            vec![],
            "none",
        );
    }
    let pid = read(&data.join("runtime").join("cloud-watchdog.pid"))
        .and_then(|text| text.trim().parse::<i64>().ok())
        .filter(|pid| {
            std::fs::read(format!("/proc/{pid}/cmdline"))
                .is_ok_and(|command| command.windows(26).any(|w| w == b"cloud-services.sh\0watchdog"))
        });
    let last_event = last_line(&data.join("logs").join("cloud-services.log"));
    let Some(pid) = pid else {
        return service(
            "supervisor",
            "Autostart and watchdog",
            "offline",
            "The watchdog is not running.",
            vec![metric("Latest event", last_event.unwrap_or_else(|| "Unavailable".into()))],
            "warning",
        );
    };
    let mut metrics = vec![metric("PID", pid)];
    if let Some(event) = last_event {
        metrics.push(metric("Latest event", event));
    }
    service(
        "supervisor",
        "Autostart and watchdog",
        "healthy",
        "The services are supervised automatically.",
        metrics,
        "warning",
    )
}

/// Secunde de la pornirea telefonului, cu tot cu somnul. Android nu lasă aplicațiile să citească
/// `/proc/uptime`, dar ceasul kernelului dă aceeași valoare.
pub fn system_uptime() -> Option<f64> {
    let mut time = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: `time` e un timespec valid, pe care apelul doar îl completează.
    (unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut time) } == 0)
        .then(|| time.tv_sec as f64 + time.tv_nsec as f64 / 1e9)
}

async fn web(data: &Path) -> Value {
    let rust = read(&data.join("caddy").join("proxy.conf"))
        .is_some_and(|text| text.lines().any(|line| line == "RUST_SERVER=true"));
    let standalone = std::env::var("CLOUD_RUST_STANDALONE").is_ok_and(|v| v == "true" || v == "1");
    let (state, description) = if !rust {
        ("healthy", "The Flask/Gunicorn application is responding.")
    } else if standalone {
        // Etapa 8g: fără API-ul Python, serverul Rust răspunde singur.
        ("healthy", "The Rust server responds on its own, without Python.")
    } else if agent::port_open(8080).await {
        ("healthy", "The Rust server and the Python API are responding.")
    } else {
        ("warning", "The Rust server is responding, but the Python API is not.")
    };
    let uptime = system_uptime().unwrap_or_else(|| STARTED.get().map_or(0.0, |s| s.elapsed().as_secs_f64()));
    let load = read(Path::new("/proc/loadavg"))
        .and_then(|t| t.split_whitespace().next()?.parse::<f64>().ok())
        .map_or("Unavailable".to_owned(), |l| format!("{l:.2}"));
    service(
        "web",
        "Web server",
        state,
        description,
        vec![
            metric("Worker PID", std::process::id()),
            metric("Device uptime", format_duration(uptime)),
            metric("1-minute load", load),
        ],
        "critical",
    )
}

async fn database(db: PathBuf) -> Option<Value> {
    let (latency, size) = tokio::task::spawn_blocking(move || -> Option<(f64, u64)> {
        let started = Instant::now();
        let connection = Connection::open_with_flags(&db, OpenFlags::SQLITE_OPEN_READ_WRITE).ok()?;
        connection.busy_timeout(Duration::from_secs(2)).ok()?;
        connection.query_row("SELECT 1", [], |r| r.get::<_, i64>(0)).ok()?;
        drop(connection);
        Some((started.elapsed().as_secs_f64() * 1000.0, std::fs::metadata(&db).ok()?.len()))
    })
    .await
    .ok()??;
    Some(service(
        "database",
        "Database",
        "healthy",
        "SQLite is accessible and accepts queries.",
        vec![metric("Size", format_bytes(size as f64)), metric("Check", format!("{latency:.0} ms"))],
        "critical",
    ))
}

/// `collect_system_status()` din app/system_status.py.
pub async fn system_status(data: PathBuf, db: PathBuf) -> Option<Value> {
    let config = read(&data.join("autostart.conf"));
    let config = config.as_deref();
    let (web, database, aria2, transmission, ai, adguard, monitor) = tokio::join!(
        web(&data),
        database(db.clone()),
        aria2(&data, config),
        transmission(config),
        ai(&data, config),
        adguard(&data),
        monitor(db),
    );
    // O citire care lipsește strică doar cardul ei, nu toată pagina.
    let missing = |id: &'static str, name: &'static str, state: &'static str, text: &'static str, impact: &'static str| {
        move || service(id, name, state, text, vec![], impact)
    };
    let rpc = "The port responds, but the service does not answer correctly.";
    let services = vec![
        web,
        database?,
        storage(&data).unwrap_or_else(missing("storage", "Storage", "offline", "The storage space cannot be read.", "critical")),
        memory(),
        battery().unwrap_or_else(missing(
            "battery",
            "Battery and temperature",
            "unavailable",
            "Battery data is not available.",
            "none",
        )),
        backup(&data).unwrap_or_else(missing("backup", "Backup", "warning", "The backup directory cannot be read.", "warning")),
        aria2.unwrap_or_else(missing("aria2", "aria2", "warning", rpc, "warning")),
        transmission.unwrap_or_else(missing("transmission", "Transmission", "warning", rpc, "warning")),
        ai.unwrap_or_else(missing("ai", "Local AI", "warning", "The AI status cannot be read.", "warning")),
        adguard,
        monitor.unwrap_or_else(missing("monitor", "Monitor Android", "warning", "The Monitor status cannot be read.", "warning")),
        supervisor(&data),
    ];
    let mut overall = "healthy";
    for s in &services {
        let (impact, state) = (s["impact"].as_str()?, s["state"].as_str()?);
        let failing = matches!(state, "critical" | "offline");
        if impact == "critical" && failing {
            overall = "critical";
            break;
        }
        if matches!(impact, "critical" | "warning") && (failing || state == "warning") {
            overall = "warning";
        }
    }
    let summary = match overall {
        "healthy" => "All checked services are working normally.",
        "warning" => "The server is working, but some items need checking.",
        _ => "An essential service requires action.",
    };
    Some(json!({
        "overall": overall,
        "summary": summary,
        "generated_at": Utc::now().to_rfc3339_opts(SecondsFormat::Micros, false),
        "services": services,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uptime_comes_from_the_kernel_clock() {
        let first = system_uptime().unwrap();
        assert!(first > 0.0);
        assert!(system_uptime().unwrap() >= first);
    }

    #[test]
    fn formats_match_python() {
        assert_eq!(format_bytes(0.0), "0 B");
        assert_eq!(format_bytes(1023.0), "1023 B");
        assert_eq!(format_bytes(1536.0), "1.5 KB");
        assert_eq!(format_bytes(5.0 * 1024f64.powi(5)), "5120.0 TB");
        assert_eq!(format_duration(59.9), "0m");
        assert_eq!(format_duration(3720.0), "1h 2m");
        assert_eq!(format_duration(90000.0), "1d 1h");
        assert_eq!(python_iso(1800000000.0).unwrap(), "2027-01-15T08:00:00+00:00");
        assert_eq!(python_iso(1800000000.25).unwrap(), "2027-01-15T08:00:00.250000+00:00");
    }

    #[test]
    fn android_battery_matches_termux() {
        let text = "Current Battery Service state:\n  AC powered: false\n  status: 4\n  level: 80\n  scale: 100\n  temperature: 263\n  mSavedBatteryMaxTemp: 579\n";
        let reading = crate::agent::android_battery_for_test(text).unwrap();
        assert_eq!(reading.percentage, Some(80));
        assert_eq!(reading.temperature_c, Some(26.3));
        assert_eq!(reading.status.as_deref(), Some("NOT_CHARGING"));
    }

    #[test]
    fn config_parsers_match_python() {
        assert_eq!(idle_timeout_minutes(None), 15);
        assert_eq!(idle_timeout_minutes(Some("AI_IDLE_TIMEOUT_MINUTES=0")), 0);
        assert_eq!(idle_timeout_minutes(Some("AI_IDLE_TIMEOUT_MINUTES=30\n# x\n AI_IDLE_TIMEOUT_MINUTES = 45 ")), 45);
        assert_eq!(idle_timeout_minutes(Some("AI_IDLE_TIMEOUT_MINUTES=2000")), 15);
        assert_eq!(adguard_port(Some("ADGUARD_DNS_PORT='5353'"), "ADGUARD_DNS_PORT", 1053), 5353);
        assert_eq!(adguard_port(Some("ADGUARD_DNS_PORT=0"), "ADGUARD_DNS_PORT", 1053), 1053);
        assert_eq!(adguard_port(Some(" ADGUARD_DNS_PORT=5353"), "ADGUARD_DNS_PORT", 1053), 1053);
    }
}
