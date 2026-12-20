//! Gestionarea modelului AI (etapa 8c), ca app/ai_runtime.py: pornirea llama-server cu modelul
//! ales, oprirea, schimbarea rapid/calitate cu revenire la modelul vechi și oprirea la inactivitate.
//! Folosit de `POST /api/ai/model`, de chat (când modelul e oprit) și de `cloud-server ai <comandă>`.

use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

static SWITCH_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn llama_server() -> PathBuf {
    std::env::var_os("CLOUD_RUST_LLAMA_SERVER")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/data/data/com.termux/files/usr/bin/llama-server"))
}

fn model_file(mode: &str) -> Option<&'static str> {
    crate::status::MODELS.iter().find(|(m, ..)| *m == mode).map(|(.., file)| *file)
}

fn model_path(data: &Path, mode: &str) -> Option<PathBuf> {
    Some(data.join("models").join(model_file(mode)?))
}

fn stored_mode(data: &Path) -> String {
    std::fs::read_to_string(data.join("ai").join("model-mode"))
        .ok()
        .map(|m| m.trim().to_owned())
        .filter(|m| model_file(m).is_some())
        .unwrap_or_else(|| "rapid".into())
}

fn running_mode() -> Option<String> {
    crate::status::llama_pids().into_iter().find_map(|(_, command)| {
        crate::status::MODELS.iter().find(|(.., file)| command.contains(file)).map(|(mode, ..)| mode.to_string())
    })
}

fn active_mode(data: &Path) -> String {
    running_mode().unwrap_or_else(|| stored_mode(data))
}

fn write_mode(data: &Path, mode: &str) {
    let _ = std::fs::write(data.join("ai").join("model-mode"), format!("{mode}\n"));
}

fn ensure_directories(data: &Path) {
    let _ = std::fs::create_dir_all(data.join("ai"));
    let _ = std::fs::create_dir_all(data.join("logs"));
}

/// `stop_server()`.
pub async fn stop(data: &Path) -> Result<(), String> {
    for (pid, _) in crate::status::llama_pids() {
        unsafe {
            libc::kill(pid as i32, libc::SIGTERM);
        }
    }
    let deadline = Instant::now() + Duration::from_secs(12);
    while !crate::status::llama_pids().is_empty() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    if !crate::status::llama_pids().is_empty() {
        return Err("The current AI model did not stop cleanly".into());
    }
    let _ = std::fs::remove_file(data.join("ai").join("llama-server.pid"));
    Ok(())
}

/// `start_server(mode)`: pornește llama-server într-o sesiune proprie și așteaptă `/health`.
pub async fn start(data: &Path, mode: &str) -> Result<u32, String> {
    use std::os::unix::process::CommandExt;
    ensure_directories(data);
    let path = model_path(data, mode).ok_or("Unknown AI mode")?;
    if !path.is_file() {
        return Err(format!("Model file not found: {}", path.display()));
    }
    let server = llama_server();
    if !server.is_file() {
        return Err(format!("llama-server not found: {}", server.display()));
    }
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(data.join("logs").join("llama-server.log"))
        .map_err(|e| e.to_string())?;
    let errors = log.try_clone().map_err(|e| e.to_string())?;
    let port = crate::ai::llama_port().to_string();
    let threads = if mode == "rapid" { "3" } else { "2" };
    let mut command = std::process::Command::new(&server);
    command
        .args(["--model", path.to_str().ok_or("Model file not found")?, "--host", "127.0.0.1", "--port", &port])
        .args(["--ctx-size", "2048", "--threads", threads, "--parallel", "1"])
        .stdin(std::process::Stdio::null())
        .stdout(log)
        .stderr(errors);
    // `start_new_session=True`: llama-server supraviețuiește repornirii serverului web.
    unsafe {
        command.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let mut child = command.spawn().map_err(|e| e.to_string())?;
    let pid = child.id();
    let _ = std::fs::write(data.join("ai").join("llama-server.pid"), format!("{pid}\n"));
    let deadline = Instant::now() + Duration::from_secs(60);
    let outcome = loop {
        if let Ok(Some(_)) = child.try_wait() {
            break Err("llama-server stopped while loading the model".to_string());
        }
        if crate::agent::ai_healthy().await {
            crate::ai::mark_activity(data);
            break Ok(pid);
        }
        if Instant::now() >= deadline {
            unsafe {
                libc::kill(pid as i32, libc::SIGTERM);
            }
            break Err("AI model loading timed out".into());
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    };
    // Procesul copil e așteptat separat, ca să nu rămână proces „zombie” când se oprește.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    outcome
}

async fn status(data: &Path) -> Value {
    crate::status::ai_runtime(data).await.unwrap_or(Value::Null)
}

/// `switch_model(mode)`.
pub async fn switch(data: &Path, mode: &str) -> Result<Value, String> {
    if model_file(mode).is_none() {
        return Err("Mode must be rapid or quality".into());
    }
    let path = model_path(data, mode).ok_or("Unknown AI mode")?;
    if !path.is_file() {
        return Err(format!("Model file not found: {}", path.display()));
    }
    let _guard = SWITCH_LOCK.lock().await;
    let previous = active_mode(data);
    if running_mode().as_deref() == Some(mode) && crate::agent::ai_healthy().await {
        write_mode(data, mode);
        return Ok(status(data).await);
    }
    stop(data).await?;
    if let Err(problem) = start(data, mode).await {
        let mut rollback = String::new();
        if previous != mode {
            rollback = match start(data, &previous).await {
                Ok(_) => {
                    write_mode(data, &previous);
                    " Previous model was restored.".into()
                }
                Err(_) => " Previous model could not be restored.".into(),
            };
        }
        return Err(format!("{problem}.{rollback}"));
    }
    write_mode(data, mode);
    Ok(status(data).await)
}

/// Modelul cerut există, rulează deja și răspunde: `switch_model` doar scrie modul.
pub(crate) async fn already_running(data: &Path, mode: &str) -> bool {
    model_path(data, mode).is_some_and(|p| p.is_file()) && running_mode().as_deref() == Some(mode) && crate::agent::ai_healthy().await
}

/// `start_selected_model()`.
pub async fn start_selected(data: &Path) -> Result<Value, String> {
    ensure_directories(data);
    if !crate::status::llama_pids().is_empty() && crate::agent::ai_healthy().await {
        crate::ai::mark_activity(data);
        return Ok(status(data).await);
    }
    if !crate::status::llama_pids().is_empty() {
        stop(data).await?;
    }
    start(data, &stored_mode(data)).await?;
    Ok(status(data).await)
}

fn idle_timeout(data: &Path) -> i64 {
    let mut configured = None;
    for line in std::fs::read_to_string(data.join("autostart.conf")).unwrap_or_default().lines() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((name, value)) = line.split_once('=') {
            if name.trim() == "AI_IDLE_TIMEOUT_MINUTES" {
                configured = Some(value.trim().to_owned());
            }
        }
    }
    match configured.and_then(|v| v.parse::<i64>().ok()) {
        Some(0) => 0,
        Some(m) if (1..=24 * 60).contains(&m) => m,
        _ => 15,
    }
}

fn last_activity(data: &Path) -> Option<f64> {
    std::fs::read_to_string(data.join("ai").join("last-activity")).ok()?.trim().parse().ok()
}

fn now_seconds() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

/// `stop_server_if_idle()`.
pub async fn stop_if_idle(data: &Path) -> Result<Value, String> {
    let timeout = idle_timeout(data);
    if timeout == 0 {
        return Ok(json!({"action": "disabled", "idle_timeout_minutes": 0}));
    }
    if crate::status::llama_pids().is_empty() {
        return Ok(json!({"action": "already-stopped", "idle_timeout_minutes": timeout}));
    }
    if !crate::agent::ai_healthy().await {
        return Ok(json!({"action": "unhealthy", "idle_timeout_minutes": timeout}));
    }
    let now = now_seconds();
    let Some(last) = last_activity(data) else {
        crate::ai::mark_activity(data);
        return Ok(json!({"action": "initialized", "idle_timeout_minutes": timeout}));
    };
    let idle = (now - last).max(0.0);
    if idle < (timeout * 60) as f64 {
        return Ok(json!({"action": "active", "idle_timeout_minutes": timeout, "idle_seconds": idle as i64}));
    }
    {
        let _guard = SWITCH_LOCK.lock().await;
        if let Some(latest) = last_activity(data) {
            if now - latest < (timeout * 60) as f64 {
                return Ok(json!({"action": "active", "idle_timeout_minutes": timeout,
                                 "idle_seconds": (now - latest).max(0.0) as i64}));
            }
        }
        stop(data).await?;
    }
    Ok(json!({"action": "stopped", "idle_timeout_minutes": timeout, "idle_seconds": idle as i64}))
}

/// `cloud-server ai <start|stop|status|idle-check|switch MODE>`, ca `python -m app.ai_runtime`.
pub async fn command(data: &Path, arguments: &[String]) -> i32 {
    let result = match arguments.first().map(String::as_str) {
        Some("start") => start_selected(data).await,
        Some("stop") => match stop(data).await {
            Ok(()) => Ok(status(data).await),
            Err(e) => Err(e),
        },
        Some("status") => Ok(status(data).await),
        Some("idle-check") => stop_if_idle(data).await,
        Some("switch") if arguments.len() == 2 && model_file(&arguments[1]).is_some() => switch(data, &arguments[1]).await,
        _ => {
            eprintln!("Folosire: cloud-server ai start|stop|status|idle-check|switch rapid|quality");
            return 2;
        }
    };
    match result {
        Ok(value) => {
            println!("{value}");
            0
        }
        Err(error) => {
            println!("Error: {error}");
            1
        }
    }
}
