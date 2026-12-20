//! Resursele și energia pentru pagina de stare (etapa 8b-2), ca app/resource_monitor.py,
//! app/device_power.py și app/background_monitor.py: aceeași comandă root, aceleași câmpuri,
//! aceleași rotunjiri.

use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::Path,
    time::{Duration, Instant},
};

const CLOCK_TICKS: f64 = 100.0;

/// `os.cpu_count()`: toate nucleele pornite, nu doar cele permise procesului (cpuset).
fn cpu_count() -> usize {
    let online = unsafe { libc::sysconf(libc::_SC_NPROCESSORS_ONLN) };
    if online > 0 { online as usize } else { 1 }
}

/// `round(x, digits)` din Python (zecimala corect rotunjită).
fn round(value: f64, digits: usize) -> f64 {
    format!("{value:.digits$}").parse().unwrap_or(value)
}

fn percent(value: f64, total: f64) -> f64 {
    if total > 0.0 { value / total * 100.0 } else { 0.0 }
}

const GPU_BODY: &str = "value=; read -r value 2>/dev/null < /sys/class/kgsl/kgsl-3d0/gpubusy; [ -n \"$value\" ] && echo \"busy=$value\"; value=; read -r value 2>/dev/null < /sys/class/kgsl/kgsl-3d0/gpuclk; [ -n \"$value\" ] && echo \"current=$value\"; value=; read -r value 2>/dev/null < /sys/class/kgsl/kgsl-3d0/devfreq/cur_freq; [ -n \"$value\" ] && echo \"current_devfreq=$value\"; value=; read -r value 2>/dev/null < /sys/class/kgsl/kgsl-3d0/max_gpuclk; [ -n \"$value\" ] && echo \"maximum=$value\"; value=; read -r value 2>/dev/null < /sys/class/kgsl/kgsl-3d0/devfreq/max_freq; [ -n \"$value\" ] && echo \"maximum_devfreq=$value\"; ";

const BATTERY_BODY: &str = include_str!("sensors_battery.sh");

const THERMAL_BODY: &str = r#"for zone in /sys/class/thermal/thermal_zone*; do
    [ -d "$zone" ] || continue
    type=; temp=
    read -r type 2>/dev/null < "$zone/type"
    read -r temp 2>/dev/null < "$zone/temp"
    [ -n "$type" ] && [ -n "$temp" ] \
        && echo "sensor|$type|$temp"
done"#;

async fn root_shell(command: &str, limit: Duration) -> Option<String> {
    let run = tokio::process::Command::new("su")
        .args(["-c", command])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .output();
    match tokio::time::timeout(limit, run).await {
        Ok(Ok(output)) if output.status.success() => Some(String::from_utf8_lossy(&output.stdout).into_owned()),
        _ => None,
    }
}

fn sections(text: &str, markers: &[(&str, &'static str)]) -> HashMap<&'static str, String> {
    let mut found: HashMap<&'static str, Vec<&str>> = markers.iter().map(|(_, name)| (*name, Vec::new())).collect();
    let mut current = None;
    for line in text.lines() {
        if let Some((_, name)) = markers.iter().find(|(marker, _)| *marker == line.trim()) {
            current = Some(*name);
        } else if let Some(name) = current {
            found.get_mut(name).map(|lines| lines.push(line));
        }
    }
    found.into_iter().map(|(name, lines)| (name, lines.join("\n"))).collect()
}

fn key_values(text: &str) -> HashMap<String, String> {
    text.lines()
        .filter_map(|line| line.split_once('='))
        .map(|(name, value)| (name.trim().to_owned(), value.trim().to_owned()))
        .collect()
}

fn number(values: &HashMap<String, String>, name: &str) -> Option<f64> {
    values.get(name)?.trim().parse::<f64>().ok()
}

fn normalize_temperature(value: Option<f64>) -> Option<f64> {
    let mut value = value?;
    if value.abs() > 1000.0 {
        value /= 1000.0;
    } else if value.abs() > 100.0 {
        value /= 10.0;
    }
    Some(round(value, 1))
}

fn normalize_micro(value: Option<f64>) -> Option<f64> {
    let value = value?;
    Some(round(if value.abs() > 10_000.0 { value / 1_000_000.0 } else { value }, 3))
}

fn normalize_termux_voltage(value: Option<f64>) -> Option<f64> {
    let value = value?;
    Some(round(if value.abs() > 100.0 { value / 1000.0 } else { value }, 3))
}

async fn termux_battery() -> Map<String, Value> {
    let run = tokio::process::Command::new("termux-battery-status")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .output();
    match tokio::time::timeout(Duration::from_secs(4), run).await {
        Ok(Ok(output)) if output.status.success() => match serde_json::from_slice(&output.stdout) {
            Ok(Value::Object(map)) => map,
            _ => Map::new(),
        },
        _ => Map::new(),
    }
}

fn json_number(map: &Map<String, Value>, name: &str) -> Option<f64> {
    map.get(name)?.as_f64()
}

/// `collect_battery_health`.
async fn battery(text: &str, root_available: bool) -> Value {
    let values = key_values(text);
    let core_missing = ["capacity", "temp", "voltage_now", "plugged"].iter().any(|n| !values.contains_key(*n))
        || !(values.contains_key("current_now") || values.contains_key("current_avg"));
    let termux = if core_missing { termux_battery().await } else { Map::new() };
    let mut percentage = number(&values, "capacity").map(Value::from);
    let mut temperature = normalize_temperature(number(&values, "temp"));
    let mut voltage = normalize_micro(number(&values, "voltage_now"));
    let current_raw = number(&values, "current_now").filter(|v| *v != 0.0).or_else(|| number(&values, "current_avg"));
    let mut current = normalize_micro(current_raw);
    let raw_full = number(&values, "charge_full");
    let raw_design = number(&values, "charge_full_design");
    let raw_full_energy = number(&values, "energy_full");
    let raw_design_energy = number(&values, "energy_full_design");
    if percentage.is_none() {
        percentage = termux.get("percentage").or_else(|| termux.get("level")).cloned().filter(|v| !v.is_null());
    }
    if temperature.is_none() {
        temperature = normalize_temperature(json_number(&termux, "temperature"));
    }
    if voltage.is_none() {
        voltage = normalize_termux_voltage(json_number(&termux, "voltage"));
    }
    if current.is_none() {
        current = normalize_micro(json_number(&termux, "current").or_else(|| json_number(&termux, "current_average")));
    }
    let text_value = |name: &str| -> Value {
        match values.get(name).filter(|v| !v.is_empty()) {
            Some(value) => json!(value),
            None => termux.get(name).cloned().unwrap_or(Value::Null),
        }
    };
    let status = text_value("status");
    let mut plugged = text_value("plugged");
    let status_text = match &status {
        Value::String(s) => s.trim().to_lowercase(),
        other => other.to_string().to_lowercase(),
    };
    if plugged == json!("UNPLUGGED") && matches!(status_text.as_str(), "charging" | "full") {
        plugged = json!("PLUGGED");
    }
    let (health_percent, health_source) = match (raw_full, raw_design, raw_full_energy, raw_design_energy) {
        (Some(full), Some(design), _, _) if design > 0.0 => (json!(round((full / design * 100.0).min(150.0), 1)), json!("charge_full")),
        (_, _, Some(full), Some(design)) if design > 0.0 => (json!(round((full / design * 100.0).min(150.0), 1)), json!("energy_full")),
        _ => (Value::Null, Value::Null),
    };
    let power = match (voltage, current) {
        (Some(v), Some(c)) => json!(round(v * c, 2)),
        _ => Value::Null,
    };
    let allowed = json!([80, 85, 100]);
    let mut charge_control = json!({"supported": false, "driver": null, "current_limit_percent": null,
        "allowed_limits": allowed, "note": "Kernelul nu expune o limită de încărcare compatibilă."});
    for driver in ["standard", "samsung"] {
        let Some(limit) = number(&values, &format!("limit_{driver}")).filter(|v| (50.0..=100.0).contains(v)) else {
            continue;
        };
        charge_control = json!({"supported": true, "driver": driver, "current_limit_percent": limit as i64,
            "allowed_limits": allowed,
            "note": if driver == "standard" { "Limită standard raportată de kernel." } else { "Limită raportată de driverul Samsung." }});
        break;
    }
    let acc: Vec<&str> = values.get("acc_capacity").map_or(Vec::new(), |v| v.split_whitespace().collect());
    let acc_capacity = match (acc.get(2).and_then(|v| v.parse::<i64>().ok()), acc.get(3).and_then(|v| v.parse::<i64>().ok())) {
        (Some(resume), Some(pause)) if acc.len() >= 4 => json!({"resume_percent": resume, "pause_percent": pause}),
        _ => Value::Null,
    };
    let percentage = match percentage {
        Some(Value::Number(n)) => n.as_f64().map_or(Value::Null, |v| json!(v.trunc() as i64)),
        _ => Value::Null,
    };
    json!({
        "available": !values.is_empty() || !termux.is_empty(),
        "charger_present": values.get("charger_present").map(String::as_str) == Some("1"),
        "acc_capacity": acc_capacity,
        "root_available": root_available,
        "percentage": percentage,
        "temperature_c": temperature,
        "status": status,
        "plugged": plugged,
        "health": text_value("health"),
        "technology": text_value("technology"),
        "voltage_v": voltage,
        "current_a": current,
        "power_w": power,
        "charge_counter_ah": normalize_micro(number(&values, "charge_counter")),
        "full_capacity_ah": normalize_micro(raw_full),
        "design_capacity_ah": normalize_micro(raw_design),
        "health_percent": health_percent,
        "health_estimate_source": health_source,
        "cycle_count": number(&values, "cycle_count").map(|v| v.trunc() as i64),
        "charge_control": charge_control,
    })
}

const STATUS_LABELS: [&str; 7] = [
    "Fără limitare",
    "Limitare ușoară",
    "Limitare moderată",
    "Limitare severă",
    "Limitare critică",
    "Urgență termică",
    "Oprire termică",
];

/// `collect_thermal_status`.
fn thermal(battery_temperature: &Value, sensors_text: &str, service: &str, root_available: bool) -> Value {
    let mut sensors: Vec<(String, f64)> = Vec::new();
    for line in sensors_text.lines() {
        let fields: Vec<&str> = line.splitn(3, '|').collect();
        if fields.len() != 3 || fields[0] != "sensor" {
            continue;
        }
        let Some(temperature) = normalize_temperature(fields[2].trim().parse().ok()) else {
            continue;
        };
        if (-40.0..=150.0).contains(&temperature) {
            sensors.push((fields[1].trim().to_owned(), temperature));
        }
    }
    let lower = service.to_lowercase();
    let severity = lower.find("thermal").and_then(|_| {
        let mut rest = lower.as_str();
        while let Some(index) = rest.find("thermal") {
            let after = rest[index + 7..].trim_start();
            if let Some(after) = after.strip_prefix("status") {
                let after = after.trim_start();
                if let Some(after) = after.strip_prefix(':') {
                    let digits: String = after.trim_start().chars().take_while(char::is_ascii_digit).collect();
                    if !digits.is_empty() {
                        return digits.parse::<i64>().ok();
                    }
                }
            }
            rest = &rest[index + 7..];
        }
        None
    });
    let select = |keywords: &[&str]| {
        sensors
            .iter()
            .filter(|(name, _)| keywords.iter().any(|k| name.to_lowercase().contains(k)))
            .map(|(_, t)| *t)
            .fold(None, |best: Option<f64>, t| Some(best.map_or(t, |b| b.max(t))))
    };
    let label = match severity {
        Some(level) if (0..7).contains(&level) => STATUS_LABELS[level as usize],
        Some(_) => "Necunoscut",
        None => "Indisponibil",
    };
    let mut sorted = sensors.clone();
    // `sorted(..., reverse=True)` stabil: la egalitate rămâne ordinea citirii.
    sorted.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    json!({
        "available": !sensors.is_empty() || severity.is_some(),
        "root_available": root_available,
        "severity": severity,
        "severity_label": label,
        "battery_temperature_c": battery_temperature,
        "cpu_temperature_c": select(&["cpu", "soc", "tsens"]),
        "gpu_temperature_c": select(&["gpu", "kgsl"]),
        "skin_temperature_c": select(&["skin", "quiet"]),
        "sensors": sorted.iter().take(20).map(|(name, t)| json!({"name": name, "temperature_c": t})).collect::<Vec<_>>(),
    })
}

async fn power_from(text: &str, root_available: bool) -> Value {
    let parts = sections(
        text,
        &[("__CLOUD_BATTERY__", "battery"), ("__CLOUD_THERMAL__", "thermal"), ("__CLOUD_THERMAL_SERVICE__", "service")],
    );
    let battery = battery(&parts["battery"], root_available).await;
    let thermal = thermal(&battery["temperature_c"], &parts["thermal"], &parts["service"], root_available);
    json!({"battery": battery, "thermal": thermal})
}

/// `collect_power_snapshot()`.
pub async fn power() -> Value {
    let command = format!(
        "echo '__CLOUD_BATTERY__'\n{BATTERY_BODY}\necho '__CLOUD_THERMAL__'\n{THERMAL_BODY}\necho '__CLOUD_THERMAL_SERVICE__'\ndumpsys thermalservice 2>/dev/null || true\nexit 0"
    );
    let output = root_shell(&command, Duration::from_secs(12)).await;
    power_from(output.as_deref().unwrap_or(""), output.is_some()).await
}

// ------------------------------------------------------------- resurse

struct Process {
    name: String,
    service: &'static str,
    rss: u64,
    cpu_ticks: u64,
    start_ticks: u64,
}

fn identify(name: &str, command: &str) -> (String, &'static str) {
    let normalized = command.to_lowercase();
    let n = name.to_lowercase();
    let pick = |label: &str, id: &'static str| (label.to_owned(), id);
    if normalized.contains("llama-server") || n == "llama-server" {
        pick("AI local", "ai")
    } else if normalized.contains("transmission-daemon") || n == "transmission-daemon" {
        pick("Transmission", "transmission")
    } else if normalized.contains("aria2c") || n == "aria2c" {
        pick("aria2", "aria2")
    } else if n == "cloud-server" || normalized.ends_with("/cloud-server") {
        pick("Server web (Rust)", "web")
    } else if normalized.contains("gunicorn") && normalized.contains("app.main:app") {
        pick("Server web (Gunicorn)", "web")
    } else if normalized.contains("cloud-services.sh") && normalized.contains("watchdog") {
        pick("Watchdog CloudInBuzunar", "watchdog")
    } else if n == "sshd" || normalized.contains("/sshd") {
        pick("Acces SSH", "ssh")
    } else if normalized.contains("ffmpeg") || n == "ffmpeg" {
        pick("Analiză audio/video (FFmpeg)", "ffmpeg")
    } else if n.starts_with("python") {
        pick("Proces Python", "python")
    } else {
        (name.to_owned(), "other")
    }
}

fn read_process(pid: u32, uid: u32) -> Option<Process> {
    let root = format!("/proc/{pid}");
    let status = String::from_utf8_lossy(&std::fs::read(format!("{root}/status")).ok()?).into_owned();
    let fields: HashMap<&str, &str> = status.lines().filter_map(|l| l.split_once(':')).map(|(k, v)| (k, v.trim())).collect();
    let process_uid: u32 = fields.get("Uid")?.split_whitespace().next()?.parse().ok()?;
    if process_uid != uid {
        return None;
    }
    let rss = fields.get("VmRSS").copied().unwrap_or("0 kB").split_whitespace().next()?.parse::<u64>().ok()? * 1024;
    let name = fields.get("Name").copied().unwrap_or("necunoscut").to_owned();
    let stat = String::from_utf8_lossy(&std::fs::read(format!("{root}/stat")).ok()?).into_owned();
    let close = stat.rfind(')')?;
    let parts: Vec<&str> = stat.get(close + 2..)?.split_whitespace().collect();
    if parts.len() < 20 {
        return None;
    }
    let cpu_ticks = parts[11].parse::<u64>().ok()? + parts[12].parse::<u64>().ok()?;
    let start_ticks = parts[19].parse().ok()?;
    let command = String::from_utf8_lossy(&std::fs::read(format!("{root}/cmdline")).ok()?).replace('\0', " ");
    let (name, service) = identify(&name, &command);
    Some(Process { name, service, rss, cpu_ticks, start_ticks })
}

fn processes() -> BTreeMap<u32, Process> {
    let uid = unsafe { libc::getuid() };
    let mut found = BTreeMap::new();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return found;
    };
    for entry in entries.flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else {
            continue;
        };
        if let Some(process) = read_process(pid, uid) {
            found.insert(pid, process);
        }
    }
    found
}

fn meminfo() -> HashMap<String, u64> {
    std::fs::read_to_string("/proc/meminfo")
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            let (name, rest) = line.split_once(':')?;
            Some((name.to_owned(), rest.split_whitespace().next()?.parse::<u64>().ok()? * 1024))
        })
        .collect()
}

fn network_totals() -> BTreeMap<String, (u64, u64)> {
    let mut found = BTreeMap::new();
    for line in std::fs::read_to_string("/proc/net/dev").unwrap_or_default().lines().skip(2) {
        let Some((name, rest)) = line.split_once(':') else {
            continue;
        };
        let values: Vec<&str> = rest.split_whitespace().collect();
        if name.trim() == "lo" || values.len() < 16 {
            continue;
        }
        if let (Ok(received), Ok(sent)) = (values[0].parse(), values[8].parse()) {
            found.insert(name.trim().to_owned(), (received, sent));
        }
    }
    found
}

fn cpu_totals(text: &str) -> Option<(u64, u64)> {
    let fields: Vec<&str> = text.lines().next()?.split_whitespace().collect();
    if fields.first() != Some(&"cpu") {
        return None;
    }
    let mut values: Vec<u64> = fields[1..].iter().take(8).map(|v| v.parse().ok()).collect::<Option<_>>()?;
    values.resize(8, 0);
    Some((values.iter().sum(), values[3] + values[4]))
}

fn gpu(root: &HashMap<String, String>) -> Value {
    let mut usage: Option<f64> = None;
    let mut current: Option<i64> = None;
    let mut maximum: Option<i64> = None;
    let mut source = Value::Null;
    let mut note = "Android nu expune statisticile GPU acestui proces Termux.";
    let mut available = false;
    if let Ok(text) = std::fs::read_to_string("/sys/class/kgsl/kgsl-3d0/gpubusy") {
        let v: Vec<f64> = text.split_whitespace().take(2).filter_map(|x| x.parse().ok()).collect();
        if v.len() == 2 {
            usage = Some(percent(v[0], v[1]).clamp(0.0, 100.0));
            available = true;
            source = json!("android");
            note = "Utilizare GPU raportată de driverul Android.";
        }
    }
    for path in ["/sys/class/kgsl/kgsl-3d0/gpuclk", "/sys/class/kgsl/kgsl-3d0/devfreq/cur_freq"] {
        if let Some(v) = std::fs::read_to_string(path).ok().and_then(|t| t.trim().parse().ok()) {
            current = Some(v);
            available = true;
            source = json!("android");
            break;
        }
    }
    for path in ["/sys/class/kgsl/kgsl-3d0/max_gpuclk", "/sys/class/kgsl/kgsl-3d0/devfreq/max_freq"] {
        if let Some(v) = std::fs::read_to_string(path).ok().and_then(|t| t.trim().parse().ok()) {
            maximum = Some(v);
            available = true;
            source = json!("android");
            break;
        }
    }
    if usage.is_none() || current.is_none() || maximum.is_none() {
        let mut used = false;
        if usage.is_none() {
            if let Some(busy) = root.get("busy") {
                let v: Vec<f64> = busy.split_whitespace().take(2).filter_map(|x| x.parse().ok()).collect();
                if v.len() == 2 {
                    usage = Some(percent(v[0], v[1]).clamp(0.0, 100.0));
                    used = true;
                }
            }
        }
        if current.is_none() {
            if let Some(v) = ["current", "current_devfreq"].iter().find_map(|k| root.get(*k)?.parse().ok()) {
                current = Some(v);
                used = true;
            }
        }
        if maximum.is_none() {
            if let Some(v) = ["maximum", "maximum_devfreq"].iter().find_map(|k| root.get(*k)?.parse().ok()) {
                maximum = Some(v);
                used = true;
            }
        }
        if used {
            available = true;
            source = json!("root");
            note = "Utilizare și frecvență GPU citite din driverul Adreno cu permisiune root.";
        }
    }
    json!({"available": available, "usage_percent": usage, "current_frequency_hz": current,
           "maximum_frequency_hz": maximum, "source": source, "note": note})
}

fn android_cpu(text: &str, requested: bool) -> Value {
    if !requested {
        return json!({"available": false, "processes": [],
            "note": "Lista completă Android este colectată numai la actualizarea manuală a panoului."});
    }
    // `^\s*([0-9]+(?:\.[0-9]+)?)%\s+(\d+)/(.+?):\s+[0-9]+(?:\.[0-9]+)?%\s+(?:user|usr)\b`
    let mut found: Vec<(f64, i64, String)> = Vec::new();
    for line in text.lines() {
        let line_trim = line.trim_start();
        let Some((value, rest)) = line_trim.split_once('%') else {
            continue;
        };
        if value.is_empty() || !value.chars().all(|c| c.is_ascii_digit() || c == '.') || value.starts_with('.')
            || value.ends_with('.') || value.matches('.').count() > 1
        {
            continue;
        }
        let rest = rest.trim_start();
        if rest.len() == line_trim.len() - value.len() - 1 {
            continue;
        }
        let Some((pid, rest)) = rest.split_once('/') else {
            continue;
        };
        if pid.is_empty() || !pid.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let mut chosen = None;
        let mut search = 0;
        while let Some(offset) = rest[search..].find(':') {
            let index = search + offset;
            let after = &rest[index + 1..];
            let trimmed = after.trim_start();
            if !after.is_empty() && trimmed.len() < after.len() {
                if let Some((number, tail)) = trimmed.split_once('%') {
                    let good = !number.is_empty() && number.chars().all(|c| c.is_ascii_digit() || c == '.');
                    let tail_trim = tail.trim_start();
                    let word = tail_trim.starts_with("user") || tail_trim.starts_with("usr");
                    let boundary = |w: &str| tail_trim[w.len()..].chars().next().is_none_or(|c| !c.is_alphanumeric() && c != '_');
                    if good && tail_trim.len() < tail.len()
                        && word
                        && (tail_trim.starts_with("user") && boundary("user") || tail_trim.starts_with("usr") && boundary("usr"))
                        && index > 0
                    {
                        chosen = Some(index);
                        break;
                    }
                }
            }
            search = index + 1;
        }
        let Some(index) = chosen else {
            continue;
        };
        if let (Ok(cpu), Ok(pid)) = (value.parse::<f64>(), pid.parse::<i64>()) {
            found.push((cpu, pid, rest[..index].trim().to_owned()));
        }
    }
    found.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    let processes: Vec<Value> =
        found.iter().take(50).map(|(cpu, pid, name)| json!({"pid": pid, "name": name, "cpu_percent": cpu})).collect();
    let available = !processes.is_empty();
    json!({"available": available, "processes": processes,
        "note": if available { "Raport Android obținut în aceeași sesiune root cu CPU și GPU." }
                else { "Android nu a raportat momentan procese cu activitate CPU." }})
}

fn storage(data: &Path) -> Value {
    use std::os::unix::ffi::OsStrExt;
    let Ok(path) = std::ffi::CString::new(data.as_os_str().as_bytes()) else {
        return json!({"available": false});
    };
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(path.as_ptr(), &mut stat) } != 0 {
        return json!({"available": false});
    }
    let total = stat.f_blocks as u64 * stat.f_frsize as u64;
    let free = stat.f_bavail as u64 * stat.f_frsize as u64;
    let used = total - free;
    json!({"available": true, "total_bytes": total, "used_bytes": used, "free_bytes": free,
           "used_percent": round(percent(used as f64, total as f64), 1)})
}

/// `collect_background_snapshot(sample, include_android_processes)`: (resurse, energie).
pub async fn background(data: &Path, sample: f64, android: bool) -> (Value, Value) {
    let sample = sample.clamp(0.05, 1.0);
    let command = format!(
        "echo '__CLOUD_CPU_FIRST__'\nhead -n 1 /proc/stat 2>/dev/null || true\nsleep {sample:.3}\necho '__CLOUD_CPU_SECOND__'\nhead -n 1 /proc/stat 2>/dev/null || true\necho '__CLOUD_GPU__'\n{GPU_BODY}\necho '__CLOUD_ANDROID_CPU__'\n{}\necho '__CLOUD_BATTERY__'\n{BATTERY_BODY}\necho '__CLOUD_THERMAL__'\n{THERMAL_BODY}\necho '__CLOUD_THERMAL_SERVICE__'\ndumpsys thermalservice 2>/dev/null || true\nexit 0",
        if android { "dumpsys cpuinfo 2>/dev/null || true" } else { ":" }
    );
    let output = root_shell(&command, Duration::from_secs(15)).await;
    let root_available = output.is_some();
    let text = output.unwrap_or_default();
    let parts = sections(
        &text,
        &[
            ("__CLOUD_CPU_FIRST__", "cpu_first"),
            ("__CLOUD_CPU_SECOND__", "cpu_second"),
            ("__CLOUD_GPU__", "gpu"),
            ("__CLOUD_ANDROID_CPU__", "android_cpu"),
            ("__CLOUD_BATTERY__", "battery"),
            ("__CLOUD_THERMAL__", "thermal"),
            ("__CLOUD_THERMAL_SERVICE__", "service"),
        ],
    );
    let (first_cpu, second_cpu) = (cpu_totals(&parts["cpu_first"]), cpu_totals(&parts["cpu_second"]));
    let memory = meminfo();
    let first_network = network_totals();
    let first = tokio::task::spawn_blocking(processes).await.unwrap_or_default();
    let started = Instant::now();
    tokio::time::sleep(Duration::from_secs_f64(sample)).await;
    let elapsed = started.elapsed().as_secs_f64().max(0.001);
    let second = tokio::task::spawn_blocking(processes).await.unwrap_or_default();
    let second_network = network_totals();
    let total_memory = *memory.get("MemTotal").unwrap_or(&0);
    let available_memory = *memory.get("MemAvailable").unwrap_or(&0);
    let used_memory = total_memory.saturating_sub(available_memory);
    let uptime: f64 = std::fs::read_to_string("/proc/uptime")
        .ok()
        .and_then(|t| t.split_whitespace().next()?.parse().ok())
        .unwrap_or(0.0);
    let cores = cpu_count() as f64;
    let mut list: Vec<(f64, u64, Value)> = Vec::new();
    for (pid, process) in &second {
        let delta = first.get(pid).map_or(0, |p| process.cpu_ticks.saturating_sub(p.cpu_ticks));
        let cpu = delta as f64 / CLOCK_TICKS / elapsed * 100.0;
        let rounded = round(cpu, 1);
        list.push((
            rounded,
            process.rss,
            json!({"pid": pid, "name": process.name, "service_id": process.service, "cpu_percent": rounded,
                   "device_cpu_percent": round(cpu / cores, 1),
                   "ram_percent": round(percent(process.rss as f64, total_memory as f64), 2),
                   "rss_bytes": process.rss,
                   "uptime_seconds": (uptime - process.start_ticks as f64 / CLOCK_TICKS).max(0.0).round_ties_even() as i64}),
        ));
    }
    list.sort_by(|a, b| (b.0, b.1).partial_cmp(&(a.0, a.1)).unwrap_or(std::cmp::Ordering::Equal));
    let running: BTreeSet<&str> = second.values().map(|p| p.service).collect();
    let visible = (list.iter().map(|(c, ..)| c).sum::<f64>() / cores).min(100.0);
    let (mut cpu, mut source) = (None, Value::Null);
    if let (Some(a), Some(b)) = (first_cpu, second_cpu) {
        let total = b.0.saturating_sub(a.0) as f64;
        let idle = b.1.saturating_sub(a.1) as f64;
        cpu = Some(percent(total - idle, total));
        source = json!("root");
    }
    if cpu.is_none() && !list.is_empty() {
        cpu = Some(visible);
        source = json!("termux_estimate");
    }
    let note = match source.as_str() {
        Some("android") => "Utilizare totală raportată direct de Android.",
        Some("root") => "Utilizare totală citită cu permisiune root.",
        Some("termux_estimate") => {
            "Estimare din procesele vizibile în Termux; procesele Android din alte aplicații nu sunt incluse."
        }
        _ => "Utilizarea CPU nu poate fi citită.",
    };
    let names: BTreeSet<&String> = first_network.keys().chain(second_network.keys()).collect();
    let mut interfaces = Vec::new();
    let (mut rx_rate, mut tx_rate, mut rx_total, mut tx_total) = (0.0, 0.0, 0u64, 0u64);
    for name in names {
        let after = second_network.get(name).copied().unwrap_or((0, 0));
        let before = first_network.get(name).copied().unwrap_or(after);
        let (rx, tx) = (after.0.saturating_sub(before.0) as f64 / elapsed, after.1.saturating_sub(before.1) as f64 / elapsed);
        rx_rate += rx;
        tx_rate += tx;
        rx_total += after.0;
        tx_total += after.1;
        interfaces.push(json!({"name": name, "received_bytes_per_second": rx, "sent_bytes_per_second": tx,
                               "received_bytes": after.0, "sent_bytes": after.1}));
    }
    let config = std::fs::read_to_string(data.join("autostart.conf")).ok();
    let flag = |name, default| crate::agent::autostart_flag(config.as_deref(), name, default);
    let managed = json!([
        {"id": "ai", "name": "AI local", "enabled": flag("START_AI", false), "running": running.contains("ai"),
         "impact": "Oprirea eliberează cel mai mult RAM și CPU."},
        {"id": "transmission", "name": "Transmission", "enabled": flag("START_TRANSMISSION", true),
         "running": running.contains("transmission"), "impact": "Oprirea întrerupe descărcarea și seeding-ul."},
        {"id": "aria2", "name": "aria2", "enabled": flag("START_ARIA2", true), "running": running.contains("aria2"),
         "impact": "Oprirea întrerupe descărcările aria2 active."},
    ]);
    let root_gpu = key_values(&parts["gpu"]);
    let resources = json!({
        "generated_at": crate::files::isoformat(chrono::Utc::now()),
        "sample_milliseconds": (elapsed * 1000.0).round_ties_even() as i64,
        "cpu": {"available": cpu.is_some(), "usage_percent": cpu.map(|c| round(c, 1)), "logical_cores": cores as i64,
                "source": source, "visible_process_usage_percent": round(visible, 1), "note": note},
        "memory": {"available": total_memory > 0, "total_bytes": total_memory, "used_bytes": used_memory,
                   "available_bytes": available_memory,
                   "used_percent": round(percent(used_memory as f64, total_memory as f64), 1),
                   "swap_used_bytes": memory.get("SwapTotal").unwrap_or(&0).saturating_sub(*memory.get("SwapFree").unwrap_or(&0))},
        "storage": storage(data),
        "network": {"received_bytes_per_second": rx_rate, "sent_bytes_per_second": tx_rate, "received_bytes": rx_total,
                    "sent_bytes": tx_total, "interfaces": interfaces,
                    "note": "Include traficul LAN și internet; loopback-ul este exclus."},
        "gpu": gpu(&root_gpu),
        "android_cpu": android_cpu(&parts["android_cpu"], android),
        "processes": list.iter().take(50).map(|(.., v)| v.clone()).collect::<Vec<_>>(),
        "managed_services": managed,
        "process_note": "Sunt afișate procesele vizibile utilizatorului Termux. CPU proces folosește convenția top: un nucleu ocupat = 100%.",
    });
    let power = power_from(
        &format!(
            "__CLOUD_BATTERY__\n{}\n__CLOUD_THERMAL__\n{}\n__CLOUD_THERMAL_SERVICE__\n{}",
            parts["battery"], parts["thermal"], parts["service"]
        ),
        root_available,
    )
    .await;
    (resources, power)
}

/// `apply_charge_limit(driver, limit)`; `Err(mesaj)` ca DevicePowerError.
pub async fn apply_charge_limit(driver: &str, limit: i64) -> Result<i64, String> {
    if ![80, 85, 100].contains(&limit) {
        return Err("Sunt permise numai limitele 80, 85 și 100%.".into());
    }
    let path = match driver {
        "standard" => "/sys/class/power_supply/battery/charge_control_end_threshold",
        "samsung" => "/sys/class/power_supply/battery/batt_full_capacity",
        _ => return Err("Driverul limitei de încărcare nu este acceptat.".into()),
    };
    let output = root_shell(&format!("test -e {path} && printf '%s\\n' {limit} > {path} && cat {path}"), Duration::from_secs(6))
        .await
        .ok_or("Accesul root a fost refuzat sau a eșuat.")?;
    let applied: i64 = output
        .trim()
        .lines()
        .last()
        .and_then(|l| l.trim().parse().ok())
        .ok_or("Kernelul nu a confirmat noua limită de încărcare.")?;
    if applied != limit {
        return Err(format!("Kernelul a raportat limita {applied}%, nu {limit}%."));
    }
    Ok(applied)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parsers_match_python() {
        let cpuinfo = "Load: 1 / 2 / 3\n  12.5% 1234/com.example.app: 10% user + 2.5% kernel\n 3% 99/system_server: 1% usr + 2% kernel\nnoise";
        let parsed = android_cpu(cpuinfo, true);
        assert_eq!(parsed["processes"][0]["name"], "com.example.app");
        assert_eq!(parsed["processes"][1]["pid"], 99);
        assert_eq!(cpu_totals("cpu 10 0 10 70 10 0 0 0\n"), Some((100, 80)));
        let t = thermal(&json!(30.0), "sensor|cpu-0|45000\nsensor|skin|300\nbad", "Thermal Status: 2\n", true);
        assert_eq!(t["severity"], 2);
        assert_eq!(t["cpu_temperature_c"], 45.0);
        assert_eq!(t["skin_temperature_c"], 30.0);
        assert_eq!(normalize_micro(Some(4_200_000.0)), Some(4.2));
        assert_eq!(identify("python3", "python3 -m app.x").1, "python");
    }
}
