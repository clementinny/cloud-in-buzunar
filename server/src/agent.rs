//! Agentul periodic al serverului (etapa 1 din docs/rust-migration.md).
//!
//! Înlocuiește `python -m app.thermal_guardian check`, pe care watchdog-ul îl
//! pornea la fiecare minut. Senzorii se citesc printr-un singur shell root
//! persistent, nu printr-un `su` nou la fiecare citire. Agentul salvează
//! istoricul, aplică politica termică, evaluează alertele (inclusiv DNS-ul IPv6
//! anunțat de router) și scrie `runtime/rust-agent.heartbeat`. Cât timp acest
//! fișier e proaspăt, watchdog-ul nu mai pornește verificarea Python.

use chrono::{DateTime, Duration as Span, SecondsFormat, Utc};
use rusqlite::{Connection, OpenFlags, TransactionBehavior, params};
use serde_json::{Value, json};
use crate::{recording_guard, room};
use std::{
    collections::{HashMap, HashSet},
    io::Write,
    net::Ipv6Addr,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpStream,
    process::{Child, ChildStdin, ChildStdout, Command},
    time::{MissedTickBehavior, interval, sleep, timeout},
};

const INTERVAL: Duration = Duration::from_secs(60);
const ROOT_TIMEOUT: Duration = Duration::from_secs(20);
/// `dumpsys connectivity` e mare; prefixul IPv6 se schimbă rar.
const CONNECTIVITY_EVERY: u64 = 5;
/// Watchdog-ul repornit apare scurt ca oprit; alerta cere două cicluri.
const WATCHDOG_MISSES: u32 = 2;
const SERVICE_COMMANDS: [(&str, &str, &str); 3] = [
    ("ai", "ai-stop", "ai-start"),
    ("transmission", "transmission-stop", "transmission-start"),
    ("aria2", "aria2-stop", "aria2-start"),
];
const WATCHDOG_COMMAND: &[u8] = b"cloud-services.sh\0watchdog";

// Aceleași citiri ca în app/device_power.py și app/resource_monitor.py.
const GPU_SCRIPT: &str = concat!(
    "value=; read -r value 2>/dev/null < /sys/class/kgsl/kgsl-3d0/gpubusy; ",
    "[ -n \"$value\" ] && echo \"busy=$value\"; ",
    "value=; read -r value 2>/dev/null < /sys/class/kgsl/kgsl-3d0/gpuclk; ",
    "[ -n \"$value\" ] && echo \"current=$value\"; ",
    "value=; read -r value 2>/dev/null < /sys/class/kgsl/kgsl-3d0/max_gpuclk; ",
    "[ -n \"$value\" ] && echo \"maximum=$value\"; ",
);
const BATTERY_SCRIPT: &str = r#"base=/sys/class/power_supply/battery
for name in capacity temp status health voltage_now current_now current_avg \
charge_counter charge_full charge_full_design energy_full \
energy_full_design cycle_count technology; do
    path="$base/$name"
    if [ -r "$path" ]; then
        value=; read -r value 2>/dev/null < "$path"
        [ -n "$value" ] && echo "$name=$value"
    fi
done
for item in \
    "standard:$base/charge_control_end_threshold" \
    "samsung:$base/batt_full_capacity"; do
    driver=${item%%:*}
    path=${item#*:}
    if [ -r "$path" ]; then
        value=; read -r value 2>/dev/null < "$path"
        [ -n "$value" ] && echo "limit_$driver=$value"
    fi
done
power_source_seen=false
power_source_online=false
for item in \
    "PLUGGED_USB:/sys/class/power_supply/usb/online" \
    "PLUGGED_AC:/sys/class/power_supply/ac/online" \
    "PLUGGED_WIRELESS:/sys/class/power_supply/wireless/online"; do
    source_name=${item%%:*}
    path=${item#*:}
    if [ -r "$path" ]; then
        power_source_seen=true
        value=; read -r value 2>/dev/null < "$path"
        if [ "$value" = 1 ]; then
            echo "plugged=$source_name"
            power_source_online=true
            break
        fi
    fi
done
if [ "$power_source_seen" = true ] && [ "$power_source_online" = false ]; then
    echo 'plugged=UNPLUGGED'
fi
for item in usb ac wireless; do
    if [ "$(cat /sys/class/power_supply/$item/present 2>/dev/null)" = 1 ]; then
        echo 'charger_present=1'
        break
    fi
done
acc_config=/data/adb/vr25/acc-data/config.txt
if [ -r "$acc_config" ] && pgrep -f '[a]ccd' >/dev/null 2>&1; then
    while read -r line; do
        case "$line" in
            'capacity=('*)
                line=${line#"capacity=("}
                echo "acc_capacity=${line%%")"*}"
                break
                ;;
        esac
    done < "$acc_config"
fi"#;
const THERMAL_SCRIPT: &str = r#"for zone in /sys/class/thermal/thermal_zone*; do
    [ -d "$zone" ] || continue
    type=; temp=
    read -r type 2>/dev/null < "$zone/type"
    read -r temp 2>/dev/null < "$zone/temp"
    [ -n "$type" ] && [ -n "$temp" ] \
        && echo "sensor|$type|$temp"
done"#;
const MARKERS: [&str; 9] = [
    "__CLOUD_CPU_FIRST__",
    "__CLOUD_CPU_SECOND__",
    "__CLOUD_GPU__",
    "__CLOUD_BATTERY__",
    "__CLOUD_THERMAL__",
    "__CLOUD_THERMAL_SERVICE__",
    "__CLOUD_IPV6__",
    "__CLOUD_CONNECTIVITY__",
    "__CLOUD_BATTERY_SERVICE__",
];
const FAILED: &str = "__CLOUD_FAILED__";

fn iso(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::Micros, false)
}

fn round(value: f64, digits: i32) -> f64 {
    let factor = 10f64.powi(digits);
    (value * factor).round() / factor
}

fn log(message: &str) {
    eprintln!("{} agent: {message}", Utc::now());
}

// ---------------------------------------------------------------- root shell

pub(crate) struct RootShell {
    _child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    counter: u64,
}

impl RootShell {
    pub(crate) fn spawn() -> std::io::Result<Self> {
        let mut child = Command::new("su")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let input = child.stdin.take().ok_or_else(|| std::io::Error::other("stdin"))?;
        let output = child.stdout.take().ok_or_else(|| std::io::Error::other("stdout"))?;
        Ok(Self {
            _child: child,
            input,
            output: BufReader::new(output),
            counter: 0,
        })
    }

    /// Rulează un script fix (scris în acest fișier) și întoarce ieșirea lui.
    pub(crate) async fn run(&mut self, script: &str, limit: Duration) -> std::io::Result<String> {
        self.counter += 1;
        let marker = format!("__CLOUD_DONE_{}_{}__", std::process::id(), self.counter);
        // stdin din /dev/null: nicio comandă nu poate consuma scripturile următoare.
        let payload = format!("{{\n{script}\n}} </dev/null 2>/dev/null\necho '{marker}'\n");
        self.input.write_all(payload.as_bytes()).await?;
        self.input.flush().await?;
        let read = async {
            let mut text = String::new();
            let mut line = Vec::new();
            loop {
                line.clear();
                if self.output.read_until(b'\n', &mut line).await? == 0 {
                    return Err(std::io::Error::other("the root shell closed"));
                }
                let decoded = String::from_utf8_lossy(&line);
                let trimmed = decoded.trim_end_matches(['\n', '\r']);
                if trimmed == marker {
                    return Ok(text);
                }
                text.push_str(trimmed);
                text.push('\n');
            }
        };
        timeout(limit, read)
            .await
            .map_err(|_| std::io::Error::other("timed out"))?
    }
}

fn snapshot_script(interface: &str, connectivity: bool) -> String {
    let mut script = format!(
        "echo __CLOUD_CPU_FIRST__\nread -r line < /proc/stat; echo \"$line\"\nsleep 0.200\n\
         echo __CLOUD_CPU_SECOND__\nread -r line < /proc/stat; echo \"$line\"\n\
         echo __CLOUD_GPU__\n{GPU_SCRIPT}\n\
         echo __CLOUD_BATTERY__\n{BATTERY_SCRIPT}\n\
         echo __CLOUD_THERMAL__\n{THERMAL_SCRIPT}\n\
         echo __CLOUD_THERMAL_SERVICE__\ndumpsys thermalservice\n\
         echo __CLOUD_BATTERY_SERVICE__\ndumpsys battery\n\
         echo __CLOUD_IPV6__\nip -6 addr show dev {interface} || echo {FAILED}\n"
    );
    if connectivity {
        script.push_str(&format!(
            "echo __CLOUD_CONNECTIVITY__\ndumpsys connectivity || echo {FAILED}\n"
        ));
    }
    script
}

fn split_sections(text: &str) -> HashMap<&'static str, String> {
    let mut sections: HashMap<&'static str, String> = HashMap::new();
    let mut current = None;
    for line in text.lines() {
        if let Some(&marker) = MARKERS.iter().find(|m| **m == line.trim()) {
            current = Some(marker);
            sections.entry(marker).or_default();
        } else if let Some(marker) = current {
            let section = sections.entry(marker).or_default();
            section.push_str(line);
            section.push('\n');
        }
    }
    sections
}

// ------------------------------------------------------------------- parsers

fn key_values(text: &str) -> HashMap<String, String> {
    text.lines()
        .filter_map(|line| line.split_once('='))
        .map(|(name, value)| (name.trim().to_owned(), value.trim().to_owned()))
        .collect()
}

fn number(values: &HashMap<String, String>, name: &str) -> Option<f64> {
    values.get(name)?.parse::<f64>().ok().filter(|v| v.is_finite())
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

/// Tensiune (µV → V) și curent (µA → A), ca în device_power.py.
fn normalize_micro(value: Option<f64>) -> Option<f64> {
    let value = value?;
    Some(round(if value.abs() > 10_000.0 { value / 1_000_000.0 } else { value }, 3))
}

fn cpu_totals(text: &str) -> Option<(u64, u64)> {
    let fields: Vec<&str> = text.lines().next()?.split_whitespace().collect();
    if fields.first() != Some(&"cpu") {
        return None;
    }
    let mut values = [0u64; 8];
    for (slot, field) in values.iter_mut().zip(fields.iter().skip(1)) {
        *slot = field.parse().ok()?;
    }
    Some((values.iter().sum(), values[3] + values[4]))
}

fn cpu_usage(first: &str, second: &str) -> Option<f64> {
    let (first_total, first_idle) = cpu_totals(first)?;
    let (second_total, second_idle) = cpu_totals(second)?;
    let total = second_total.saturating_sub(first_total);
    let idle = second_idle.saturating_sub(first_idle);
    let busy = total.saturating_sub(idle);
    Some(round(if total > 0 { busy as f64 / total as f64 * 100.0 } else { 0.0 }, 1))
}

fn gpu_usage(values: &HashMap<String, String>) -> Option<f64> {
    let raw = values
        .get("busy")
        .cloned()
        .or_else(|| std::fs::read_to_string("/sys/class/kgsl/kgsl-3d0/gpubusy").ok())?;
    let mut parts = raw.split_whitespace().map(|v| v.parse::<i64>());
    let (Some(Ok(busy)), Some(Ok(total))) = (parts.next(), parts.next()) else {
        return None;
    };
    let percent = if total > 0 { busy as f64 / total as f64 * 100.0 } else { 0.0 };
    Some(percent.clamp(0.0, 100.0))
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Battery {
    percentage: Option<i64>,
    temperature_c: Option<f64>,
    status: Option<String>,
    plugged: Option<String>,
    voltage_v: Option<f64>,
    current_a: Option<f64>,
    power_w: Option<f64>,
    /// (driver, limită curentă) când kernelul expune limita de încărcare.
    charge_control: Option<(&'static str, i64)>,
    /// Încărcător prezent fizic, chiar dacă ACC a oprit încărcarea.
    charger_present: bool,
    /// Pragul ACC de reluare a încărcării, dacă ACC rulează.
    acc_resume: Option<f64>,
}

fn parse_battery(text: &str) -> Battery {
    let values = key_values(text);
    let text_value = |name: &str| values.get(name).filter(|v| !v.is_empty()).cloned();
    let voltage_v = normalize_micro(number(&values, "voltage_now"));
    // Python: `current_now or current_avg`, deci 0 trece la media curentului.
    let current_a = normalize_micro(
        number(&values, "current_now")
            .filter(|v| *v != 0.0)
            .or_else(|| number(&values, "current_avg")),
    );
    let status = text_value("status");
    let mut plugged = text_value("plugged");
    if plugged.as_deref() == Some("UNPLUGGED")
        && status
            .as_deref()
            .is_some_and(|s| matches!(s.trim().to_lowercase().as_str(), "charging" | "full"))
    {
        plugged = Some("PLUGGED".into());
    }
    let charge_control = ["standard", "samsung"].into_iter().find_map(|driver| {
        let limit = number(&values, &format!("limit_{driver}"))?;
        (50.0..=100.0).contains(&limit).then_some((driver, limit as i64))
    });
    Battery {
        percentage: number(&values, "capacity").map(|v| v as i64),
        temperature_c: normalize_temperature(number(&values, "temp")),
        status,
        plugged,
        power_w: voltage_v.zip(current_a).map(|(v, c)| round(v * c, 2)),
        voltage_v,
        current_a,
        charge_control,
        charger_present: values.get("charger_present").is_some_and(|v| v == "1"),
        acc_resume: values
            .get("acc_capacity")
            .and_then(|v| v.split_whitespace().nth(2)?.parse().ok()),
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Thermal {
    severity: Option<i64>,
    cpu_c: Option<f64>,
    gpu_c: Option<f64>,
    skin_c: Option<f64>,
    sensors: usize,
}

fn thermal_status(text: &str) -> Option<i64> {
    let lower = text.to_ascii_lowercase();
    let mut start = 0;
    while let Some(found) = lower[start..].find("thermal") {
        let after = &lower[start + found + "thermal".len()..];
        start += found + 1;
        let rest = after.trim_start();
        if rest.len() == after.len() {
            continue;
        }
        let Some(rest) = rest.strip_prefix("status") else {
            continue;
        };
        let Some(rest) = rest.trim_start().strip_prefix(':') else {
            continue;
        };
        let digits: String = rest
            .trim_start()
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        if let Ok(value) = digits.parse() {
            return Some(value);
        }
    }
    None
}

fn parse_thermal(zones: &str, service: &str) -> Thermal {
    let sensors: Vec<(String, f64)> = zones
        .lines()
        .filter_map(|line| {
            let mut fields = line.splitn(3, '|');
            if fields.next()? != "sensor" {
                return None;
            }
            let name = fields.next()?.trim().to_lowercase();
            let raw = fields.next()?.trim().parse::<f64>().ok()?;
            let temperature = normalize_temperature(Some(raw))?;
            (-40.0..=150.0)
                .contains(&temperature)
                .then_some((name, temperature))
        })
        .collect();
    let select = |keywords: &[&str]| {
        sensors
            .iter()
            .filter(|(name, _)| keywords.iter().any(|k| name.contains(k)))
            .map(|(_, t)| *t)
            .fold(None, |best: Option<f64>, t| Some(best.map_or(t, |b| b.max(t))))
    };
    Thermal {
        severity: thermal_status(service),
        cpu_c: select(&["cpu", "soc", "tsens"]),
        gpu_c: select(&["gpu", "kgsl"]),
        skin_c: select(&["skin", "quiet"]),
        sensors: sensors.len(),
    }
}

// --------------------------------------------------------------------- IPv6

#[derive(Clone, Debug, PartialEq)]
struct Address {
    address: Ipv6Addr,
    link_local: bool,
    global: bool,
    temporary: bool,
    deprecated: bool,
}

fn is_link_local(address: &Ipv6Addr) -> bool {
    address.segments()[0] & 0xffc0 == 0xfe80
}

/// Aproximarea lui `ipaddress.IPv6Address.is_global` pentru adresele reale:
/// unicast global 2000::/3, fără documentație și blocurile speciale IETF.
fn is_global(address: &Ipv6Addr) -> bool {
    let s = address.segments();
    s[0] & 0xe000 == 0x2000 && !(s[0] == 0x2001 && (s[1] == 0x0db8 || s[1] < 0x0200))
}

fn interface_identifier(address: &Ipv6Addr) -> u64 {
    u128::from(*address) as u64
}

fn parse_addresses(text: &str) -> Vec<Address> {
    text.lines()
        .filter_map(|line| {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() < 2 || parts[0] != "inet6" {
                return None;
            }
            let address: Ipv6Addr = parts[1].split('/').next()?.parse().ok()?;
            let flags = &parts[2..];
            Some(Address {
                link_local: is_link_local(&address),
                global: is_global(&address),
                temporary: flags.contains(&"temporary"),
                deprecated: flags.contains(&"deprecated"),
                address,
            })
        })
        .collect()
}

fn stable_global(addresses: &[Address]) -> Vec<String> {
    addresses
        .iter()
        .filter(|a| a.global && !a.temporary && !a.deprecated)
        .map(|a| a.address.to_string())
        .collect()
}

/// Serverele DNS IPv6 din `dumpsys connectivity` pentru interfață.
fn parse_advertised_dns(text: &str, interface: &str) -> Vec<String> {
    const KEY: &str = "InterfaceName: ";
    let mut rest = text;
    while let Some(position) = rest.find(KEY) {
        let tail = &rest[position + KEY.len()..];
        let end = tail.find("InterfaceName:").unwrap_or(tail.len());
        let block = &tail[..end];
        rest = &tail[end..];
        let Some((name, after)) = block.split_once(' ') else {
            continue;
        };
        if name != interface {
            continue;
        }
        let Some(after) = after.strip_prefix("LinkAddresses: [") else {
            continue;
        };
        let Some((_, after)) = after.split_once(']') else {
            continue;
        };
        let Some(start) = after.find("DnsAddresses: [") else {
            continue;
        };
        let Some((servers, _)) = after[start + "DnsAddresses: [".len()..].split_once(']') else {
            continue;
        };
        let mut result = Vec::new();
        for item in servers.split(',') {
            if let Ok(address) = item.trim().trim_start_matches('/').parse::<Ipv6Addr>() {
                let text = address.to_string();
                if !result.contains(&text) {
                    result.push(text);
                }
            }
        }
        return result;
    }
    Vec::new()
}

#[derive(Clone, Debug, Default)]
struct Network {
    interface: String,
    addresses: Vec<Address>,
    stable: Vec<String>,
    advertised: Vec<String>,
    last: Option<String>,
}

/// Aceleași condiții ca `build_ipv6_conditions` din app/network_ipv6.py.
fn ipv6_conditions(network: &Network) -> Vec<Condition> {
    let current = if network.stable.is_empty() {
        "no global IPv6 address".to_owned()
    } else {
        network.stable.join(", ")
    };
    let own_ids: HashSet<u64> = network
        .addresses
        .iter()
        .filter(|a| a.link_local || (a.global && !a.temporary))
        .map(|a| interface_identifier(&a.address))
        .collect();
    let own_global: HashSet<Ipv6Addr> = network
        .addresses
        .iter()
        .filter(|a| a.global)
        .map(|a| a.address)
        .collect();
    let stale: Vec<&str> = network
        .advertised
        .iter()
        .filter(|server| {
            server.parse::<Ipv6Addr>().is_ok_and(|a| {
                is_global(&a) && own_ids.contains(&interface_identifier(&a)) && !own_global.contains(&a)
            })
        })
        .map(String::as_str)
        .collect();
    let mut conditions = Vec::new();
    if !stale.is_empty() {
        conditions.push(condition(
            "network:ipv6-dns-stale",
            "network",
            "warning",
            "The IPv6 DNS in the router is outdated",
            format!(
                "The router announces IPv6 DNS {}, but the A70 now has {current}. Update the primary DNS in the router, under Advanced → IPv6.",
                stale.join(", ")
            ),
        ));
    }
    if let (true, Some(last)) = (network.stable.is_empty(), &network.last) {
        conditions.push(condition(
            "network:ipv6-missing",
            "network",
            "warning",
            "IPv6 unavailable on the A70",
            format!(
                "{} no longer has a global IPv6 address (last: {last}). Check in the router under Advanced → IPv6: WAN “Connected” and LAN prefix.",
                network.interface
            ),
        ));
    }
    conditions
}

// ------------------------------------------------------------ thermal policy

#[derive(Clone, Debug)]
struct Policy {
    enabled: bool,
    warning: f64,
    critical: f64,
    recovery: f64,
    stop_ai: bool,
    stop_transmission: bool,
    stop_aria2: bool,
    charge_limit: Option<i64>,
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

impl Policy {
    fn load(path: &Path) -> Self {
        let payload: Value = std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or(Value::Null);
        let flag = |name: &str, default: bool| payload.get(name).map_or(default, truthy);
        let degrees = |name: &str, default: f64| {
            payload.get(name).and_then(Value::as_f64).unwrap_or(default)
        };
        Self {
            enabled: flag("enabled", true),
            warning: degrees("warning_temperature_c", 40.0),
            critical: degrees("critical_temperature_c", 43.0),
            recovery: degrees("recovery_temperature_c", 37.5),
            stop_ai: flag("stop_ai", true),
            stop_transmission: flag("stop_transmission", true),
            stop_aria2: flag("stop_aria2_on_critical", true),
            charge_limit: payload.get("charge_limit_percent").and_then(Value::as_i64),
        }
    }
}

fn thermal_level(policy: &Policy, battery: &Battery, thermal: &Thermal) -> &'static str {
    let severity = thermal.severity;
    let battery_c = battery.temperature_c;
    if severity.is_none()
        && battery_c.is_none()
        && thermal.cpu_c.is_none()
        && thermal.gpu_c.is_none()
        && thermal.skin_c.is_none()
    {
        return "unknown";
    }
    let at_least = |value: Option<f64>, limit: f64| value.is_some_and(|v| v >= limit);
    if severity.is_some_and(|s| s >= 3)
        || at_least(battery_c, policy.critical)
        || at_least(thermal.skin_c, 45.0)
        || at_least(thermal.cpu_c, 90.0)
        || at_least(thermal.gpu_c, 90.0)
    {
        return "critical";
    }
    if severity.is_some_and(|s| s >= 2)
        || at_least(battery_c, policy.warning)
        || at_least(thermal.skin_c, 42.0)
        || at_least(thermal.cpu_c, 80.0)
        || at_least(thermal.gpu_c, 80.0)
    {
        return "warning";
    }
    "normal"
}

fn temperatures_recovered(policy: &Policy, battery: &Battery, thermal: &Thermal) -> bool {
    let limits = [
        (battery.temperature_c, policy.recovery),
        (thermal.skin_c, 39.0),
        (thermal.cpu_c, 72.0),
        (thermal.gpu_c, 72.0),
    ];
    if thermal.severity.is_some_and(|s| s >= 2) {
        return false;
    }
    if thermal.severity.is_none() && limits.iter().all(|(v, _)| v.is_none()) {
        return false;
    }
    limits.iter().all(|(v, limit)| v.is_none_or(|v| v <= *limit))
}

// ------------------------------------------------------------------- alerts

#[derive(Clone, Debug, PartialEq)]
struct Condition {
    key: String,
    category: String,
    severity: String,
    title: String,
    message: String,
}

fn condition(
    key: &str,
    category: &str,
    severity: &str,
    title: impl Into<String>,
    message: impl Into<String>,
) -> Condition {
    Condition {
        key: key.into(),
        category: category.into(),
        severity: severity.into(),
        title: title.into(),
        message: message.into(),
    }
}

#[derive(Clone, Debug)]
struct Settings {
    enabled: bool,
    alert_server: bool,
    alert_charger: bool,
    alert_battery: bool,
    alert_thermal: bool,
    alert_storage: bool,
    alert_services: bool,
    battery_low: f64,
    storage_warning: f64,
    thermal_warning: f64,
    cooldown_minutes: i64,
}

fn load_settings(db: &Connection) -> rusqlite::Result<Settings> {
    db.query_row(
        "SELECT enabled, alert_server, alert_charger, alert_battery, alert_thermal, \
         alert_storage, alert_services, battery_low_percent, storage_warning_percent, \
         thermal_warning_c, cooldown_minutes FROM system_alert_settings WHERE id = 1",
        [],
        |r| {
            Ok(Settings {
                enabled: r.get::<_, i64>(0)? != 0,
                alert_server: r.get::<_, i64>(1)? != 0,
                alert_charger: r.get::<_, i64>(2)? != 0,
                alert_battery: r.get::<_, i64>(3)? != 0,
                alert_thermal: r.get::<_, i64>(4)? != 0,
                alert_storage: r.get::<_, i64>(5)? != 0,
                alert_services: r.get::<_, i64>(6)? != 0,
                battery_low: r.get(7)?,
                storage_warning: r.get(8)?,
                thermal_warning: r.get(9)?,
                cooldown_minutes: r.get(10)?,
            })
        },
    )
}

/// Starea serviciilor urmărite de alerte (subsetul din system_status.py).
#[derive(Clone, Debug, Default)]
struct Services {
    database_error: Option<String>,
    watchdog_down: bool,
    ai_down: bool,
    aria2_down: bool,
    transmission_down: bool,
}

#[derive(Clone, Debug)]
struct AlertInput {
    services: Services,
    battery: Battery,
    thermal: Thermal,
    storage_percent: Option<f64>,
    network: Option<Network>,
}

/// Aceleași condiții, în aceeași ordine, ca `build_alert_conditions`.
fn build_conditions(input: &AlertInput, s: &Settings) -> Vec<Condition> {
    if !s.enabled {
        return Vec::new();
    }
    let mut out = Vec::new();
    let services = &input.services;
    if s.alert_server {
        if let Some(error) = &services.database_error {
            out.push(condition(
                "server:database",
                "server",
                "critical",
                "Server problem: Database",
                format!("SQLite could not be checked: {error}"),
            ));
        }
    }
    if s.alert_services {
        for (down, id, name, message) in [
            (services.watchdog_down, "supervisor", "Autostart and watchdog", "The watchdog is not running."),
            (services.ai_down, "ai", "Local AI", "AI is enabled, but its process is not responding."),
            (services.aria2_down, "aria2", "aria2", "The HTTP and magnet link service is not responding."),
            (services.transmission_down, "transmission", "Transmission", "The BitTorrent service is not responding."),
        ] {
            if down {
                out.push(condition(
                    &format!("service:{id}"),
                    "service",
                    "warning",
                    format!("Service unavailable: {name}"),
                    message,
                ));
            }
        }
    }
    let battery = &input.battery;
    if let Some(percent) = battery.percentage.map(|p| p as f64) {
        if s.alert_battery && percent <= s.battery_low {
            out.push(condition(
                "battery:low",
                "battery",
                if percent <= 10.0 { "critical" } else { "warning" },
                "Low battery",
                format!("The battery level is {percent:.0}%."),
            ));
        }
    }
    let plugged = battery.plugged.as_deref().unwrap_or("").trim().to_uppercase();
    let status = battery.status.as_deref().unwrap_or("").trim().to_uppercase();
    let unplugged = matches!(plugged.as_str(), "UNPLUGGED" | "NONE" | "FALSE" | "0");
    let connected = battery.charger_present || (!plugged.is_empty() && !unplugged);
    // Între pragurile ACC descărcarea este intenționată (pauză de încărcare).
    let acc_holding = battery
        .acc_resume
        .zip(battery.percentage)
        .is_some_and(|(resume, percent)| percent as f64 > resume - 3.0);
    if s.alert_charger && unplugged && !battery.charger_present {
        out.push(condition(
            "charger:unplugged",
            "charger",
            "warning",
            "Charger disconnected",
            "The server phone is no longer connected to power.",
        ));
    } else if s.alert_charger
        && connected
        && matches!(status.as_str(), "DISCHARGING" | "NOT_CHARGING")
        && !acc_holding
    {
        out.push(condition(
            "charger:not-charging",
            "charger",
            "warning",
            "The phone is not charging",
            "Power is connected, but the battery does not report charging.",
        ));
    }
    let thermal = &input.thermal;
    let highest = [battery.temperature_c, thermal.cpu_c, thermal.gpu_c, thermal.skin_c]
        .into_iter()
        .flatten()
        .fold(None, |best: Option<f64>, t| Some(best.map_or(t, |b| b.max(t))));
    let severity = thermal.severity;
    if s.alert_thermal
        && (highest.is_some_and(|t| t >= s.thermal_warning) || severity.is_some_and(|v| v >= 2))
    {
        let critical = highest.is_some_and(|t| t >= 47.0) || severity.is_some_and(|v| v >= 4);
        let detail = highest
            .map(|t| format!(" The highest temperature read is {t:.1} °C."))
            .unwrap_or_default();
        out.push(condition(
            "thermal:high",
            "thermal",
            if critical { "critical" } else { "warning" },
            "High temperature",
            format!("The server phone exceeded the configured thermal threshold.{detail}"),
        ));
    }
    if let Some(percent) = input.storage_percent {
        if s.alert_storage && percent >= s.storage_warning {
            out.push(condition(
                "storage:full",
                "storage",
                if percent >= 97.0 { "critical" } else { "warning" },
                "Low storage space",
                format!("Storage usage is {percent:.1}%."),
            ));
        }
    }
    if let (true, Some(network)) = (s.alert_server, &input.network) {
        out.extend(ipv6_conditions(network));
    }
    out
}

fn insert_event(
    db: &Connection,
    c: &Condition,
    event_type: &str,
    created_at: &str,
) -> rusqlite::Result<i64> {
    db.execute(
        "INSERT INTO system_alert_events (alert_key, category, severity, title, message, \
         event_type, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![c.key, c.category, c.severity, c.title, c.message, event_type, created_at],
    )?;
    Ok(db.last_insert_rowid())
}

fn event_json(id: i64, event_type: &str, c: &Condition) -> Value {
    json!({"id": id, "event_type": event_type, "alert_key": c.key, "category": c.category,
           "severity": c.severity, "title": c.title, "message": c.message})
}

/// Port fidel al `sync_system_alert_conditions` din app/database.py.
/// Întoarce tipurile evenimentelor generate (triggered/repeated/resolved).
fn sync_conditions(
    db: &mut Connection,
    conditions: &[Condition],
    cooldown_minutes: i64,
    now: DateTime<Utc>,
    mut details: Option<&mut Vec<Value>>,
) -> rusqlite::Result<Vec<(String, String)>> {
    let now_iso = iso(now);
    let cooldown = Span::minutes(cooldown_minutes.max(5));
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let active: Vec<(String, String, String, String, String)> = {
        let mut statement = tx.prepare(
            "SELECT alert_key, category, title, first_seen_at, last_alerted_at \
             FROM system_alert_states WHERE is_active = 1",
        )?;
        statement
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
            .collect::<rusqlite::Result<_>>()?
    };
    let mut events = Vec::new();
    let mut seen = HashSet::new();
    for c in conditions {
        if !seen.insert(c.key.as_str()) {
            continue;
        }
        let previous = active.iter().find(|row| row.0 == c.key);
        let (event, first_seen, alerted) = match previous {
            None => (Some("triggered"), now_iso.clone(), now_iso.clone()),
            Some((_, _, _, first_seen, last_alerted)) => {
                let due = DateTime::parse_from_rfc3339(last_alerted)
                    .map_or(true, |t| now - t.with_timezone(&Utc) >= cooldown);
                if due {
                    (Some("repeated"), first_seen.clone(), now_iso.clone())
                } else {
                    (None, first_seen.clone(), last_alerted.clone())
                }
            }
        };
        tx.execute(
            "INSERT INTO system_alert_states (alert_key, category, severity, title, message, \
             is_active, first_seen_at, last_seen_at, last_alerted_at, resolved_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, 1, ?6, ?7, ?8, NULL) \
             ON CONFLICT(alert_key) DO UPDATE SET category = excluded.category, \
             severity = excluded.severity, title = excluded.title, message = excluded.message, \
             is_active = 1, first_seen_at = excluded.first_seen_at, \
             last_seen_at = excluded.last_seen_at, last_alerted_at = excluded.last_alerted_at, \
             resolved_at = NULL",
            params![c.key, c.category, c.severity, c.title, c.message, first_seen, now_iso, alerted],
        )?;
        if let Some(event) = event {
            let id = insert_event(&tx, c, event, &now_iso)?;
            if let Some(list) = details.as_deref_mut() {
                list.push(event_json(id, event, c));
            }
            events.push((c.key.clone(), event.to_owned()));
        }
    }
    for (key, category, title, _, _) in &active {
        if seen.contains(key.as_str()) {
            continue;
        }
        let resolved = condition(
            key,
            category,
            "info",
            format!("Resolved: {title}"),
            "The problem is no longer detected.",
        );
        tx.execute(
            "UPDATE system_alert_states SET is_active = 0, resolved_at = ?1, last_seen_at = ?1 \
             WHERE alert_key = ?2",
            params![now_iso, key],
        )?;
        let id = insert_event(&tx, &resolved, "resolved", &now_iso)?;
        if let Some(list) = details.as_deref_mut() {
            list.push(event_json(id, "resolved", &resolved));
        }
        events.push((key.clone(), "resolved".to_owned()));
    }
    tx.commit()?;
    Ok(events)
}

// ------------------------------------------------------------ local helpers

fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(bytes)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let directory = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(directory)?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("state");
    let temporary = directory.join(format!(".{name}.{}.tmp", std::process::id()));
    write_private(&temporary, bytes)?;
    std::fs::rename(&temporary, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&temporary);
    })
}

fn storage_used_percent(path: &Path) -> Option<f64> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let path = CString::new(path.as_os_str().as_bytes()).ok()?;
    // SAFETY: `statvfs` scrie doar în structura locală, inițializată cu zero.
    let mut stats: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(path.as_ptr(), &mut stats) } != 0 {
        return None;
    }
    let total = stats.f_blocks as f64 * stats.f_frsize as f64;
    let free = stats.f_bavail as f64 * stats.f_frsize as f64;
    Some(round(if total > 0.0 { (total - free) / total * 100.0 } else { 0.0 }, 1))
}

#[derive(Default)]
struct Processes {
    running: HashSet<&'static str>,
    ai_server: bool,
}

fn scan_processes() -> Processes {
    // SAFETY: getuid nu are precondiții.
    let uid = unsafe { libc::getuid() };
    let mut result = Processes::default();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return result;
    };
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let Some(pid) = file_name.to_str().filter(|n| n.bytes().all(|b| b.is_ascii_digit())) else {
            continue;
        };
        let base = Path::new("/proc").join(pid);
        let Ok(status) = std::fs::read_to_string(base.join("status")) else {
            continue;
        };
        let field = |key: &str| {
            status
                .lines()
                .find_map(|line| line.strip_prefix(key))
                .map(str::trim)
        };
        if field("Uid:").and_then(|v| v.split_whitespace().next()?.parse::<u32>().ok()) != Some(uid) {
            continue;
        }
        let name = field("Name:").unwrap_or("").to_lowercase();
        let command = std::fs::read(base.join("cmdline"))
            .map(|bytes| String::from_utf8_lossy(&bytes).replace('\0', " ").to_lowercase())
            .unwrap_or_default();
        if let Some(position) = command.find("llama-server") {
            result.ai_server |= command[position..].contains("--port 8081");
        }
        let service = if command.contains("llama-server") || name == "llama-server" {
            "ai"
        } else if command.contains("transmission-daemon") || name == "transmission-daemon" {
            "transmission"
        } else if command.contains("aria2c") || name == "aria2c" {
            "aria2"
        } else {
            continue;
        };
        result.running.insert(service);
    }
    result
}

pub(crate) fn autostart_flag(config: Option<&str>, name: &str, default: bool) -> bool {
    for line in config.unwrap_or("").lines() {
        let Some(rest) = line.trim().strip_prefix(name) else {
            continue;
        };
        let Some(value) = rest.trim_start().strip_prefix('=') else {
            continue;
        };
        match value.trim().to_ascii_lowercase().as_str() {
            "true" => return true,
            "false" => return false,
            _ => {}
        }
    }
    default
}

pub(crate) async fn port_open(port: u16) -> bool {
    matches!(
        timeout(Duration::from_millis(700), TcpStream::connect(("127.0.0.1", port))).await,
        Ok(Ok(_))
    )
}

pub(crate) async fn ai_healthy() -> bool {
    let check = async {
        let mut stream = TcpStream::connect(("127.0.0.1", crate::ai::llama_port())).await.ok()?;
        stream
            .write_all(b"GET /health HTTP/1.0\r\nHost: 127.0.0.1\r\n\r\n")
            .await
            .ok()?;
        let mut response = Vec::new();
        stream.take(65_536).read_to_end(&mut response).await.ok()?;
        let text = String::from_utf8_lossy(&response);
        let (_, body) = text.split_once("\r\n\r\n")?;
        let payload: Value = serde_json::from_str(body.trim()).ok()?;
        Some(payload["status"] == "ok")
    };
    timeout(Duration::from_secs(2), check)
        .await
        .ok()
        .flatten()
        .unwrap_or(false)
}

fn open_database(path: &Path) -> rusqlite::Result<crate::db::Db> {
    crate::db::open(path, true, true, Duration::from_secs(5))
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| e.to_string())?
}

// -------------------------------------------------------------------- agent

/// Ultima citire a bateriei, pentru `/api/system/status` (pagina de stare).
#[derive(Clone, Debug)]
pub struct BatteryReading {
    pub percentage: Option<i64>,
    pub temperature_c: Option<f64>,
    pub status: Option<String>,
}

pub static LATEST_BATTERY: std::sync::Mutex<Option<(std::time::Instant, BatteryReading)>> =
    std::sync::Mutex::new(None);

/// Doar pentru tests/compare_rust_web.py: `procent|temperatură|stare`, fără agent.
pub fn seed_battery(spec: &str) {
    let mut parts = spec.split('|');
    let reading = BatteryReading {
        percentage: parts.next().and_then(|v| v.parse().ok()),
        temperature_c: parts.next().and_then(|v| v.parse().ok()),
        status: parts.next().filter(|v| !v.is_empty()).map(str::to_owned),
    };
    if let Ok(mut latest) = LATEST_BATTERY.lock() {
        *latest = Some((std::time::Instant::now(), reading));
    }
}

#[cfg(test)]
pub fn android_battery_for_test(text: &str) -> Option<BatteryReading> {
    android_battery(text)
}

/// Valorile Android din `dumpsys battery`, aceleași pe care le dă termux-battery-status.
fn android_battery(text: &str) -> Option<BatteryReading> {
    let field = |name: &str| {
        text.lines().find_map(|line| {
            let (key, value) = line.trim().split_once(':')?;
            (key == name).then(|| value.trim().parse::<i64>().ok())?
        })
    };
    let (level, scale) = (field("level")?, field("scale").filter(|s| *s > 0)?);
    let status = match field("status") {
        Some(2) => "CHARGING",
        Some(3) => "DISCHARGING",
        Some(4) => "NOT_CHARGING",
        Some(5) => "FULL",
        _ => "UNKNOWN",
    };
    Some(BatteryReading {
        percentage: Some(level * 100 / scale),
        temperature_c: field("temperature").map(|t| t as f64 / 10.0),
        status: Some(status.into()),
    })
}

fn recording_condition(settings: &Settings) -> Option<Condition> {
    (settings.enabled && settings.alert_services).then(|| {
        condition(
            recording_guard::ALERT_KEY,
            "service",
            "critical",
            recording_guard::ALERT_TITLE,
            recording_guard::ALERT_MESSAGE,
        )
    })
}

struct Snapshot {
    root_ok: bool,
    cpu: Option<f64>,
    gpu: Option<f64>,
    battery: Battery,
    thermal: Thermal,
    android_battery: Option<BatteryReading>,
    /// Ieșirea `ip -6 addr`; None dacă nu a putut fi citită.
    ipv6: Option<String>,
    connectivity: Option<String>,
}

struct Agent {
    data: PathBuf,
    project: PathBuf,
    interface: String,
    root: Option<RootShell>,
    root_failed: bool,
    cycles: u64,
    advertised_dns: Option<Vec<String>>,
    watchdog_misses: u32,
    recording: recording_guard::Guard,
    started: std::time::Instant,
}

impl Agent {
    fn new(data: PathBuf, project: PathBuf) -> Self {
        let interface = std::env::var("CLOUD_LAN_INTERFACE")
            .ok()
            .filter(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)))
            .unwrap_or_else(|| "wlan0".into());
        Self {
            data,
            project,
            interface,
            root: None,
            root_failed: false,
            cycles: 0,
            advertised_dns: None,
            watchdog_misses: 0,
            recording: recording_guard::Guard::default(),
            started: std::time::Instant::now(),
        }
    }

    fn runtime(&self, name: &str) -> PathBuf {
        self.data.join("runtime").join(name)
    }

    async fn root_run(&mut self, script: &str, limit: Duration) -> Option<String> {
        if self.root.is_none() {
            match RootShell::spawn() {
                Ok(shell) => self.root = Some(shell),
                Err(e) => {
                    if !self.root_failed {
                        log(&format!("the root shell does not start: {e}"));
                    }
                    self.root_failed = true;
                    return None;
                }
            }
        }
        let result = self.root.as_mut()?.run(script, limit).await;
        match result {
            Ok(output) => {
                if self.root_failed {
                    log("the root shell works again");
                }
                self.root_failed = false;
                Some(output)
            }
            Err(e) => {
                if !self.root_failed {
                    log(&format!("the root shell failed: {e}"));
                }
                self.root_failed = true;
                self.root = None;
                None
            }
        }
    }

    async fn collect(&mut self, connectivity: bool) -> Snapshot {
        let script = snapshot_script(&self.interface, connectivity);
        let output = self.root_run(&script, ROOT_TIMEOUT).await;
        let root_ok = output.is_some();
        let sections = split_sections(output.as_deref().unwrap_or(""));
        let section = |name: &str| sections.get(name).map(String::as_str).unwrap_or("");
        let usable = |name: &str| {
            sections
                .get(name)
                .filter(|text| !text.lines().any(|l| l.trim() == FAILED))
                .cloned()
        };
        Snapshot {
            root_ok,
            cpu: cpu_usage(section("__CLOUD_CPU_FIRST__"), section("__CLOUD_CPU_SECOND__")),
            gpu: gpu_usage(&key_values(section("__CLOUD_GPU__"))),
            battery: parse_battery(section("__CLOUD_BATTERY__")),
            thermal: parse_thermal(section("__CLOUD_THERMAL__"), section("__CLOUD_THERMAL_SERVICE__")),
            android_battery: android_battery(section("__CLOUD_BATTERY_SERVICE__")),
            ipv6: usable("__CLOUD_IPV6__"),
            connectivity: usable("__CLOUD_CONNECTIVITY__"),
        }
    }

    fn network(&mut self, snapshot: &Snapshot, now: DateTime<Utc>, persist: bool) -> Option<Network> {
        let addresses = parse_addresses(snapshot.ipv6.as_deref()?);
        if let Some(text) = &snapshot.connectivity {
            self.advertised_dns = Some(parse_advertised_dns(text, &self.interface));
        }
        let stable = stable_global(&addresses);
        let path = self.runtime("network-ipv6.json");
        let state: Value = std::fs::read_to_string(&path)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or(Value::Null);
        let last = state
            .get("last_stable_global")
            .and_then(Value::as_str)
            .map(str::to_owned);
        if let (true, Some(current)) = (persist, stable.first()) {
            if Some(current) != last.as_ref() {
                let payload = json!({
                    "changed_at": iso(now),
                    "last_stable_global": current,
                    "previous_stable_global": last,
                });
                let bytes = serde_json::to_vec_pretty(&payload).unwrap_or_default();
                if let Err(e) = write_atomic(&path, &bytes) {
                    log(&format!("the IPv6 state could not be saved: {e}"));
                }
            }
        }
        Some(Network {
            interface: self.interface.clone(),
            addresses,
            stable,
            advertised: self.advertised_dns.clone().unwrap_or_default(),
            last,
        })
    }

    /// Serviciile urmărite de alerte. `confirm` cere două cicluri pentru watchdog.
    async fn services(&mut self, processes: &Processes, confirm: bool) -> Services {
        let config_path = self.data.join("autostart.conf");
        let config = std::fs::read_to_string(&config_path).ok();
        let flag = |name: &str, default: bool| autostart_flag(config.as_deref(), name, default);
        let watchdog_running = std::fs::read_to_string(self.runtime("cloud-watchdog.pid"))
            .ok()
            .and_then(|t| t.trim().parse::<u32>().ok())
            .and_then(|pid| std::fs::read(format!("/proc/{pid}/cmdline")).ok())
            .is_some_and(|c| c.windows(WATCHDOG_COMMAND.len()).any(|w| w == WATCHDOG_COMMAND));
        if config_path.is_file() && !watchdog_running {
            self.watchdog_misses += 1;
        } else {
            self.watchdog_misses = 0;
        }
        let required = if confirm { WATCHDOG_MISSES } else { 1 };
        Services {
            database_error: None,
            watchdog_down: self.watchdog_misses >= required,
            ai_down: flag("START_AI", false) && !(processes.ai_server && ai_healthy().await),
            aria2_down: flag("START_ARIA2", true) && !port_open(6800).await,
            transmission_down: flag("START_TRANSMISSION", true) && !port_open(9091).await,
        }
    }

    async fn service_command(&self, service: &str, start: bool) -> bool {
        let Some((_, stop, begin)) = SERVICE_COMMANDS.iter().find(|(id, ..)| *id == service) else {
            return false;
        };
        let child = Command::new(self.project.join("scripts").join("cloud-services.sh"))
            .arg(if start { begin } else { stop })
            .current_dir(&self.project)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn();
        let Ok(mut child) = child else {
            return false;
        };
        matches!(
            timeout(Duration::from_secs(80), child.wait()).await,
            Ok(Ok(status)) if status.success()
        )
    }

    async fn suspend(&self, service: &str) -> bool {
        let directory = self.runtime("thermal-suspended");
        let marker = directory.join(service);
        let written = std::fs::create_dir_all(&directory)
            .and_then(|_| write_private(&marker, iso(Utc::now()).as_bytes()));
        if written.is_err() {
            return false;
        }
        if !self.service_command(service, false).await {
            let _ = std::fs::remove_file(&marker);
            return false;
        }
        true
    }

    async fn recover(&self) -> Vec<String> {
        let directory = self.runtime("thermal-suspended");
        let Ok(entries) = std::fs::read_dir(&directory) else {
            return Vec::new();
        };
        let mut names: Vec<String> = entries
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| SERVICE_COMMANDS.iter().any(|(id, ..)| id == n))
            .collect();
        names.sort();
        let mut recovered = Vec::new();
        for name in names {
            if self.service_command(&name, true).await {
                let _ = std::fs::remove_file(directory.join(&name));
                recovered.push(name);
            }
        }
        recovered
    }

    async fn apply_charge_limit(&mut self, driver: &str, limit: i64) -> Result<(), String> {
        if ![80, 85, 100].contains(&limit) {
            return Err("Only the limits 80, 85 and 100% are allowed.".into());
        }
        let path = match driver {
            "standard" => "/sys/class/power_supply/battery/charge_control_end_threshold",
            "samsung" => "/sys/class/power_supply/battery/batt_full_capacity",
            _ => return Err("The charge limit driver is not supported.".into()),
        };
        let script = format!("test -e {path} && printf '%s\\n' {limit} > {path} && cat {path}");
        let output = self
            .root_run(&script, Duration::from_secs(6))
            .await
            .ok_or("The root command for the charge limit failed.")?;
        let applied: i64 = output
            .lines()
            .last()
            .and_then(|l| l.trim().parse().ok())
            .ok_or("The kernel did not confirm the new charge limit.")?;
        if applied != limit {
            return Err(format!("The kernel reported a limit of {applied}%, not {limit}%."));
        }
        Ok(())
    }

    /// Înregistrarea cerută s-a oprit? O repornește și spune dacă trebuie anunțat.
    async fn guard_recording(&mut self, database: PathBuf, now: DateTime<Utc>, actions: &mut Vec<String>) -> bool {
        let reading = blocking(move || {
            let db = open_database(&database).map_err(|e| e.to_string())?;
            recording_guard::read(&db, now).map_err(|e| e.to_string())
        })
        .await;
        // Fără citire nu se știe nimic: nici alertă, nici repornire.
        let Ok(reading) = reading else {
            return false;
        };
        let verdict = self.recording.observe(&reading);
        if verdict.restart {
            let script = recording_guard::restart_script(recording_guard::PREFERENCES);
            let said = self.root_run(&script, ROOT_TIMEOUT).await;
            actions.push(match said.as_deref().map(str::trim) {
                Some("restarted") => "restarted the recording source".into(),
                Some("elsewhere") => "the recording source is silent; it is not armed on this phone".into(),
                _ => "the recording source is silent and could not be restarted".into(),
            });
        }
        verdict.down
    }

    /// The sensor node in the room: silence, battery and air; its reception is started again if needed.
    async fn watch_room(&mut self, database: PathBuf, now: DateTime<Utc>, actions: &mut Vec<String>) -> Vec<room::Trouble> {
        let running = self.started.elapsed().as_secs() as i64 / 60;
        let found = blocking(move || {
            let db = open_database(&database).map_err(|e| e.to_string())?;
            room::watch(&db, now.timestamp(), running).map_err(|e| e.to_string())
        })
        .await;
        let Ok(found) = found else {
            return Vec::new();
        };
        if found.revive {
            let said = self.root_run(room::REVIVE, ROOT_TIMEOUT).await;
            let done = said.as_deref().map(str::trim) == Some("restarted");
            actions.push(if done { "restarted the reception of the room sensor" } else { "the room sensor is silent" }.into());
        }
        found.troubles
    }

    /// Un ciclu complet: echivalentul `run_guardian_check(evaluate_alerts=True)`.
    async fn cycle(&mut self) {
        let now = Utc::now();
        let checked_at = iso(now);
        let connectivity = self.cycles % CONNECTIVITY_EVERY == 0;
        self.cycles += 1;
        let policy = Policy::load(&self.data.join("thermal-policy.json"));
        let snapshot = self.collect(connectivity).await;
        if let (true, Some(reading)) = (snapshot.root_ok, snapshot.android_battery.clone()) {
            if let Ok(mut latest) = LATEST_BATTERY.lock() {
                *latest = Some((std::time::Instant::now(), reading));
            }
        }
        let processes = scan_processes();
        let storage_percent = storage_used_percent(&self.data);
        let mut level = thermal_level(&policy, &snapshot.battery, &snapshot.thermal);
        let mut actions: Vec<String> = Vec::new();
        let mut errors: Vec<String> = Vec::new();
        let database = self.data.join("cloud-in-buzunar.sqlite3");

        let metric = (
            checked_at.clone(),
            snapshot.cpu,
            snapshot.gpu,
            snapshot.battery.clone(),
            snapshot.thermal.clone(),
        );
        let path = database.clone();
        let recorded = blocking(move || {
            let (recorded_at, cpu, gpu, b, t) = metric;
            let db = open_database(&path).map_err(|e| e.to_string())?;
            db.execute(
                "INSERT INTO system_metrics (recorded_at, cpu_usage_percent, gpu_usage_percent, \
                 battery_temperature_c, cpu_temperature_c, gpu_temperature_c, skin_temperature_c, \
                 thermal_severity, battery_percent, voltage_v, current_a, power_w) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                params![
                    recorded_at, cpu, gpu, b.temperature_c, t.cpu_c, t.gpu_c, t.skin_c,
                    t.severity, b.percentage, b.voltage_v, b.current_a, b.power_w
                ],
            )
            .map_err(|e| e.to_string())?;
            db.execute(
                "DELETE FROM system_metrics WHERE recorded_at < ?1",
                [iso(Utc::now() - Span::hours(168))],
            )
            .map_err(|e| e.to_string())?;
            Ok(())
        })
        .await;
        if let Err(e) = recorded {
            errors.push(format!("The history could not be saved: {e}"));
        }

        if let (Some(desired), Some((driver, current))) =
            (policy.charge_limit, snapshot.battery.charge_control)
        {
            if current != desired {
                match self.apply_charge_limit(driver, desired).await {
                    Ok(()) => actions.push(format!("charge limit {desired}%")),
                    Err(e) => errors.push(e),
                }
            }
        }

        let message: &str;
        if !policy.enabled {
            actions.extend(self.recover().await.into_iter().map(|s| format!("restarted {s}")));
            message = "Automatic protection is disabled.";
            level = "disabled";
        } else if matches!(level, "warning" | "critical") {
            let mut targets = Vec::new();
            if policy.stop_ai {
                targets.push("ai");
            }
            if policy.stop_transmission {
                targets.push("transmission");
            }
            if level == "critical" && policy.stop_aria2 {
                targets.push("aria2");
            }
            for service in targets {
                if !processes.running.contains(service) {
                    continue;
                }
                if self.suspend(service).await {
                    actions.push(format!("stopped {service}"));
                } else {
                    errors.push(format!("{service} could not be suspended"));
                }
            }
            message = if level == "critical" {
                "Critical temperature: the heavy workloads were suspended."
            } else {
                "Warm phone: AI and heavy downloads are suspended."
            };
        } else if level == "normal"
            && temperatures_recovered(&policy, &snapshot.battery, &snapshot.thermal)
        {
            let recovered = self.recover().await;
            message = if recovered.is_empty() {
                "Temperatures are within normal limits."
            } else {
                "Temperatures are back to normal; the suspended services were restarted."
            };
            actions.extend(recovered.into_iter().map(|s| format!("restarted {s}")));
        } else if level == "normal" {
            level = "recovering";
            message = "The phone is cooling down; the services stay suspended.";
        } else {
            message = "Thermal data is currently unavailable; the services are not changed.";
        }

        let recording_down = self.guard_recording(database.clone(), now, &mut actions).await;
        let room = self.watch_room(database.clone(), now, &mut actions).await;
        let input = AlertInput {
            services: self.services(&processes, true).await,
            battery: snapshot.battery.clone(),
            thermal: snapshot.thermal.clone(),
            storage_percent,
            network: self.network(&snapshot, now, true),
        };
        let alerts = blocking(move || {
            let mut db = open_database(&database).map_err(|e| e.to_string())?;
            let mut input = input;
            if let Err(e) = db.query_row("SELECT 1", [], |r| r.get::<_, i64>(0)) {
                input.services.database_error = Some(e.to_string());
            }
            let settings = load_settings(&db).map_err(|e| e.to_string())?;
            let mut conditions = build_conditions(&input, &settings);
            if recording_down {
                conditions.extend(recording_condition(&settings));
            }
            if settings.enabled {
                conditions.extend(room.into_iter().map(|t| condition(t.key, "room", "warning", t.title, t.message)));
            }
            let events = sync_conditions(&mut db, &conditions, settings.cooldown_minutes, now, None)
                .map_err(|e| e.to_string())?;
            db.execute(
                "DELETE FROM system_alert_events WHERE created_at < ?1",
                [iso(Utc::now() - Span::days(30))],
            )
            .map_err(|e| e.to_string())?;
            Ok(events)
        })
        .await;
        match alerts {
            Ok(events) if !events.is_empty() => log(&format!("alerts: {events:?}")),
            Ok(_) => {}
            Err(e) => errors.push(format!("The alerts could not be evaluated: {e}")),
        }

        let state = json!({
            "checked_at": checked_at,
            "level": level,
            "message": message,
            "actions": actions,
            "last_error": (!errors.is_empty()).then(|| errors.join("; ")),
        });
        let mut bytes = serde_json::to_vec_pretty(&state).unwrap_or_default();
        bytes.push(b'\n');
        if let Err(e) = write_atomic(&self.runtime("thermal-guardian.json"), &bytes) {
            log(&format!("the thermal state could not be saved: {e}"));
        }
        if snapshot.root_ok {
            let stamp = format!("{}\n", now.timestamp());
            for name in ["rust-agent.heartbeat", "cloud-watchdog-last-sample"] {
                if let Err(e) = write_private(&self.runtime(name), stamp.as_bytes()) {
                    log(&format!("{name} could not be written: {e}"));
                }
            }
        }
        if !actions.is_empty() || !errors.is_empty() {
            log(&format!("level {level}; actions {actions:?}; errors {errors:?}"));
        }

        // Rotirea jurnalelor, o dată pe oră (primul ciclu după pornire inclus).
        if self.cycles % 60 == 1 {
            let directory = self.data.join("logs");
            if let Ok(rotated) = tokio::task::spawn_blocking(move || crate::logs::rotate(&directory)).await {
                if !rotated.is_empty() {
                    log(&format!("rotated logs: {rotated:?}"));
                }
            }
        }

        // Verificările web, o dată la 5 minute ca în watchdog: Python pornește doar dacă o
        // urmărire e scadentă (înainte pornea la fiecare 5 minute, chiar fără urmăriri).
        if self.cycles % 5 == 1 {
            let path = self.data.join("cloud-in-buzunar.sqlite3");
            let due = tokio::task::spawn_blocking(move || crate::watchers::due_watchers(&path)).await.ok().flatten();
            if due.is_some_and(|count| count > 0) {
                self.start_web_watchers();
            }
        }
    }

    /// Verificarea urmăririlor scadente (etapa 8e: în Rust; `python -m app.web_watchers check-due`
    /// doar pentru adresele pe care Rust nu le reproduce exact), cu același zăvor ca scriptul.
    fn start_web_watchers(&self) {
        let lock = self.runtime("web-watchers.lock");
        let stale = std::fs::metadata(&lock)
            .and_then(|m| m.modified())
            .is_ok_and(|time| time.elapsed().is_ok_and(|age| age > Duration::from_secs(1800)));
        if stale {
            let _ = std::fs::remove_dir(&lock);
        }
        if std::fs::create_dir(&lock).is_err() {
            return;
        }
        let python = self.project.join(".venv").join("bin").join("python");
        let project = self.project.clone();
        let log_path = self.data.join("logs").join("web-watchers.log");
        let database = self.data.join("cloud-in-buzunar.sqlite3");
        tokio::spawn(async move {
            let (checked, failed, needs_python) = crate::watchers::run_due(&database).await;
            if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(&log_path) {
                use std::io::Write as _;
                let _ = writeln!(file, "Web watchers checked: {checked}, failed: {failed}");
            }
            if !needs_python {
                let _ = std::fs::remove_dir(&lock);
                return;
            }
            let finished = async {
                let output = std::fs::OpenOptions::new().create(true).append(true).open(&log_path).ok()?;
                let errors = output.try_clone().ok()?;
                let status = tokio::process::Command::new(&python)
                    .args(["-m", "app.web_watchers", "check-due", "--limit", "3"])
                    .current_dir(&project)
                    .stdin(Stdio::null())
                    .stdout(output)
                    .stderr(errors)
                    .status()
                    .await
                    .ok()?;
                Some(status.success())
            }
            .await;
            if finished != Some(true) {
                log("checking the watched pages failed; see logs/web-watchers.log");
            }
            let _ = std::fs::remove_dir(&lock);
        });
    }
}

/// Bucla pornită de server. Fără heartbeat (de ex. fără root), watchdog-ul
/// revine singur la verificarea Python.
pub async fn run(data: PathBuf, project: PathBuf) {
    let mut agent = Agent::new(data, project);
    sleep(Duration::from_secs(5)).await;
    log("started; checking every 60 s");
    let mut ticker = interval(INTERVAL);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        ticker.tick().await;
        agent.cycle().await;
    }
}

/// `run_reliability_check()` pentru `POST /api/system/alerts/check`: o evaluare imediată, cu
/// evenimentele complete și alertele active, ca în app/reliability_alerts.py.
pub async fn check_now(data: PathBuf, project: PathBuf) -> Option<Value> {
    let mut agent = Agent::new(data, project);
    let now = Utc::now();
    let snapshot = agent.collect(true).await;
    let processes = scan_processes();
    let services = agent.services(&processes, false).await;
    let network = agent.network(&snapshot, now, true);
    let storage_percent = storage_used_percent(&agent.data);
    let database = agent.data.join("cloud-in-buzunar.sqlite3");
    let input = AlertInput { services, battery: snapshot.battery.clone(), thermal: snapshot.thermal.clone(), storage_percent, network };
    blocking(move || {
        let mut db = open_database(&database).map_err(|e| e.to_string())?;
        let settings = load_settings(&db).map_err(|e| e.to_string())?;
        let mut conditions = build_conditions(&input, &settings);
        // Paza înregistrării numără minutele în bucla agentului; aici alerta ei doar rămâne cum e.
        let recording_down = db
            .query_row("SELECT is_active FROM system_alert_states WHERE alert_key = ?1", [recording_guard::ALERT_KEY], |r| r.get::<_, i64>(0))
            .is_ok_and(|active| active != 0);
        if recording_down {
            conditions.extend(recording_condition(&settings));
        }
        let mut details = Vec::new();
        sync_conditions(&mut db, &conditions, settings.cooldown_minutes, now, Some(&mut details)).map_err(|e| e.to_string())?;
        db.execute("DELETE FROM system_alert_events WHERE created_at < ?1", [iso(Utc::now() - Span::days(30))])
            .map_err(|e| e.to_string())?;
        let mut statement = db
            .prepare(
                "SELECT alert_key, category, severity, title, message, first_seen_at, last_seen_at, last_alerted_at \
                 FROM system_alert_states WHERE is_active = 1 ORDER BY first_seen_at DESC",
            )
            .map_err(|e| e.to_string())?;
        let active = statement
            .query_map([], |r| {
                Ok(json!({"alert_key": r.get::<_, String>(0)?, "category": r.get::<_, String>(1)?,
                          "severity": r.get::<_, String>(2)?, "title": r.get::<_, String>(3)?,
                          "message": r.get::<_, String>(4)?, "first_seen_at": r.get::<_, Option<String>>(5)?,
                          "last_seen_at": r.get::<_, Option<String>>(6)?, "last_alerted_at": r.get::<_, Option<String>>(7)?}))
            })
            .map_err(|e| e.to_string())?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(|e| e.to_string())?;
        Ok(json!({"checked_at": crate::files::isoformat(now), "active_alerts": active, "events": details}))
    })
    .await
    .ok()
}

/// `cloud-server agent-snapshot`: o citire fără scrieri, pentru comparația cu Python.
pub async fn report(data: PathBuf, project: PathBuf) -> Value {
    let mut agent = Agent::new(data, project);
    let now = Utc::now();
    let snapshot = agent.collect(true).await;
    let policy = Policy::load(&agent.data.join("thermal-policy.json"));
    let processes = scan_processes();
    let services = agent.services(&processes, false).await;
    let network = agent.network(&snapshot, now, false);
    let storage_percent = storage_used_percent(&agent.data);
    let database = agent.data.join("cloud-in-buzunar.sqlite3");
    let input = AlertInput {
        services,
        battery: snapshot.battery.clone(),
        thermal: snapshot.thermal.clone(),
        storage_percent,
        network: network.clone(),
    };
    let conditions = blocking(move || {
        let db = Connection::open_with_flags(&database, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|e| e.to_string())?;
        let settings = load_settings(&db).map_err(|e| e.to_string())?;
        Ok(build_conditions(&input, &settings))
    })
    .await;
    let b = &snapshot.battery;
    let t = &snapshot.thermal;
    let mut running: Vec<_> = processes.running.into_iter().collect();
    running.sort();
    let conditions = match conditions {
        Ok(list) => json!(
            list.iter()
                .map(|c| json!({
                    "alert_key": c.key, "category": c.category, "severity": c.severity,
                    "title": c.title, "message": c.message,
                }))
                .collect::<Vec<_>>()
        ),
        Err(e) => json!({ "error": e }),
    };
    json!({
        "root_available": snapshot.root_ok,
        "cpu_usage_percent": snapshot.cpu,
        "gpu_usage_percent": snapshot.gpu,
        "storage_used_percent": storage_percent,
        "running": running,
        "battery": {
            "percentage": b.percentage, "temperature_c": b.temperature_c, "status": b.status,
            "plugged": b.plugged, "voltage_v": b.voltage_v, "current_a": b.current_a,
            "power_w": b.power_w, "charger_present": b.charger_present, "acc_resume": b.acc_resume,
            "charge_control": b.charge_control.map(|(d, l)| json!({"driver": d, "current_limit_percent": l})),
        },
        "thermal": {
            "severity": t.severity, "cpu_temperature_c": t.cpu_c, "gpu_temperature_c": t.gpu_c,
            "skin_temperature_c": t.skin_c, "sensors": t.sensors,
        },
        "level": thermal_level(&policy, b, t),
        "recovered": temperatures_recovered(&policy, b, t),
        "network": network.map(|n| json!({
            "stable_global": n.stable, "advertised_dns": n.advertised, "last_stable_global": n.last,
        })),
        "conditions": conditions,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECTIONED: &str = "__CLOUD_CPU_FIRST__\ncpu  100 0 100 700 100 0 0 0 0 0\n\
        __CLOUD_CPU_SECOND__\ncpu  150 0 150 750 150 0 0 0 0 0\n\
        __CLOUD_GPU__\nbusy=25 100\ncurrent=300000000\n\
        __CLOUD_BATTERY__\ncapacity=85\ntemp=312\nstatus=Charging\nvoltage_now=4310000\n\
        current_now=1000000\nlimit_samsung=100\nplugged=PLUGGED_USB\n\
        __CLOUD_THERMAL__\nsensor|cpu-0-0-usr|45600\nsensor|gpu-usr|51000\n\
        sensor|skin-therm|33100\nsensor|pm6150-tz|-274000\nsensor|bad|x\n\
        __CLOUD_THERMAL_SERVICE__\nIsStatusOverride: false\nThermal Status: 2\n\
        __CLOUD_IPV6__\n__CLOUD_FAILED__\n";

    fn policy() -> Policy {
        Policy::load(Path::new("/nonexistent/thermal-policy.json"))
    }

    #[test]
    fn parses_sectioned_root_output() {
        let s = split_sections(SECTIONED);
        let section = |n: &str| s.get(n).map(String::as_str).unwrap_or("");
        assert_eq!(cpu_usage(section("__CLOUD_CPU_FIRST__"), section("__CLOUD_CPU_SECOND__")), Some(50.0));
        assert_eq!(gpu_usage(&key_values(section("__CLOUD_GPU__"))), Some(25.0));
        let b = parse_battery(section("__CLOUD_BATTERY__"));
        assert_eq!(b.percentage, Some(85));
        assert_eq!(b.temperature_c, Some(31.2));
        assert_eq!(b.voltage_v, Some(4.31));
        assert_eq!(b.current_a, Some(1.0));
        assert_eq!(b.power_w, Some(4.31));
        assert_eq!(b.plugged.as_deref(), Some("PLUGGED_USB"));
        assert_eq!(b.charge_control, Some(("samsung", 100)));
        let t = parse_thermal(section("__CLOUD_THERMAL__"), section("__CLOUD_THERMAL_SERVICE__"));
        assert_eq!((t.cpu_c, t.gpu_c, t.skin_c, t.severity), (Some(45.6), Some(51.0), Some(33.1), Some(2)));
        assert_eq!(t.sensors, 3);
        assert!(s.get("__CLOUD_IPV6__").is_some_and(|t| t.contains(FAILED)));
    }

    #[test]
    fn battery_quirks_match_python() {
        let b = parse_battery("plugged=UNPLUGGED\nstatus=Full\ncurrent_now=0\ncurrent_avg=-350000\n");
        assert_eq!(b.plugged.as_deref(), Some("PLUGGED"));
        assert_eq!(b.current_a, Some(-0.35));
        assert_eq!(b.power_w, None);
        assert_eq!(parse_battery("limit_standard=40\n").charge_control, None);
        assert_eq!(normalize_temperature(Some(45600.0)), Some(45.6));
        assert_eq!(normalize_temperature(Some(36.0)), Some(36.0));
    }

    #[test]
    fn thermal_levels_match_python() {
        let p = policy();
        let b = |c: f64| Battery { temperature_c: Some(c), ..Default::default() };
        let none = Thermal::default();
        assert_eq!(thermal_level(&p, &Battery::default(), &none), "unknown");
        assert_eq!(thermal_level(&p, &b(36.0), &none), "normal");
        assert_eq!(thermal_level(&p, &b(40.0), &none), "warning");
        assert_eq!(thermal_level(&p, &b(43.0), &none), "critical");
        let hot_cpu = Thermal { cpu_c: Some(85.0), ..Default::default() };
        assert_eq!(thermal_level(&p, &b(30.0), &hot_cpu), "warning");
        let severe = Thermal { severity: Some(3), ..Default::default() };
        assert_eq!(thermal_level(&p, &Battery::default(), &severe), "critical");
        assert!(temperatures_recovered(&p, &b(37.5), &none));
        assert!(!temperatures_recovered(&p, &b(38.0), &none));
        assert!(!temperatures_recovered(&p, &Battery::default(), &none));
        assert_eq!(thermal_status("thermal status : 4"), Some(4));
        assert_eq!(thermal_status("ThermalStatus: 4"), None);
    }

    fn network(addresses: &str, dns: &[&str], last: Option<&str>) -> Network {
        let addresses = parse_addresses(addresses);
        Network {
            interface: "wlan0".into(),
            stable: stable_global(&addresses),
            addresses,
            advertised: dns.iter().map(|s| s.to_string()).collect(),
            last: last.map(str::to_owned),
        }
    }

    const ADDRESSES: &str = "29: wlan0: <UP>\n\
        inet6 2a0a:aaaa:1:fd00:1a2b:3c4d:5e6f:7081/64 scope global temporary dynamic\n\
        inet6 2a0a:aaaa:1:fd00:1211:22ff:fe33:4455/64 scope global dynamic mngtmpaddr\n\
        inet6 fe80::1211:22ff:fe33:4455/64 scope link\n";

    #[test]
    fn ipv6_conditions_match_python() {
        let n = network(ADDRESSES, &["2a0a:aaaa:1:fd00:1211:22ff:fe33:4455"], None);
        assert_eq!(n.stable, ["2a0a:aaaa:1:fd00:1211:22ff:fe33:4455"]);
        assert!(ipv6_conditions(&n).is_empty());
        let stale = network(ADDRESSES, &["2a0a:aaaa:2:5800:1211:22ff:fe33:4455", "2a10:50c0::ad1:ff"], None);
        let c = ipv6_conditions(&stale);
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].key, "network:ipv6-dns-stale");
        assert_eq!(
            c[0].message,
            "The router announces IPv6 DNS 2a0a:aaaa:2:5800:1211:22ff:fe33:4455, but the A70 now has 2a0a:aaaa:1:fd00:1211:22ff:fe33:4455. Update the primary DNS in the router, under Advanced → IPv6."
        );
        let missing = network("inet6 fe80::1211:22ff:fe33:4455/64 scope link\n", &[], Some("2a0a:aaaa:1:fd00::1"));
        let c = ipv6_conditions(&missing);
        assert_eq!(c[0].key, "network:ipv6-missing");
        assert!(c[0].message.starts_with("wlan0 no longer has a global IPv6 address (last: 2a0a:aaaa:1:fd00::1)."));
        assert!(!is_global(&"fd7a:115c:a1e0::10".parse().unwrap()));
        assert!(!is_global(&"2001:db8::1".parse().unwrap()));
    }

    #[test]
    fn advertised_dns_from_dumpsys() {
        let text = "NetworkAgentInfo{ ni{WIFI CONNECTED} network{100} lp{{InterfaceName: tun0 \
            LinkAddresses: [ 100.64.0.10/32 ] DnsAddresses: [ /100.100.100.100 ]}} \
            lp{{InterfaceName: wlan0 LinkAddresses: [ fe80::1/64,192.168.1.10/24 ] \
            DnsAddresses: [ /192.168.1.1,/2a0a:aaaa:1:fd00:1211:22ff:fe33:4455,/2a10:50c0::ad1:ff ] \
            Domains: null MTU: 0}}";
        assert_eq!(
            parse_advertised_dns(text, "wlan0"),
            ["2a0a:aaaa:1:fd00:1211:22ff:fe33:4455", "2a10:50c0::ad1:ff"]
        );
        assert!(parse_advertised_dns(text, "rmnet0").is_empty());
    }

    fn settings() -> Settings {
        Settings {
            enabled: true,
            alert_server: true,
            alert_charger: true,
            alert_battery: true,
            alert_thermal: true,
            alert_storage: true,
            alert_services: true,
            battery_low: 25.0,
            storage_warning: 90.0,
            thermal_warning: 42.0,
            cooldown_minutes: 60,
        }
    }

    #[test]
    fn alert_conditions_match_python() {
        let input = AlertInput {
            services: Services { aria2_down: true, ..Default::default() },
            battery: Battery {
                percentage: Some(9),
                temperature_c: Some(44.04),
                plugged: Some("UNPLUGGED".into()),
                status: Some("Discharging".into()),
                ..Default::default()
            },
            thermal: Thermal::default(),
            storage_percent: Some(97.5),
            network: None,
        };
        let c = build_conditions(&input, &settings());
        let keys: Vec<_> = c.iter().map(|c| c.key.as_str()).collect();
        assert_eq!(keys, ["service:aria2", "battery:low", "charger:unplugged", "thermal:high", "storage:full"]);
        assert_eq!(c[1].severity, "critical");
        assert_eq!(c[1].message, "The battery level is 9%.");
        assert_eq!(
            c[3].message,
            "The server phone exceeded the configured thermal threshold. The highest temperature read is 44.0 °C."
        );
        assert_eq!(c[4].message, "Storage usage is 97.5%.");
        let plugged = AlertInput {
            battery: Battery { plugged: Some("PLUGGED_USB".into()), status: Some("Discharging".into()), ..Default::default() },
            ..input.clone()
        };
        assert!(build_conditions(&plugged, &settings()).iter().any(|c| c.key == "charger:not-charging"));
        assert!(build_conditions(&input, &Settings { enabled: false, ..settings() }).is_empty());
        // ACC: încărcătorul e prezent, încărcarea e oprită intenționat între praguri.
        let acc = parse_battery(
            "capacity=76\nstatus=Discharging\nplugged=UNPLUGGED\ncharger_present=1\n\
             acc_capacity=0 101 60 80 false false\n",
        );
        assert!((acc.charger_present, acc.acc_resume) == (true, Some(60.0)));
        let held = AlertInput { battery: acc.clone(), ..input.clone() };
        assert!(!build_conditions(&held, &settings()).iter().any(|c| c.category == "charger"));
        let low = AlertInput { battery: Battery { percentage: Some(56), ..acc }, ..input.clone() };
        let keys: Vec<_> = build_conditions(&low, &settings()).into_iter().map(|c| c.key).collect();
        assert!(keys.contains(&"charger:not-charging".to_owned()));
        assert!(!keys.contains(&"charger:unplugged".to_owned()));
    }

    #[test]
    fn sync_matches_python_semantics() {
        let mut db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE system_alert_events (id INTEGER PRIMARY KEY AUTOINCREMENT, \
             alert_key TEXT NOT NULL, category TEXT NOT NULL, severity TEXT NOT NULL, \
             title TEXT NOT NULL, message TEXT NOT NULL, event_type TEXT NOT NULL, created_at TEXT NOT NULL);
             CREATE TABLE system_alert_states (alert_key TEXT PRIMARY KEY, category TEXT NOT NULL, \
             severity TEXT NOT NULL, title TEXT NOT NULL, message TEXT NOT NULL, is_active INTEGER NOT NULL, \
             first_seen_at TEXT NOT NULL, last_seen_at TEXT NOT NULL, last_alerted_at TEXT NOT NULL, resolved_at TEXT);",
        )
        .unwrap();
        let start = DateTime::parse_from_rfc3339("2026-12-16T20:00:00+00:00").unwrap().with_timezone(&Utc);
        let hot = [condition("thermal:high", "thermal", "warning", "High temperature", "x")];
        let at = |minutes| start + Span::minutes(minutes);
        let kinds = |events: Vec<(String, String)>| events.into_iter().map(|e| e.1).collect::<Vec<_>>();
        assert_eq!(kinds(sync_conditions(&mut db, &hot, 30, at(0), None).unwrap()), ["triggered"]);
        assert!(sync_conditions(&mut db, &hot, 30, at(1), None).unwrap().is_empty());
        assert_eq!(kinds(sync_conditions(&mut db, &hot, 30, at(30), None).unwrap()), ["repeated"]);
        assert_eq!(kinds(sync_conditions(&mut db, &[], 30, at(31), None).unwrap()), ["resolved"]);
        let (title, severity, active): (String, String, i64) = db
            .query_row(
                "SELECT e.title, e.severity, s.is_active FROM system_alert_events e \
                 JOIN system_alert_states s USING (alert_key) ORDER BY e.id DESC LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!((title.as_str(), severity.as_str(), active), ("Resolved: High temperature", "info", 0));
        let first_seen: String = db
            .query_row("SELECT first_seen_at FROM system_alert_states", [], |r| r.get(0))
            .unwrap();
        assert_eq!(first_seen, iso(at(0)));
    }

    #[test]
    fn autostart_flags() {
        let config = "START_AI=false\n  START_ARIA2 = TRUE \nSTART_AI_EXTRA=true\n";
        assert!(!autostart_flag(Some(config), "START_AI", true));
        assert!(autostart_flag(Some(config), "START_ARIA2", false));
        assert!(autostart_flag(None, "START_TRANSMISSION", true));
    }
}
