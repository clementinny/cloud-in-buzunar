mod admin_archives;
mod agent;
mod ai;
mod ai_runtime;
mod album_share;
mod albums;
mod ask;
mod auth;
mod backup;
mod dav;
mod day;
mod db;
mod db_init;
mod device;
mod downloads;
mod fallback;
mod files;
mod flask_routes;
mod honeypot;
mod html_tables;
mod html_text;
mod jpeg;
mod kit;
mod live;
mod logs;
mod media;
mod messages;
mod migrate;
mod multipart;
mod mime_table;
mod mirror;
mod mirror_root;
mod monitor;
mod photos;
mod push;
mod quake;
mod recording_guard;
mod recordings;
mod robot;
mod room;
mod schema_sql;
mod sensors;
mod screen;
mod search;
mod speech;
mod status;
mod status_admin;
mod thumbs;
mod urlsplit;
mod users;
mod watch_fetch;
mod watchers;
mod web;
mod ws;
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
    /// Etapa 8g: fără Python; cererile netratate primesc răspunsul din fallback.rs.
    standalone: bool,
    web: Option<Arc<web::Web>>,
    auth: Option<Arc<auth::Auth>>,
    files: Option<Arc<files::Files>>,
    pages: Arc<Vec<(&'static str, axum::body::Bytes)>>,
    login: axum::body::Bytes,
}

/// Cererea vine din afară, prin Caddy (care pune întotdeauna `X-Forwarded-For`).
fn from_outside(headers: &HeaderMap) -> bool {
    headers.contains_key("x-forwarded-for")
}

/// Pagini HTML care cer autentificare: vizitatorii fără sesiune văd doar formularul de login.
fn is_page(path: &str) -> bool {
    PAGES.iter().any(|(page, ..)| *page == path) || matches!(path, "/status" | "/messages")
}

/// Sesiune Flask validă pentru un utilizator activ.
async fn signed_in(s: &Server, headers: &HeaderMap) -> bool {
    let Some(web) = &s.web else {
        return false;
    };
    let Some(session) = web.session(headers, Utc::now()) else {
        return false;
    };
    let db = s.db.clone();
    files::blocking(move || files::find_user(&*files::open(&db, false).ok()?, session.user_id)?)
        .await
        .is_some_and(|user| user.active)
}

fn private_html(body: axum::body::Bytes) -> Response {
    (
        [(header::CACHE_CONTROL, "private, no-store"), (header::VARY, "Cookie")],
        Html(body),
    )
        .into_response()
}

/// Fișierele din `app/static`, doar pentru utilizatorii autentificați (arată funcțiile serverului).
async fn static_file(req: Request) -> Response {
    let rest = req.uri().path().strip_prefix("/static").unwrap_or("/").to_owned();
    let query = req.uri().query().map(|q| format!("?{q}")).unwrap_or_default();
    let (mut parts, body) = req.into_parts();
    let Ok(uri) = format!("{rest}{query}").parse() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    parts.uri = uri;
    match ServeDir::new("app/static").append_index_html_on_directories(false).try_call(Request::from_parts(parts, body)).await {
        Ok(response) => response.map(Body::new),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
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

/// Etapa 8g: ce mai ajunge la Python, ca să știm ce lipsește din Rust. Doar metoda, primele trei
/// segmente ale căii (cifrele înlocuite cu N, fără nume de fișiere sau interogare) și codul.
fn note_fallback(method: &axum::http::Method, path: &str, status: u16) {
    let shape: Vec<String> = path
        .split('/')
        .skip(1)
        .take(3)
        .map(|segment| {
            if segment.bytes().all(|b| b.is_ascii_digit()) && !segment.is_empty() {
                "N".to_owned()
            } else if segment.len() > 40 || segment.contains('.') {
                "X".to_owned()
            } else {
                segment.to_owned()
            }
        })
        .collect();
    let line = format!("{} {method} /{} {status}\n", Utc::now().format("%Y-%m-%dT%H:%M:%SZ"), shape.join("/"));
    let log = env::var_os("CLOUD_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env::var_os("HOME").unwrap_or_default()).join("cloud-in-buzunar-data"))
        .join("logs")
        .join("python-fallback.log");
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(log) {
        use std::io::Write as _;
        let _ = file.write_all(line.as_bytes());
    }
}

async fn legacy(s: &Server, mut req: Request) -> Response {
    if s.standalone {
        let (method, original) = (req.method().clone(), req.uri().path().to_owned());
        let mut response = fallback::respond(s.files.clone(), req).await;
        // Un caz pe care Rust nu îl reproduce încă: rămâne în jurnal, ca să fie acoperit.
        if response.headers_mut().remove("x-rust-unsupported").is_some() {
            note_fallback(&method, &original, response.status().as_u16());
        }
        return response;
    }
    let (method, original) = (req.method().clone(), req.uri().path().to_owned());
    let response = forward(s, req_take(&mut req)).await;
    note_fallback(&method, &original, response.status().as_u16());
    response
}

fn req_take(req: &mut Request) -> Request {
    std::mem::replace(req, Request::new(Body::empty()))
}

async fn forward(s: &Server, mut req: Request) -> Response {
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
        Ok(Err(_)) => error(StatusCode::BAD_GATEWAY, "The internal service is not responding."),
        Err(_) => error(
            StatusCode::GATEWAY_TIMEOUT,
            "The internal service timed out.",
        ),
    }
}

async fn live(headers: HeaderMap) -> Json<Value> {
    // Din afară nu se spune ce server e; scripturile locale verifică `runtime`.
    if from_outside(&headers) {
        return Json(json!({"status":"online"}));
    }
    Json(json!({"service":"CloudInBuzunar","runtime":"rust","status":"online"}))
}

async fn health(State(s): State<Server>, headers: HeaderMap) -> Response {
    let outside = from_outside(&headers);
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
    let ready = s.standalone || timeout(Duration::from_secs(3), check).await.unwrap_or(false);
    let (code, status) = if ready {
        (StatusCode::OK, "online")
    } else {
        (StatusCode::SERVICE_UNAVAILABLE, "degraded")
    };
    let body = if outside {
        json!({"status":status})
    } else {
        json!({"service":"CloudInBuzunar","runtime":"rust","status":status,"time":Utc::now().to_rfc3339()})
    };
    (code,[(header::CACHE_CONTROL,"no-store")],Json(body)).into_response()
}

async fn dispatch(State(s): State<Server>, mut req: Request) -> Response {
    // Honeypot: căi pe care le caută doar scanerele; nicio rută reală nu se potrivește.
    match honeypot::handle(req).await {
        Ok(response) => return response,
        Err(original) => req = original,
    }
    if let Some(files) = &s.files {
        match honeypot::admin(files.clone(), req).await {
            Ok(response) => return response,
            Err(original) => req = original,
        }
        // Notificări prin Firebase și „cineva a aprins ecranul”: numai în Rust, fără echivalent Python.
        match push::handle(files.clone(), req).await {
            Ok(response) => return response,
            Err(original) => req = original,
        }
        match photos::handle(files.clone(), req).await {
            Ok(response) => return response,
            Err(original) => req = original,
        }
        match dav::handle(files.clone(), req).await {
            Ok(response) => return response,
            Err(original) => req = original,
        }
        match dav::keys(files.clone(), req).await {
            Ok(response) => return response,
            Err(original) => req = original,
        }
        match live::handle(files.clone(), req).await {
            Ok(response) => return response,
            Err(original) => req = original,
        }
        match thumbs::handle(files.clone(), req).await {
            Ok(response) => return response,
            Err(original) => req = original,
        }
        match albums::handle(files.clone(), req).await {
            Ok(response) => return response,
            Err(original) => req = original,
        }
        match ask::handle(files.clone(), req).await {
            Ok(response) => return response,
            Err(original) => req = original,
        }
        match day::handle(files.clone(), req).await {
            Ok(response) => return response,
            Err(original) => req = original,
        }
        match room::handle(files.clone(), req).await {
            Ok(response) => return response,
            Err(original) => req = original,
        }
        match robot::handle(files.clone(), req).await {
            Ok(response) => return response,
            Err(original) => req = original,
        }
        match search::handle(files.clone(), req).await {
            Ok(response) => return response,
            Err(original) => req = original,
        }
        match album_share::handle(files.clone(), req).await {
            Ok(response) => return response,
            Err(original) => req = original,
        }
        match quake::admin(files.clone(), req).await {
            Ok(response) => return response,
            Err(original) => req = original,
        }
        match screen::handle(files.clone(), req).await {
            Ok(response) => return response,
            Err(original) => req = original,
        }
        if let Some(auth) = &s.auth {
            match mirror::handle(files, auth, req).await {
                Ok(response) => return response,
                Err(original) => req = original,
            }
        }
    }
    // Paginile și fișierele statice arată ce poate serverul: doar pentru utilizatorii autentificați.
    if req.method() == axum::http::Method::GET {
        let path = req.uri().path().to_owned();
        let is_static = path.starts_with("/static/");
        if is_static || is_page(&path) {
            if !signed_in(&s, req.headers()).await {
                return if is_static { StatusCode::NOT_FOUND.into_response() } else { private_html(s.login.clone()) };
            }
            if is_static {
                return static_file(req).await;
            }
            if let Some((_, html)) = s.pages.iter().find(|(page, _)| *page == path) {
                return private_html(html.clone());
            }
        }
    }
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
    // Etapa 8b-1: setări de alertă, alertă de test, servicii pornite/oprite, protecția termică.
    if let Some(files) = &s.files {
        match status_admin::handle(files.clone(), req).await {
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
        match recordings::handle(files.clone(), req).await {
            Ok(response) => return response,
            Err(original) => req = original,
        }
    }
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

/// Below the two seconds that `restart_rust` in cloud-services.sh waits before starting again.
const STOP_WITHIN: Duration = Duration::from_millis(1500);

const PAGES: [(&str, &str, &str); 12] = [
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
    ("/mirror", "mirror", "mirror"),
    ("/photos", "photos", "photos"),
    ("/day", "day", "day"),
    ("/room", "room", "room"),
    ("/robot", "robot", "robot"),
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
    if env::args().nth(1).as_deref() == Some("mirror-root") {
        // Pornit prin `su` de mirror.rs; nu are treabă cu datele serverului.
        let arguments: Vec<String> = env::args().skip(2).collect();
        std::process::exit(mirror_root::command(&arguments));
    }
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
    if env::args().nth(1).as_deref() == Some("html-text") {
        // Pentru testul de paritate: textul vizibil (ca `normalize_page_content`) al intrării.
        use std::io::Read as _;
        let mut raw = String::new();
        let _ = std::io::stdin().read_to_string(&mut raw);
        let kind = env::args().nth(2).unwrap_or_default();
        print!("{}", html_text::normalize(&raw, &kind));
        return Ok(());
    }
    if let Some(tool) = env::args().nth(1).filter(|t| t == "backup" || t == "migrate") {
        let arguments: Vec<String> = env::args().skip(2).collect();
        let code = if tool == "backup" { backup::command(&data, &arguments) } else { migrate::command(&data, &arguments) };
        std::process::exit(code);
    }
    if env::args().nth(1).as_deref() == Some("user") {
        let arguments: Vec<String> = env::args().skip(2).collect();
        std::process::exit(users::command(&data, &arguments));
    }
    if env::args().nth(1).as_deref() == Some("kit") {
        let arguments: Vec<String> = env::args().skip(2).collect();
        std::process::exit(kit::command(&data, &arguments));
    }
    if env::args().nth(1).as_deref() == Some("ai") {
        let arguments: Vec<String> = env::args().skip(2).collect();
        std::process::exit(ai_runtime::command(&data, &arguments).await);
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
        eprintln!("The database could not be prepared: {problem}");
    }
    let standalone = env::var("CLOUD_RUST_STANDALONE").is_ok_and(|v| v == "true" || v == "1");
    if standalone {
        if let Err(problem) = db_init::first_message_key(&data) {
            eprintln!("Messages: {problem}");
        }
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
        eprintln!("The Rust web routes are disabled: the session key or a template is missing.");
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
        standalone,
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
        pages: Arc::new(
            PAGES
                .iter()
                .map(|(path, _, name)| Ok((*path, axum::body::Bytes::from(public_page(name)?))))
                .collect::<std::io::Result<Vec<_>>>()?,
        ),
        login: axum::body::Bytes::from(std::fs::read_to_string("app/templates/login.html")?),
    };
    let app = Router::new().route("/api/health", get(health)).route("/api/live", get(live));
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)).await?;
    honeypot::start(&data);
    push::start(&data);
    speech::start(&data);
    quake::start(&data);
    live::start(&data);
    dav::start(&data);
    albums::start(&data);
    room::start(&data);
    robot::start(&data);
    photos::clean_up(&data);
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
    let stopping = Arc::new(tokio::sync::Notify::new());
    let stop = stopping.clone();
    let serving = axum::serve(listener, app.fallback(dispatch).with_state(server)).with_graceful_shutdown(async move {
        term.recv().await;
        live::close();
        stop.notify_one();
    });
    // Requests in progress may finish, but not for ever: a paused video keeps its connection open,
    // and until this process ends its agent and decoys run next to those of the new one.
    tokio::select! {
        ended = serving => ended?,
        _ = async {
            stopping.notified().await;
            tokio::time::sleep(STOP_WITHIN).await;
        } => {}
    }
    Ok(())
}
