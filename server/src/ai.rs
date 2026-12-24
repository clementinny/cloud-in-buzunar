//! AI (etapa 7c): istoricul conversației și chatul, ca app/ai.py.
//!
//! Chatul e servit de Rust doar când llama-server rulează deja și răspunde la `/health`;
//! altfel cererea merge la Python înainte de orice scriere, iar Python pornește modelul
//! (`start_selected_model`). Pornirea, schimbarea și oprirea modelului rămân în Python.
//! Rust așteaptă răspunsul modelului (până la 300 s) fără să țină ocupat un fir Gunicorn.

use crate::files::{Files, User, blocking, error, find_user, isoformat, open, refresh};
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
use std::{path::Path, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

const SYSTEM_MESSAGE: &str = include_str!("ai_system_message.txt");
const MODEL_IDS: [(&str, &str); 2] = [("rapid", "qwen2.5-1.5b-instruct"), ("quality", "qwen2.5-3b-instruct")];

/// Portul llama-server; variabila de mediu e folosită doar de testul de comparație.
pub(crate) fn llama_port() -> u16 {
    crate::downloads::port("CLOUD_RUST_LLAMA_PORT", 8081)
}

enum Route {
    History,
    ClearHistory,
    Chat,
    Model,
}

fn parse(method: &Method, path: &str) -> Option<Route> {
    match (method.as_str(), path) {
        ("GET", "/api/ai/history") => Some(Route::History),
        ("DELETE", "/api/ai/history") => Some(Route::ClearHistory),
        ("POST", "/api/ai/chat") => Some(Route::Chat),
        ("POST", "/api/ai/model") => Some(Route::Model),
        _ => None,
    }
}

/// `list_ai_messages(user, limit)`: ultimele mesaje, în ordine cronologică.
fn recent(db: &rusqlite::Connection, user: i64, limit: i64) -> Option<Vec<(String, String, String)>> {
    let mut statement = db
        .prepare(
            "SELECT role, content, created_at FROM (SELECT id, role, content, created_at FROM ai_messages
             WHERE user_id = ?1 ORDER BY id DESC LIMIT ?2) ORDER BY id",
        )
        .ok()?;
    statement
        .query_map(params![user, limit], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .ok()?
        .collect::<Result<Vec<_>, _>>()
        .ok()
}

/// `mark_ai_activity()`: `last-activity` scris atomic, cu permisiuni 0600.
pub(crate) fn mark_activity(data: &Path) -> Option<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let directory = data.join("ai");
    std::fs::create_dir_all(&directory).ok()?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_secs_f64();
    let temporary = directory.join(format!(".last-activity.{}.rust", std::process::id()));
    let mut file = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&temporary).ok()?;
    std::io::Write::write_all(&mut file, format!("{now:.6}\n").as_bytes()).ok()?;
    drop(file);
    std::fs::rename(&temporary, directory.join("last-activity")).ok()
}

/// Modelul activ: cel care rulează (după numele fișierului din comandă), altfel cel salvat.
fn active_model_id(data: &Path, commands: &[String]) -> &'static str {
    let running = commands.iter().find_map(|command| {
        crate::status::MODELS.iter().find(|(.., file)| command.contains(file)).map(|(mode, ..)| *mode)
    });
    let stored = std::fs::read_to_string(data.join("ai").join("model-mode")).ok().map(|m| m.trim().to_owned());
    let mode = running
        .map(str::to_owned)
        .or(stored.filter(|m| MODEL_IDS.iter().any(|(mode, _)| mode == m)))
        .unwrap_or_else(|| "rapid".into());
    MODEL_IDS.iter().find(|(m, _)| *m == mode).map_or("qwen2.5-1.5b-instruct", |(_, id)| id)
}

/// `read_llama_response`: (cod HTTP, corp) sau `None` (conexiune sau timp depășit).
async fn llama_chat(payload: &Value) -> Option<(u16, Vec<u8>)> {
    let body = payload.to_string();
    let exchange = async {
        let port = llama_port();
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.ok()?;
        let head = format!(
            "POST /v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(head.as_bytes()).await.ok()?;
        stream.write_all(body.as_bytes()).await.ok()?;
        let mut response = Vec::new();
        stream.read_to_end(&mut response).await.ok()?;
        let end = response.windows(4).position(|w| w == b"\r\n\r\n")?;
        let head = String::from_utf8_lossy(&response[..end]).into_owned();
        let status = head.split_whitespace().nth(1)?.parse().ok()?;
        let chunked = head.lines().any(|l| {
            l.split_once(':').is_some_and(|(k, v)| k.trim().eq_ignore_ascii_case("transfer-encoding") && v.contains("chunked"))
        });
        let raw = response[end + 4..].to_vec();
        let body = if chunked { crate::downloads::decode_chunked(&raw)? } else { raw };
        Some((status, body))
    };
    tokio::time::timeout(Duration::from_secs(300), exchange).await.ok().flatten()
}

/// `result["choices"][0]["message"]["content"].strip()`, cu mesajele de eroare din Python.
fn reply_content(result: &Value) -> Result<String, String> {
    let choices = result.get("choices").ok_or("'choices'")?;
    let first = match choices {
        Value::Array(items) => items.first().ok_or("list index out of range")?,
        _ => return Err("Invalid AI response".into()),
    };
    let content = first.get("message").ok_or("'message'")?.get("content").ok_or("'content'")?;
    match content {
        Value::String(text) => Ok(text.trim().to_owned()),
        _ => Err("Invalid AI response".into()),
    }
}

fn validate(message: Option<&Value>) -> Option<Result<String, &'static str>> {
    let Some(Value::String(text)) = message else {
        return Some(Err("Message content must be text"));
    };
    if text.chars().any(|c| ('\u{1c}'..='\u{1f}').contains(&c)) {
        return None;
    }
    let text = text.trim();
    Some(if text.is_empty() {
        Err("Message cannot be empty")
    } else if text.chars().count() > 2000 {
        Err("Message is too long")
    } else {
        Ok(text.to_owned())
    })
}

async fn chat(files: &Arc<Files>, user: &User, payload: &Map<String, Value>) -> Option<Response> {
    let message = match validate(payload.get("message"))? {
        Ok(message) => message,
        Err(text) => return Some(error(StatusCode::BAD_REQUEST, text)),
    };
    let data = files.uploads.parent()?.to_path_buf();
    // `mark_ai_activity(); start_selected_model()`: modelul oprit e pornit acum (etapa 8c).
    mark_activity(&data);
    if let Err(problem) = crate::ai_runtime::start_selected(&data).await {
        return Some(error(StatusCode::SERVICE_UNAVAILABLE, &format!("The AI model could not start: {problem}")));
    }
    let commands: Vec<String> = crate::status::llama_pids().into_iter().map(|(_, command)| command).collect();
    let (db_path, user_id, text, worker_data) = (files.db.clone(), user.id, message.clone(), data.clone());
    let history = blocking(move || {
        mark_activity(&worker_data)?;
        let db = open(&db_path, true).ok()?;
        db.execute(
            "INSERT INTO ai_messages (user_id, role, content, created_at) VALUES (?1, 'user', ?2, ?3)",
            params![user_id, text, isoformat(Utc::now())],
        )
        .ok()?;
        recent(&db, user_id, 10)
    })
    .await;
    let Some(history) = history else {
        return Some(error(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error"));
    };
    let mut messages = vec![json!({"role": "system", "content": SYSTEM_MESSAGE.trim()})];
    messages.extend(history.into_iter().map(|(role, content, _)| json!({"role": role, "content": content})));
    let payload = json!({
        "model": active_model_id(&data, &commands), "messages": messages, "temperature": 0.2, "top_p": 0.8,
        "top_k": 20, "repeat_penalty": 1.05, "max_tokens": 256, "stream": false,
    });
    let unavailable = || Some(error(StatusCode::SERVICE_UNAVAILABLE, "AI service is unavailable"));
    let Some((status, body)) = llama_chat(&payload).await else {
        return unavailable();
    };
    if !(200..300).contains(&status) {
        return Some(error(StatusCode::SERVICE_UNAVAILABLE, &format!("AI service returned HTTP {status}")));
    }
    let Ok(result) = serde_json::from_slice::<Value>(&body) else {
        return unavailable();
    };
    let content = match reply_content(&result) {
        Ok(content) => content,
        Err(text) => return Some(error(StatusCode::SERVICE_UNAVAILABLE, &text)),
    };
    if content.is_empty() {
        // `append_ai_message` refuză textul gol: în Python, eroare 500 (mesajul utilizatorului rămâne salvat).
        return Some(error(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error"));
    }
    let (db_path, answer) = (files.db.clone(), content.clone());
    let saved = blocking(move || {
        open(&db_path, true)
            .ok()?
            .execute(
                "INSERT INTO ai_messages (user_id, role, content, created_at) VALUES (?1, 'assistant', ?2, ?3)",
                params![user_id, answer, isoformat(Utc::now())],
            )
            .ok()?;
        mark_activity(&data)
    })
    .await;
    if saved.is_none() {
        return Some(error(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error"));
    }
    let usage = result.get("usage").filter(|v| crate::downloads::truthy(v)).cloned().unwrap_or(json!({}));
    let timings = result.get("timings").filter(|v| crate::downloads::truthy(v)).cloned().unwrap_or(json!({}));
    Some(
        Json(json!({
            "message": {"role": "assistant", "content": content},
            "usage": {
                "prompt_tokens": usage.get("prompt_tokens").cloned().unwrap_or(json!(0)),
                "completion_tokens": usage.get("completion_tokens").cloned().unwrap_or(json!(0)),
                "tokens_per_second": timings.get("predicted_per_second").cloned().unwrap_or(json!(0)),
            },
        }))
        .into_response(),
    )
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
    let Some(user) = blocking(move || find_user(&*open(&db, false).ok()?, user_id)?).await.filter(|u| u.active) else {
        return Err(req);
    };
    let response = match route {
        Route::History | Route::ClearHistory => {
            let (db, id) = (files.db.clone(), user.id);
            let result = blocking(move || match route {
                Route::History => {
                    let messages = recent(&*open(&db, false).ok()?, id, 100)?
                        .into_iter()
                        .map(|(role, content, created)| json!({"role": role, "content": content, "created_at": created}))
                        .collect::<Vec<_>>();
                    Some(Json(json!({"messages": messages})).into_response())
                }
                _ => {
                    let deleted = open(&db, true).ok()?.execute("DELETE FROM ai_messages WHERE user_id = ?1", [id]).ok()?;
                    Some(Json(json!({"deleted": deleted})).into_response())
                }
            })
            .await;
            match result {
                Some(response) => response,
                None => return Err(req),
            }
        }
        Route::Model => {
            if user.role != "admin" {
                return Err(req);
            }
            let (parts, body) = crate::auth::buffer(req).await?;
            let Some(payload) = crate::auth::json_object(&parts.headers, &body) else {
                return Err(Request::from_parts(parts, Body::from(body)));
            };
            let data = match files.uploads.parent() {
                Some(data) => data.to_path_buf(),
                None => return Err(Request::from_parts(parts, Body::from(body))),
            };
            match payload.get("mode") {
                // Fără dosarul `ai/`, Python dă 500 doar când modelul rulează deja și scrie modul.
                Some(Value::String(mode))
                    if MODEL_IDS.iter().any(|(m, _)| m == mode)
                        && !data.join("ai").is_dir()
                        && crate::ai_runtime::already_running(&data, mode).await =>
                {
                    crate::fallback::server_error()
                }
                Some(Value::String(mode)) if MODEL_IDS.iter().any(|(m, _)| m == mode) => {
                    match crate::ai_runtime::switch(&data, mode).await {
                        Ok(status) => Json(status).into_response(),
                        Err(problem) => error(StatusCode::SERVICE_UNAVAILABLE, &problem),
                    }
                }
                // `mode not in MODEL_PROFILES` cu listă sau obiect: `TypeError`, deci 500.
                Some(Value::Array(_) | Value::Object(_)) => crate::fallback::server_error(),
                _ => error(StatusCode::BAD_REQUEST, "Mode must be rapid or quality"),
            }
        }
        Route::Chat => {
            let (parts, body) = crate::auth::buffer(req).await?;
            let Some(payload) = crate::auth::json_object(&parts.headers, &body) else {
                return Err(Request::from_parts(parts, Body::from(body)));
            };
            match chat(&files, &user, &payload).await {
                Some(response) => response,
                None => return Err(Request::from_parts(parts, Body::from(body))),
            }
        }
    };
    let mut response = response;
    refresh(&files, &session, now, &mut response);
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_rules() {
        assert_eq!(validate(Some(&json!("  salut  "))), Some(Ok("salut".into())));
        assert_eq!(validate(Some(&json!(5))), Some(Err("Message content must be text")));
        assert_eq!(validate(Some(&json!("ă".repeat(2001)))), Some(Err("Message is too long")));
        assert_eq!(reply_content(&json!({})), Err("'choices'".into()));
        assert_eq!(reply_content(&json!({"choices": []})), Err("list index out of range".into()));
        assert_eq!(reply_content(&json!({"choices": [{"message": {"content": " da "}}]})), Ok("da".into()));
        assert!(SYSTEM_MESSAGE.trim().starts_with("Rol:") && SYSTEM_MESSAGE.trim().ends_with("Bugatti.”"));
    }
}
