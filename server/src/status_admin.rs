//! Pagina de stare, scrierile (etapa 8b-1): setările alertelor, alerta de test, pornirea și
//! oprirea serviciilor (AI, aria2, Transmission) și protecția termică, ca app/reliability_alerts.py,
//! app/system_status.py, app/service_control.py și app/thermal_guardian.py.

use crate::files::{Files, blocking, error, find_user, isoformat, open, refresh};
use axum::{
    Json,
    body::Body,
    extract::Request,
    http::{Method, StatusCode},
    response::{IntoResponse, Response},
};
use chrono::Utc;
use rusqlite::params;
use serde_json::{Map, Value, json};
use std::{
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

enum Route {
    AlertSettings,
    AlertTest,
    Service(String),
    TransmissionService,
    Policy,
    Resources,
    Power,
    ChargeLimit,
    AlertCheck,
}

fn parse(method: &Method, path: &str) -> Option<Route> {
    if *method == Method::GET {
        return match path {
            "/api/system/resources" => Some(Route::Resources),
            "/api/system/power" => Some(Route::Power),
            _ => None,
        };
    }
    if *method != Method::POST {
        return None;
    }
    match path {
        "/api/system/power/charge-limit" => Some(Route::ChargeLimit),
        "/api/system/alerts/check" => Some(Route::AlertCheck),
        "/api/system/alerts/settings" => Some(Route::AlertSettings),
        "/api/system/alerts/test" => Some(Route::AlertTest),
        "/api/system/power/policy" => Some(Route::Policy),
        "/api/downloads/transmission/service" => Some(Route::TransmissionService),
        _ => {
            let id = path.strip_prefix("/api/system/resources/services/")?;
            (!id.is_empty() && !id.contains(['/', '%'])).then(|| Route::Service(id.to_owned()))
        }
    }
}

// ------------------------------------------------------------- alerte

const BOOLEAN_FIELDS: [&str; 7] =
    ["enabled", "alert_server", "alert_charger", "alert_battery", "alert_thermal", "alert_storage", "alert_services"];
const INTEGER_FIELDS: [(&str, i64, i64); 3] =
    [("battery_low_percent", 5, 80), ("storage_warning_percent", 50, 99), ("cooldown_minutes", 5, 1440)];

pub(crate) fn alert_settings(db: &rusqlite::Connection) -> Option<Value> {
    db.query_row(
        "SELECT enabled, alert_server, alert_charger, alert_battery, alert_thermal, alert_storage, alert_services,
                battery_low_percent, storage_warning_percent, thermal_warning_c, cooldown_minutes, updated_at
         FROM system_alert_settings WHERE id = 1",
        [],
        |r| {
            let mut value = Map::new();
            for (index, field) in BOOLEAN_FIELDS.iter().enumerate() {
                value.insert((*field).into(), json!(r.get::<_, i64>(index)? != 0));
            }
            value.insert("battery_low_percent".into(), json!(r.get::<_, i64>(7)?));
            value.insert("storage_warning_percent".into(), json!(r.get::<_, i64>(8)?));
            value.insert("thermal_warning_c".into(), json!(r.get::<_, f64>(9)?));
            value.insert("cooldown_minutes".into(), json!(r.get::<_, i64>(10)?));
            value.insert("updated_at".into(), json!(r.get::<_, String>(11)?));
            Ok(Value::Object(value))
        },
    )
    .ok()
}

/// `validate_alert_settings`. Python parcurge câmpurile booleene ca mulțime (ordine aleatorie);
/// cu mai multe câmpuri greșite, Rust raportează primul în ordinea fixă (etapa 8g).
fn validate_alerts(payload: &Map<String, Value>) -> Option<Result<(Vec<bool>, Vec<i64>, f64), String>> {
    let fields: std::collections::BTreeSet<&str> = BOOLEAN_FIELDS
        .iter()
        .copied()
        .chain(INTEGER_FIELDS.iter().map(|(name, ..)| *name))
        .chain(["thermal_warning_c"])
        .collect();
    if payload.len() != fields.len() || payload.keys().any(|key| !fields.contains(key.as_str())) {
        return Some(Err("Configurația alertelor este incompletă sau invalidă.".into()));
    }
    let wrong: Vec<&str> = BOOLEAN_FIELDS.iter().copied().filter(|f| !payload[*f].is_boolean()).collect();
    match wrong.len() {
        0 => {}
        _ => return Some(Err(format!("Câmpul {} trebuie să fie boolean.", wrong[0]))),
    }
    let booleans = BOOLEAN_FIELDS.iter().map(|f| payload[*f].as_bool().unwrap_or(false)).collect();
    let mut integers = Vec::new();
    for (name, minimum, maximum) in INTEGER_FIELDS {
        match payload[name].as_i64() {
            Some(value) if payload[name].is_i64() && (minimum..=maximum).contains(&value) => integers.push(value),
            _ => return Some(Err(format!("Câmpul {name} trebuie să fie între {minimum} și {maximum}."))),
        }
    }
    let thermal = match &payload["thermal_warning_c"] {
        Value::Number(number) => number.as_f64().filter(|v| (30.0..=60.0).contains(v)),
        _ => None,
    };
    let Some(thermal) = thermal else {
        return Some(Err("Câmpul thermal_warning_c trebuie să fie între 30 și 60.".into()));
    };
    Some(Ok((booleans, integers, thermal)))
}

fn save_alerts(files: &Files, payload: &Map<String, Value>) -> Option<Response> {
    let (booleans, integers, thermal) = match validate_alerts(payload)? {
        Ok(values) => values,
        Err(message) => return Some(error(StatusCode::BAD_REQUEST, &message)),
    };
    let db = open(&files.db, true).ok()?;
    db.execute(
        "UPDATE system_alert_settings SET enabled = ?1, alert_server = ?2, alert_charger = ?3, alert_battery = ?4,
             alert_thermal = ?5, alert_storage = ?6, alert_services = ?7, battery_low_percent = ?8,
             storage_warning_percent = ?9, thermal_warning_c = ?10, cooldown_minutes = ?11, updated_at = ?12
         WHERE id = 1",
        params![
            booleans[0] as i64, booleans[1] as i64, booleans[2] as i64, booleans[3] as i64, booleans[4] as i64,
            booleans[5] as i64, booleans[6] as i64, integers[0], integers[1], thermal, integers[2],
            isoformat(Utc::now())
        ],
    )
    .ok()?;
    let settings = alert_settings(&db)?;
    Some(Json(json!({"settings": settings, "message": "Configurația alertelor a fost salvată."})).into_response())
}

fn test_alert(files: &Files) -> Option<Response> {
    let (key, category, severity, title, message) = (
        "test:manual",
        "test",
        "info",
        "Alertă de test CloudInBuzunar",
        "Canalul de notificări funcționează și dispozitivul poate prelua alerta.",
    );
    let db = open(&files.db, true).ok()?;
    db.execute(
        "INSERT INTO system_alert_events (alert_key, category, severity, title, message, event_type, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, 'test', ?6)",
        params![key, category, severity, title, message, isoformat(Utc::now())],
    )
    .ok()?;
    Some(
        (
            StatusCode::CREATED,
            Json(json!({"id": db.last_insert_rowid(), "alert_key": key, "category": category,
                        "severity": severity, "title": title, "message": message})),
        )
            .into_response(),
    )
}

// ---------------------------------------------------------- servicii

/// `read_boolean_setting`: `NUME = true|false` (fără diferență între litere mari și mici).
/// `None`: fișierul există, dar nu poate fi citit (Python: ServiceControlError).
fn read_setting(config: &Path, name: &str, default: bool) -> Option<bool> {
    let text = match std::fs::read_to_string(config) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(default),
        Err(_) => return None,
    };
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim().eq_ignore_ascii_case(name) {
            match value.trim().to_ascii_lowercase().as_str() {
                "true" => return Some(true),
                "false" => return Some(false),
                _ => {}
            }
        }
    }
    Some(default)
}

/// `write_boolean_setting`: înlocuiește prima linie `NUME=...` (cu liniile goale de dinainte,
/// pe care `^\s*` din Python le înghite) sau adaugă la final; scriere atomică, 0600.
fn write_setting(config: &Path, name: &str, enabled: bool) -> std::io::Result<()> {
    let existing = match std::fs::read_to_string(config) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    let replacement = format!("{name}={}", if enabled { "true" } else { "false" });
    let mut starts = vec![0];
    starts.extend(existing.match_indices('\n').map(|(i, _)| i + 1));
    let lines: Vec<(usize, &str)> = starts
        .iter()
        .filter(|&&s| s <= existing.len())
        .map(|&s| (s, existing[s..].split('\n').next().unwrap_or("")))
        .collect();
    let matches = |line: &str| {
        line.trim_start().strip_prefix(name).is_some_and(|rest| rest.trim_start().starts_with('='))
    };
    let updated = match lines.iter().position(|(_, line)| matches(line)) {
        Some(index) => {
            let mut first = index;
            while first > 0 && lines[first - 1].1.trim().is_empty() {
                first -= 1;
            }
            let (start, end) = (lines[first].0, lines[index].0 + lines[index].1.len());
            format!("{}{replacement}{}", &existing[..start], &existing[end..])
        }
        None => {
            let separator = if existing.is_empty() { "" } else { "\n" };
            format!("{}{separator}{replacement}\n", existing.trim_end_matches('\n'))
        }
    };
    let directory = config.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(directory)?;
    let mut random = [0u8; 6];
    std::io::Read::read_exact(&mut std::fs::File::open("/dev/urandom")?, &mut random)?;
    let suffix: String = random.iter().map(|b| format!("{b:02x}")).collect();
    let temporary = directory.join(format!(".autostart-{suffix}"));
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)
        .and_then(|mut file| std::io::Write::write_all(&mut file, updated.as_bytes()))
        .and_then(|_| std::fs::rename(&temporary, config));
    if written.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    written
}

/// Scriptul de servicii; variabila de mediu e folosită doar de testul de comparație.
fn service_manager() -> PathBuf {
    std::env::var_os("CLOUD_RUST_SERVICE_MANAGER")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("scripts/cloud-services.sh"))
}

/// `set_managed_service_enabled` / `set_transmission_enabled`. `Ok(None)`: configurația nu poate
/// fi citită (Python ar da 500, înainte de orice scriere), deci răspunde Python.
async fn set_service(data: &Path, service: &str, enabled: bool) -> Result<Option<bool>, String> {
    let (setting, start, stop, display, default, start_timeout) = match service {
        "ai" => ("START_AI", "ai-start", "ai-stop", "AI-ul local", false, 75),
        "aria2" => ("START_ARIA2", "aria2-start", "aria2-stop", "aria2", true, 75),
        _ => ("START_TRANSMISSION", "transmission-start", "transmission-stop", "Transmission", true, 25),
    };
    let config = data.join("autostart.conf");
    let Some(previous) = read_setting(&config, setting, default) else {
        return Ok(None);
    };
    let action = if enabled { "pornit" } else { "oprit" };
    let failed = || format!("{display} nu a putut fi {action}.");
    if write_setting(&config, setting, enabled).is_err() {
        return Err("Configurația serviciilor nu poate fi salvată.".into());
    }
    let command = if enabled { start } else { stop };
    let limit = Duration::from_secs(if enabled { start_timeout } else { 25 });
    let run = tokio::process::Command::new(service_manager())
        .arg(command)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .status();
    let ok = matches!(tokio::time::timeout(limit, run).await, Ok(Ok(status)) if status.success());
    if !ok {
        if enabled {
            let _ = write_setting(&config, setting, previous);
        }
        return Err(failed());
    }
    Ok(Some(enabled))
}

async fn service(files: &Files, route: &Route, payload: &Map<String, Value>) -> Option<Response> {
    let Some(Value::Bool(enabled)) = payload.get("enabled") else {
        return Some(error(StatusCode::BAD_REQUEST, "Câmpul enabled trebuie să fie boolean."));
    };
    let id = match route {
        Route::Service(id) => id.as_str(),
        _ => "transmission",
    };
    if !matches!(id, "ai" | "aria2" | "transmission") {
        return Some(error(StatusCode::NOT_FOUND, "Serviciul nu poate fi controlat de aici."));
    }
    let data = files.uploads.parent()?;
    let enabled = match set_service(data, id, *enabled).await {
        Ok(Some(enabled)) => enabled,
        Ok(None) => return None,
        Err(message) => return Some(error(StatusCode::SERVICE_UNAVAILABLE, &message)),
    };
    let display = match id {
        "ai" => "AI-ul local",
        "aria2" => "aria2",
        _ => "Transmission",
    };
    let message = format!("{display} a fost {}.", if enabled { "pornit" } else { "oprit" });
    Some(match route {
        Route::Service(_) => Json(json!({"id": id, "enabled": enabled, "message": message})).into_response(),
        _ => Json(json!({"enabled": enabled, "message": message})).into_response(),
    })
}

// ------------------------------------------------------ protecție termică

const POLICY_KEYS: [&str; 8] = [
    "enabled",
    "warning_temperature_c",
    "critical_temperature_c",
    "recovery_temperature_c",
    "stop_ai",
    "stop_transmission",
    "stop_aria2_on_critical",
    "charge_limit_percent",
];

/// `get_thermal_policy()`: valorile implicite, suprascrise de cele din `thermal-policy.json`.
pub(crate) fn thermal_policy(data: &Path) -> Map<String, Value> {
    let mut policy = Map::new();
    for (key, value) in POLICY_KEYS.iter().zip([
        json!(true),
        json!(40.0),
        json!(43.0),
        json!(37.5),
        json!(true),
        json!(true),
        json!(true),
        Value::Null,
    ]) {
        policy.insert((*key).into(), value);
    }
    let stored = std::fs::read_to_string(data.join("thermal-policy.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok());
    if let Some(Value::Object(stored)) = stored {
        for key in POLICY_KEYS {
            if let Some(value) = stored.get(key) {
                policy.insert(key.into(), value.clone());
            }
        }
    }
    policy
}

fn threshold(value: &Value) -> Option<f64> {
    value.as_f64()
}

/// `validate_thermal_policy` pentru câmpurile din formular; `None`: forme pe care `float()`
/// din Python le acceptă altfel (text, `true`), deci răspunde Python.
fn validate_policy(data: &Path, payload: &Map<String, Value>) -> Option<Result<Map<String, Value>, String>> {
    let mut policy = thermal_policy(data);
    for name in ["enabled", "stop_ai", "stop_transmission", "stop_aria2_on_critical"] {
        if let Some(value) = payload.get(name) {
            if !value.is_boolean() {
                return Some(Err(format!("Câmpul {name} trebuie să fie boolean.")));
            }
            policy.insert(name.into(), value.clone());
        }
    }
    for name in ["warning_temperature_c", "critical_temperature_c", "recovery_temperature_c"] {
        if let Some(value) = payload.get(name) {
            // `float(value)`: numere, booleene și text numeric.
            let number = match value {
                Value::Number(number) => number.as_f64()?,
                Value::Bool(flag) => f64::from(u8::from(*flag)),
                Value::String(text) => match python_float(text) {
                    Some(number) => number,
                    None => return Some(Err(format!("Câmpul {name} trebuie să fie numeric."))),
                },
                Value::Null | Value::Array(_) | Value::Object(_) => {
                    return Some(Err(format!("Câmpul {name} trebuie să fie numeric.")));
                }
            };
            let rounded = crate::downloads::round1(number);
            policy.insert(name.into(), json!(rounded));
            if !(30.0..=55.0).contains(&rounded) {
                return Some(Err("Pragurile termice trebuie să fie între 30 și 55 °C.".into()));
            }
        }
    }
    let (recovery, warning, critical) = (
        threshold(&policy["recovery_temperature_c"])?,
        threshold(&policy["warning_temperature_c"])?,
        threshold(&policy["critical_temperature_c"])?,
    );
    if !(recovery < warning && warning < critical) {
        return Some(Err(
            "Pragul de revenire trebuie să fie sub avertizare, iar avertizarea sub pragul critic.".into(),
        ));
    }
    // După verificarea pragurilor, ca în Python: `int(charge_limit)` și 80/85/100.
    if let Some(value) = payload.get("charge_limit_percent") {
        let stored = if value.is_null() {
            Value::Null
        } else {
            match crate::files::py_int_value(Some(value)) {
                Ok(limit) if [80, 85, 100].contains(&limit) => json!(limit),
                Ok(_) => return Some(Err("Limita de încărcare trebuie să fie 80, 85 sau 100%.".into())),
                Err(()) => return Some(Err("Limita de încărcare este invalidă.".into())),
            }
        };
        policy.insert("charge_limit_percent".into(), stored);
    }
    Some(Ok(policy))
}

/// `float(text)` din Python: spații în jur, `_` între cifre, `inf`/`nan`.
fn python_float(text: &str) -> Option<f64> {
    let trimmed = crate::html_text::strip(text);
    let bytes = trimmed.as_bytes();
    let underscores_ok = bytes.iter().enumerate().all(|(i, b)| {
        *b != b'_' || (i > 0 && i + 1 < bytes.len() && bytes[i - 1].is_ascii_digit() && bytes[i + 1].is_ascii_digit())
    });
    if !underscores_ok || trimmed.is_empty() {
        return None;
    }
    trimmed.replace('_', "").parse::<f64>().ok()
}

/// `atomic_write_json(POLICY_FILE, policy)`; `None`: valori compuse (răspunde Python).
fn write_policy(data: &Path, policy: &Map<String, Value>) -> Option<std::io::Result<()>> {
    if policy.values().any(|value| value.is_array() || value.is_object()) {
        return None;
    }
    let lines: Vec<String> = POLICY_KEYS
        .iter()
        .map(|key| format!("  {}: {}", serde_json::to_string(key).unwrap_or_default(), policy[*key]))
        .collect();
    let text = format!("{{\n{}\n}}\n", lines.join(",\n"));
    let mut random = [0u8; 6];
    if std::io::Read::read_exact(&mut std::fs::File::open("/dev/urandom").ok()?, &mut random).is_err() {
        return None;
    }
    let suffix: String = random.iter().map(|b| format!("{b:02x}")).collect();
    let temporary = data.join(format!(".thermal-policy-{suffix}"));
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)
        .and_then(|mut file| std::io::Write::write_all(&mut file, text.as_bytes()))
        .and_then(|_| std::fs::rename(&temporary, data.join("thermal-policy.json")));
    if written.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    Some(written)
}

/// `get_guardian_status()`.
fn guardian(data: &Path) -> Value {
    let state = std::fs::read_to_string(data.join("runtime").join("thermal-guardian.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    let mut suspended: Vec<String> = std::fs::read_dir(data.join("runtime").join("thermal-suspended"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.metadata().is_ok_and(|m| m.is_file()))
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    suspended.sort();
    json!({
        "level": state.get("level").cloned().unwrap_or(json!("unknown")),
        "message": state.get("message").cloned().unwrap_or(json!("Guardianul nu a înregistrat încă nicio verificare.")),
        "checked_at": state.get("checked_at").cloned().unwrap_or(Value::Null),
        "suspended_services": suspended,
        "last_error": state.get("last_error").cloned().unwrap_or(Value::Null),
    })
}

async fn resources(files: &Files) -> Option<Response> {
    let data = files.uploads.parent()?.to_path_buf();
    let (mut payload, power) = crate::sensors::background(&data, 0.3, true).await;
    let battery = &power["battery"];
    let temperature = battery["temperature_c"].clone();
    payload["temperature"] = json!({"available": !temperature.is_null(), "celsius": temperature, "health": battery["health"]});
    Some(Json(payload).into_response())
}

async fn power(files: &Files) -> Option<Response> {
    let data = files.uploads.parent()?.to_path_buf();
    let mut payload = crate::sensors::power().await;
    payload["policy"] = Value::Object(thermal_policy(&data));
    payload["guardian"] = guardian(&data);
    Some(Json(payload).into_response())
}

async fn charge_limit(files: &Files, payload: &Map<String, Value>) -> Option<Response> {
    if payload.len() != 1 || !payload.contains_key("limit_percent") {
        return Some(error(StatusCode::BAD_REQUEST, "Limita de încărcare este invalidă."));
    }
    let limit = match &payload["limit_percent"] {
        Value::Number(n) if n.is_i64() => n.as_i64()?,
        _ => return None,
    };
    let data = files.uploads.parent()?.to_path_buf();
    let snapshot = crate::sensors::power().await;
    let control = &snapshot["battery"]["charge_control"];
    if control["supported"] != json!(true) {
        return Some(error(StatusCode::CONFLICT, "Kernelul nu expune o limită de încărcare compatibilă."));
    }
    let driver = control["driver"].as_str()?.to_owned();
    let applied = match crate::sensors::apply_charge_limit(&driver, limit).await {
        Ok(applied) => applied,
        Err(message) => return Some(error(StatusCode::SERVICE_UNAVAILABLE, &message)),
    };
    let mut update = Map::new();
    update.insert("charge_limit_percent".into(), json!(applied));
    let policy = match validate_policy(&data, &update) {
        Some(Ok(policy)) => policy,
        Some(Err(message)) => return Some(error(StatusCode::SERVICE_UNAVAILABLE, &message)),
        None => return Some(error(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error")),
    };
    match write_policy(&data, &policy) {
        Some(Ok(())) => {}
        _ => return Some(error(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error")),
    }
    Some(
        Json(json!({"limit_percent": applied, "policy": policy,
                    "message": format!("Limita de încărcare a fost setată la {applied}%.")}))
        .into_response(),
    )
}

fn save_policy(files: &Files, payload: &Map<String, Value>) -> Option<Response> {
    let allowed = [
        "enabled",
        "warning_temperature_c",
        "critical_temperature_c",
        "recovery_temperature_c",
        "stop_ai",
        "stop_transmission",
        "stop_aria2_on_critical",
    ];
    if payload.keys().any(|key| !allowed.contains(&key.as_str())) {
        return Some(error(StatusCode::BAD_REQUEST, "Configurația conține câmpuri necunoscute."));
    }
    let data = files.uploads.parent()?;
    let policy = match validate_policy(data, payload)? {
        Ok(policy) => policy,
        Err(message) => return Some(error(StatusCode::BAD_REQUEST, &message)),
    };
    // `atomic_write_json`: indent=2, ensure_ascii=False, newline final, 0600, cheile în ordinea
    // din DEFAULT_POLICY (serde_json le-ar sorta). Valori compuse (fișier modificat de mână): Python.
    if policy.values().any(|value| value.is_array() || value.is_object()) {
        return None;
    }
    let lines: Vec<String> = POLICY_KEYS
        .iter()
        .map(|key| format!("  {}: {}", serde_json::to_string(key).unwrap_or_default(), policy[*key]))
        .collect();
    let text = format!("{{\n{}\n}}\n", lines.join(",\n"));
    let mut random = [0u8; 6];
    std::io::Read::read_exact(&mut std::fs::File::open("/dev/urandom").ok()?, &mut random).ok()?;
    let suffix: String = random.iter().map(|b| format!("{b:02x}")).collect();
    let temporary = data.join(format!(".thermal-policy-{suffix}"));
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)
        .and_then(|mut file| std::io::Write::write_all(&mut file, text.as_bytes()))
        .and_then(|_| std::fs::rename(&temporary, data.join("thermal-policy.json")));
    if written.is_err() {
        let _ = std::fs::remove_file(&temporary);
        return Some(error(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error"));
    }
    Some(Json(json!({"policy": policy, "message": "Protecția a fost salvată."})).into_response())
}

/// `Err(req)`: cererea merge la Python, neschimbată.
pub async fn handle(files: Arc<Files>, req: Request) -> Result<Response, Request> {
    let Some(route) = parse(req.method(), req.uri().path()) else {
        return Err(req);
    };
    let now = Utc::now();
    let Some(session) = files.web.session(req.headers(), now) else {
        return Err(req);
    };
    let (db, user_id) = (files.db.clone(), session.user_id);
    let user = blocking(move || find_user(&open(&db, false).ok()?, user_id)?).await;
    if !user.is_some_and(|u| u.active && u.role == "admin") {
        return Err(req);
    }
    match route {
        Route::Resources | Route::Power | Route::AlertCheck => {
            let response = match route {
                Route::Resources => resources(&files).await,
                Route::Power => power(&files).await,
                _ => {
                    let data = files.uploads.parent().map(Path::to_path_buf);
                    let project = std::env::current_dir().ok();
                    match (data, project) {
                        (Some(data), Some(project)) => crate::agent::check_now(data, project).await.map(|v| Json(v).into_response()),
                        _ => None,
                    }
                }
            };
            let Some(mut response) = response else {
                return Err(req);
            };
            refresh(&files, &session, now, &mut response);
            return Ok(response);
        }
        _ => {}
    }
    let (parts, body) = crate::auth::buffer(req).await?;
    let payload = crate::auth::json_object(&parts.headers, &body);
    let response = match (&route, payload) {
        (Route::ChargeLimit, Some(payload)) => charge_limit(&files, &payload).await,
        (Route::AlertTest, _) => {
            let worker = files.clone();
            blocking(move || test_alert(&worker)).await
        }
        (_, None) => None,
        (Route::AlertSettings, Some(payload)) => {
            let worker = files.clone();
            blocking(move || save_alerts(&worker, &payload)).await
        }
        (Route::Policy, Some(payload)) => {
            let worker = files.clone();
            blocking(move || save_policy(&worker, &payload)).await
        }
        (route, Some(payload)) => service(&files, route, &payload).await,
    };
    let Some(mut response) = response else {
        return Err(Request::from_parts(parts, Body::from(body)));
    };
    refresh(&files, &session, now, &mut response);
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setting_file_rules() {
        let dir = std::env::temp_dir().join(format!("cloud-settings-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let config = dir.join("autostart.conf");
        assert_eq!(read_setting(&config, "START_AI", false), Some(false));
        write_setting(&config, "START_AI", true).unwrap();
        assert_eq!(std::fs::read_to_string(&config).unwrap(), "START_AI=true\n");
        std::fs::write(&config, "A=1\n\n\nSTART_AI = false # x\nB=2").unwrap();
        write_setting(&config, "START_AI", true).unwrap();
        assert_eq!(std::fs::read_to_string(&config).unwrap(), "A=1\nSTART_AI=true\nB=2");
        std::fs::write(&config, "A=1\n\n").unwrap();
        write_setting(&config, "START_ARIA2", false).unwrap();
        assert_eq!(std::fs::read_to_string(&config).unwrap(), "A=1\nSTART_ARIA2=false\n");
        assert_eq!(read_setting(&config, "start_aria2", true), Some(false));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
