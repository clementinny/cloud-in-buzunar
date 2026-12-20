mod admin_archives;
mod agent;
mod ai;
mod auth;
mod db_init;
mod device;
mod downloads;
mod files;
mod media;
mod messages;
mod mime_table;
mod monitor;
mod schema_sql;
mod status;
mod watchers;
mod web;
use axum::{
    Json, Router,
    body::{Body, to_bytes},
    extract::{Request, State},
    http::{HeaderMap, StatusCode, Version, header},
    response::{Html, IntoResponse, Response},
    routing::get,
};
use chrono::Utc;
use hyper_util::{
    client::legacy::{Client, connect::HttpConnector},
    rt::TokioExecutor,
};
use serde_json::{Value, json};
use std::{env, path::PathBuf, sync::Arc, time::Duration};
use tokio::{net::TcpListener, sync::Semaphore, time::timeout};
use tower_http::services::ServeDir;

#[derive(Clone)]
struct Server {
    client: Client<HttpConnector, Body>,
    db: PathBuf,
    db_slots: Arc<Semaphore>,
    upstream: String,
    web: Option<Arc<web::Web>>,
    auth: Option<Arc<auth::Auth>>,
    files: Option<Arc<files::Files>>,
}

fn error(code: StatusCode, message: &str) -> Response {
    (code, Json(json!({"error":message}))).into_response()
}

// Do not let a client control the upstream authority or forward hop-by-hop fields.
fn strip_hop_headers(headers: &mut HeaderMap) {
    let extra: Vec<_> = headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(|v| v.trim().to_owned())
        .collect();
    for h in extra {
        headers.remove(h);
    }
    for h in [
        "connection",
        "keep-alive",
        "proxy-connection",
        "proxy-authorization",
        "proxy-authenticate",
        "te",
        "trailer",
        "transfer-encoding",
        "upgrade",
    ] {
        headers.remove(h);
    }
}

async fn legacy(s: &Server, mut req: Request) -> Response {
    let path = req.uri().path_and_query().map_or("/", |v| v.as_str());
    if !path.starts_with('/') {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let Ok(uri) = format!("{}{path}", s.upstream).parse() else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    *req.uri_mut() = uri;
    *req.version_mut() = Version::HTTP_11;
    strip_hop_headers(req.headers_mut());
    // Forward streaming request/response bodies, including Range and multipart uploads.
    match timeout(Duration::from_secs(900), s.client.request(req)).await {
        Ok(Ok(mut response)) => {
            strip_hop_headers(response.headers_mut());
            response.map(Body::new)
        }
        Ok(Err(_)) => error(StatusCode::BAD_GATEWAY, "Serviciul intern nu răspunde."),
        Err(_) => error(
            StatusCode::GATEWAY_TIMEOUT,
            "Serviciul intern a depășit timpul alocat.",
        ),
    }
}

async fn live() -> Json<Value> {
    Json(json!({"service":"CloudInBuzunar","runtime":"rust","status":"online"}))
}

async fn health(State(s): State<Server>) -> Response {
    // Readiness must not report a healthy server if the compatibility API is down.
    let check = async {
        let request = Request::builder()
            .uri("/api/health")
            .body(Body::empty())
            .unwrap();
        let response = legacy(&s, request).await;
        if response.status() != StatusCode::OK {
            return false;
        }
        let Ok(body) = to_bytes(response.into_body(), 4096).await else {
            return false;
        };
        serde_json::from_slice::<Value>(&body)
            .is_ok_and(|v| v["service"] == "CloudInBuzunar" && v["status"] == "online")
    };
    let ready = timeout(Duration::from_secs(3), check)
        .await
        .unwrap_or(false);
    let (code, status) = if ready {
        (StatusCode::OK, "online")
    } else {
        (StatusCode::SERVICE_UNAVAILABLE, "degraded")
    };
    (code,[(header::CACHE_CONTROL,"no-store")],Json(json!({
        "service":"CloudInBuzunar","runtime":"rust","status":status,"time":Utc::now().to_rfc3339()
    }))).into_response()
}

async fn dispatch(State(s): State<Server>, mut req: Request) -> Response {
    // Cookie-based requests retain the same Flask session and authorization rules.
    if req.headers().contains_key(header::AUTHORIZATION)
        && !req.headers().contains_key(header::COOKIE)
    {
        if let Some(action) = device::Action::parse(req.method(), req.uri().path()) {
            return device::handle(s, req, action).await;
        }
    }
    // Etapa 3: autentificarea; `Err` întoarce cererea neschimbată pentru Python.
    if let Some(auth) = &s.auth {
        if let Some(action) = auth::Action::parse(req.method(), req.uri().path()) {
            match auth::handle(auth.clone(), action, req).await {
                Ok(response) => return response,
                Err(original) => req = original,
            }
        }
    }
    // Etapa 4a: listări, descărcări și linkuri publice; `Err` întoarce cererea pentru Python.
    if let Some(files) = &s.files {
        match files::handle(files.clone(), req).await {
            Ok(response) => return response,
            Err(original) => req = original,
        }
    }
    // Etapa 7d: backup și migrare, partea de citire (liste, descărcări).
    if let Some(files) = &s.files {
        match admin_archives::handle(files.clone(), req).await {
            Ok(response) => return response,
            Err(original) => req = original,
        }
    }
    // Etapa 7c: AI (istoric și chat, când modelul rulează deja).
    if let Some(files) = &s.files {
        match ai::handle(files.clone(), req).await {
            Ok(response) => return response,
            Err(original) => req = original,
        }
    }
    // Etapa 7b: verificările web (listă, activare, ștergere).
    if let Some(files) = &s.files {
        match watchers::handle(files.clone(), req).await {
            Ok(response) => return response,
            Err(original) => req = original,
        }
    }
    // Etapa 7a: mesaje private (contacte, conversație, trimitere), criptate ca în Python.
    if let Some(files) = &s.files {
        match messages::handle(files.clone(), req).await {
            Ok(response) => return response,
            Err(original) => req = original,
        }
    }
    // Etapa 6b: descărcări (lista aria2 + Transmission, pauză, reluare, ștergere).
    if let Some(files) = &s.files {
        match downloads::handle(files.clone(), req).await {
            Ok(response) => return response,
            Err(original) => req = original,
        }
    }
    // Etapa 6a: biblioteca media (listă, redare, ștergere, încărcări).
    if let Some(files) = &s.files {
        match media::handle(files.clone(), req).await {
            Ok(response) => return response,
            Err(original) => req = original,
        }
    }
    // Etapa 5: Monitorul din browser (control, semnalizare, asociere, înregistrări).
    if let Some(files) = &s.files {
        match monitor::handle(files.clone(), req).await {
            Ok(response) => return response,
            Err(original) => req = original,
        }
    }
    // Etapa 2: rutele de citire cu sesiune Flask validă; restul cazurilor rămân la Python.
    if let Some(web) = &s.web {
        if let Some(route) = web::Route::parse(req.method(), req.uri().path(), req.uri().query()) {
            if let Some(cookie) = web::session_cookie(req.headers()) {
                let reply = web::handle(web.clone(), s.db.clone(), s.db_slots.clone(), route, cookie);
                if let Some(response) = reply.await {
                    return response;
                }
            }
        }
    }
    legacy(&s, req).await
}

const PAGES: [(&str, &str, &str); 7] = [
    ("/", "dashboard", "index"),
    ("/ai", "ai.ai_page", "ai"),
    ("/downloads", "downloads.downloads_page", "downloads"),
    ("/media", "media.media_page", "media"),
    ("/monitor", "monitor.monitor_page", "monitor"),
    (
        "/monitor/source",
        "monitor.monitor_source_page",
        "monitor_source",
    ),
    ("/watchers", "web_watchers.watchers_page", "watchers"),
];

fn public_page(name: &str) -> std::io::Result<String> {
    let mut html = std::fs::read_to_string(format!("app/templates/{name}.html"))?;
    for (path, endpoint, _) in PAGES.into_iter().chain([
        ("/messages", "messaging.messages_page", ""),
        ("/status", "system_status.system_status_page", ""),
    ]) {
        html = html.replace(&format!("{{{{ url_for('{endpoint}') }}}}"), path);
    }
    let marker = "{{ url_for('static', filename='";
    while let Some((before, tail)) = html.split_once(marker) {
        let Some((file, rest)) = tail.split_once("') }}") else {
            break;
        };
        html = format!("{before}/static/{file}{rest}");
    }
    // Jinja (keep_trailing_newline=False) elimină ultimul newline; răspunsul rămâne identic cu Flask.
    if html.ends_with('\n') {
        html.pop();
    }
    if html.contains("{{") || html.contains("{%") {
        return Err(std::io::Error::other(format!(
            "Unresolved template in {name}"
        )));
    }
    Ok(html)
}

#[tokio::main(worker_threads = 2)]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let data = env::var_os("CLOUD_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env::var_os("HOME").expect("HOME")).join("cloud-in-buzunar-data")
        });
    if env::args().nth(1).as_deref() == Some("init-database") {
        std::fs::create_dir_all(&data)?;
        db_init::ensure_session_key(&data).and_then(|_| db_init::initialize(&data).map_err(std::io::Error::other))?;
        return Ok(());
    }
    if env::args().nth(1).as_deref() == Some("agent-snapshot") {
        let report = agent::report(data, env::current_dir()?).await;
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }
    let port = env::var("CLOUD_RUST_PORT")
        .unwrap_or("8082".into())
        .parse::<u16>()?;
    let upstream = env::var("CLOUD_API_PORT")
        .unwrap_or("8080".into())
        .parse::<u16>()?;
    if port == upstream {
        return Err("Identical upstream and server port".into());
    }
    // Etapa 8a: baza și cheile sunt create sau actualizate de Rust, ca de Python la pornire.
    if let Err(problem) = std::fs::create_dir_all(&data)
        .and_then(|_| db_init::ensure_session_key(&data))
        .and_then(|_| db_init::initialize(&data).map_err(std::io::Error::other))
    {
        eprintln!("Baza de date nu a putut fi pregătită: {problem}");
    }
    let web = match (public_page("status"), public_page("messages")) {
        (Ok(status), Ok(messages)) => web::Web::load(&data, status, messages).map(Arc::new),
        _ => None,
    };
    status::mark_start();
    if let Ok(spec) = env::var("CLOUD_RUST_TEST_BATTERY") {
        agent::seed_battery(&spec);
    }
    if web.is_none() {
        eprintln!("Rutele web Rust sunt dezactivate: lipsește cheia sesiunii sau un șablon.");
    }
    let mut connector = HttpConnector::new();
    connector.set_connect_timeout(Some(Duration::from_secs(2)));
    let server = Server {
        client: Client::builder(TokioExecutor::new())
            .pool_max_idle_per_host(8)
            .retry_canceled_requests(false)
            .build(connector),
        db: data.join("cloud-in-buzunar.sqlite3"),
        db_slots: Arc::new(Semaphore::new(4)),
        upstream: format!("http://127.0.0.1:{upstream}"),
        files: web.clone().map(|web| {
            Arc::new(files::Files {
                web,
                db: data.join("cloud-in-buzunar.sqlite3"),
                uploads: data.join("uploads"),
            })
        }),
        auth: web.clone().map(|web| {
            Arc::new(auth::Auth {
                web,
                db: data.join("cloud-in-buzunar.sqlite3"),
                hashing: Arc::new(Semaphore::new(1)),
            })
        }),
        web,
    };
    let mut app = Router::new()
        .route("/api/health", get(health))
        .route("/api/live", get(live))
        .nest_service(
            "/static",
            ServeDir::new("app/static").append_index_html_on_directories(false),
        );
    for (path, _, name) in PAGES {
        let html = axum::body::Bytes::from(public_page(name)?);
        app = app.route(path, get(move || async move { Html(html) }));
    }
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)).await?;
    // Verificările periodice (etapa 1); watchdog-ul revine la Python fără heartbeat.
    if env::var("CLOUD_RUST_AGENT").map_or(true, |v| v != "false") {
        tokio::spawn(agent::run(data, env::current_dir()?));
    }
    eprintln!(
        "{} CloudInBuzunar Rust on {}",
        Utc::now(),
        listener.local_addr()?
    );
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    axum::serve(listener, app.fallback(dispatch).with_state(server))
        .with_graceful_shutdown(async move {
            term.recv().await;
        })
        .await?;
    Ok(())
}
