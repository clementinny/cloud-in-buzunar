//! Răspunsurile pentru cererile pe care modulele Rust nu le tratează (etapa 8g), în locul
//! trimiterii la Flask: aceleași rute (flask_routes.rs, generat din `app.url_map`), aceleași
//! reguli de autorizare (401, 403, golirea sesiunii) și paginile 404/405 din werkzeug.

use crate::files::{Files, blocking, find_user, open, refresh};
use axum::{
    extract::Request,
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use chrono::Utc;
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Auth {
    Public,
    Login,
    Admin,
    WatcherAdmin,
    Source,
    Device,
}

/// O regulă werkzeug: segmente literale, `<int:x>`, `<path:x>`, `<x>` / `<string:x>`.
fn matches(rule: &str, path: &str) -> bool {
    let mut rule_parts = rule.split('/');
    let mut path_parts = path.split('/');
    loop {
        match (rule_parts.next(), path_parts.next()) {
            (None, None) => return true,
            (Some(r), Some(p)) if r.starts_with("<path:") => {
                let rest: Vec<&str> = std::iter::once(p).chain(path_parts.by_ref()).collect();
                return !rest.join("/").is_empty() && rule_parts.next().is_none();
            }
            (Some(r), Some(p)) if r.starts_with("<int:") => {
                if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
                    return false;
                }
            }
            (Some(r), Some(p)) if r.starts_with('<') => {
                if p.is_empty() {
                    return false;
                }
            }
            (Some(r), Some(p)) if r == p => {}
            _ => return false,
        }
    }
}

fn werkzeug_page(code: u16, name: &str, description: &str) -> Response {
    let body = format!(
        "<!doctype html>\n<html lang=en>\n<title>{code} {name}</title>\n<h1>{name}</h1>\n<p>{description}</p>\n"
    );
    let status = StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (status, [(header::CONTENT_TYPE, "text/html; charset=utf-8")], body).into_response()
}

/// Pagina werkzeug pentru o excepție netratată în Flask (de exemplu `TypeError` la o listă).
pub(crate) fn server_error() -> Response {
    werkzeug_page(
        500,
        "Internal Server Error",
        "The server encountered an internal error and was unable to complete your request. Either the server is overloaded or there is an error in the application.",
    )
}

/// `RequestedRangeNotSatisfiable(length)` din werkzeug.
pub(crate) fn range_not_satisfiable(length: i64) -> Response {
    let mut response = werkzeug_page(416, "Requested Range Not Satisfiable", "The server cannot provide the requested range.");
    if let Ok(value) = HeaderValue::from_str(&format!("bytes */{length}")) {
        response.headers_mut().insert(header::CONTENT_RANGE, value);
    }
    response
}

pub(crate) fn forbidden() -> Response {
    werkzeug_page(
        403,
        "Forbidden",
        "You don&#39;t have the permission to access the requested resource. It is either read-protected or not readable by the server.",
    )
}

/// Mesajul Flask pentru un corp care nu e obiect JSON, pe rutele care îl verifică primul.
fn body_rule(method: &str, rule: &str) -> Option<&'static str> {
    const EXPECTED: &str = "Expected JSON body";
    Some(match (method, rule) {
        ("POST", "/api/ai/model" | "/api/ai/chat" | "/api/admin/backups/<string:backup_name>/restore" | "/api/downloads")
        | ("POST", "/api/auth/login" | "/api/auth/register" | "/api/media/uploads" | "/api/messages/conversations/<int:contact_id>")
        | ("POST", "/api/monitor/devices/pair" | "/api/monitor/source/arm" | "/api/monitor/source/poll" | "/api/monitor/control")
        | ("POST", "/api/monitor/recordings/control" | "/api/monitor/offer" | "/api/monitor/heartbeat" | "/api/monitor/answer")
        | ("POST", "/api/monitor/viewer/heartbeat" | "/api/shares" | "/api/folders" | "/api/admin/vaults/<int:user_id>/folders")
        | ("PATCH", "/api/entries/<path:relative_path>" | "/api/admin/vaults/<int:user_id>/entries/<path:relative_path>") => EXPECTED,
        ("POST", "/api/downloads/transmission/service" | "/api/system/resources/services/<string:service_id>") => {
            "Câmpul enabled trebuie să fie boolean."
        }
        ("POST", "/api/admin/migrations/<string:migration_name>/restore") => "Corpul cererii trebuie să fie JSON.",
        ("POST", "/api/system/alerts/feed/ack") => "Lista evenimentelor este invalidă.",
        ("POST", "/api/system/alerts/device-event") => "Evenimentul dispozitivului este invalid.",
        ("POST", "/api/system/power/policy") => "Configurația termică este invalidă.",
        ("POST", "/api/system/power/charge-limit") => "Limita de încărcare este invalidă.",
        ("POST", "/api/system/alerts/settings") => "Configurația alertelor este incompletă sau invalidă.",
        ("PATCH", "/api/watchers/<int:watcher_id>/enabled") => "Starea urmăririi este invalidă.",
        ("POST", "/api/watchers") => "Datele urmăririi sunt invalide.",
        _ => return None,
    })
}

pub(crate) fn not_found() -> Response {
    werkzeug_page(
        404,
        "Not Found",
        "The requested URL was not found on the server. If you entered the URL manually please check your spelling and try again.",
    )
}

fn json_error(status: StatusCode, message: &str) -> Response {
    let mut response = crate::files::error(status, message);
    response.headers_mut().insert(header::VARY, HeaderValue::from_static("Cookie"));
    response
}

fn clear_cookie(response: &mut Response) {
    response.headers_mut().append(
        header::SET_COOKIE,
        HeaderValue::from_static("cloud_in_buzunar_session=; Expires=Thu, 01 Jan 1970 00:00:00 GMT; Max-Age=0; HttpOnly; Path=/; SameSite=Lax"),
    );
}

/// Ruta Flask a cererii: `Ok((regulă, auth))`, `Err(Some(metode))` (405) sau `Err(None)` (404).
pub(crate) fn route(method: &str, path: &str) -> Result<(&'static str, Auth), Option<Vec<&'static str>>> {
    let decoded = crate::files::percent_decode(path, false).unwrap_or_else(|| path.to_owned());
    let method = if method == "HEAD" { "GET" } else { method };
    let mut allowed: Vec<&'static str> = Vec::new();
    for (rule, methods, auth) in crate::flask_routes::ROUTES {
        if matches(rule, &decoded) {
            if methods.contains(&method) {
                // `/api/shares` verifică singur sesiunea, ca `require_login`.
                let auth = if rule.starts_with("/api/shares") { Auth::Login } else { *auth };
                return Ok((rule, auth));
            }
            allowed.extend(methods.iter());
        }
    }
    if allowed.is_empty() {
        return Err(None);
    }
    allowed.extend(["HEAD", "OPTIONS"]);
    allowed.sort();
    allowed.dedup();
    Err(Some(allowed))
}

enum Session {
    /// Fără sesiune validă (sau fără `user_id`).
    Missing,
    /// Sesiune a unui utilizator șters sau dezactivat: Flask o golește.
    Gone,
    User(crate::files::User, crate::web::Session),
}

/// `Body` nu e `Sync`: se primesc doar antetele, ca viitorul să rămână `Send`.
async fn session(files: &Arc<Files>, headers: axum::http::HeaderMap) -> Session {
    let Some(session) = files.web.session(&headers, Utc::now()) else {
        return Session::Missing;
    };
    let (db, user_id) = (files.db.clone(), session.user_id);
    match blocking(move || find_user(&open(&db, false).ok()?, user_id)).await {
        Some(Some(user)) if user.active => Session::User(user, session),
        _ => Session::Gone,
    }
}

fn bearer_device(files: &Files, headers: &axum::http::HeaderMap) -> bool {
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|t| !t.is_empty());
    let Some(token) = token else {
        return false;
    };
    let Ok(db) = open(&files.db, true) else {
        return false;
    };
    let found: Option<(i64, String, bool)> = db
        .query_row(
            "SELECT monitor_devices.id, users.role, users.is_active FROM monitor_devices
             JOIN users ON users.id = monitor_devices.user_id
             WHERE monitor_devices.token_hash = ?1 AND monitor_devices.revoked_at IS NULL",
            [crate::files::sha256_hex(token)],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .ok();
    match found {
        Some((id, role, true)) if role == "admin" => {
            let _ = db.execute(
                "UPDATE monitor_devices SET last_seen_at = ?1 WHERE id = ?2",
                rusqlite::params![crate::files::isoformat(Utc::now()), id],
            );
            true
        }
        _ => false,
    }
}

/// Răspunsul fără Python pentru o cerere pe care niciun modul Rust nu a tratat-o.
pub(crate) async fn respond(files: Option<Arc<Files>>, req: Request) -> Response {
    let method = req.method().as_str().to_owned();
    let (rule, auth) = match route(&method, req.uri().path()) {
        Ok(found) => found,
        Err(None) => return not_found(),
        Err(Some(allowed)) => {
            let mut response = werkzeug_page(405, "Method Not Allowed", "The method is not allowed for the requested URL.");
            if let Ok(value) = HeaderValue::from_str(&allowed.join(", ")) {
                response.headers_mut().insert(header::ALLOW, value);
            }
            return response;
        }
    };
    let Some(files) = files else {
        return json_error(StatusCode::SERVICE_UNAVAILABLE, "Serviciul nu este disponibil.");
    };
    let unauthenticated = |gone: bool, clear_always: bool| {
        let mut response = json_error(StatusCode::UNAUTHORIZED, "Authentication required");
        if gone || clear_always {
            clear_cookie(&mut response);
        }
        response
    };
    let mut signed: Option<crate::web::Session> = None;
    // `current_session()`: orice cerere fără utilizator activ golește sesiunea.
    if rule == "/api/auth/me" {
        if let Session::User(..) = session(&files, req.headers().clone()).await {
            return unsupported();
        }
        return unauthenticated(true, false);
    }
    // `system_status_page()`: membrul primește 403 (fără sesiune, Rust arată pagina de login).
    if rule == "/status" {
        if let Session::User(user, session) = session(&files, req.headers().clone()).await {
            if user.role != "admin" {
                let mut response = forbidden();
                refresh(&files, &session, Utc::now(), &mut response);
                return response;
            }
        }
        return unsupported();
    }
    match auth {
        Auth::Login | Auth::Admin | Auth::WatcherAdmin => match session(&files, req.headers().clone()).await {
            Session::Missing => return unauthenticated(false, auth == Auth::WatcherAdmin),
            Session::Gone => return unauthenticated(true, false),
            Session::User(user, session) if auth != Auth::Login && user.role != "admin" => {
                let mut response = json_error(StatusCode::FORBIDDEN, "Administrator access required");
                refresh(&files, &session, Utc::now(), &mut response);
                return response;
            }
            Session::User(_, session) => signed = Some(session),
        },
        Auth::Source => match session(&files, req.headers().clone()).await {
            Session::User(user, session) if user.role == "admin" => signed = Some(session),
            state => {
                let (worker, headers) = (files.clone(), req.headers().clone());
                if !blocking(move || Some(bearer_device(&worker, &headers))).await.unwrap_or(false) {
                    let mut response = json_error(StatusCode::UNAUTHORIZED, "Monitor device authentication required");
                    if matches!(state, Session::Gone) {
                        clear_cookie(&mut response);
                    }
                    return response;
                }
            }
        },
        Auth::Device => {
            let (worker, headers) = (files.clone(), req.headers().clone());
            if !blocking(move || Some(bearer_device(&worker, &headers))).await.unwrap_or(false) {
                let mut response = crate::files::error(StatusCode::UNAUTHORIZED, "Monitor device authentication required");
                response.headers_mut().remove(header::VARY);
                return response;
            }
        }
        Auth::Public => {}
    }
    // `int(request.args.get(...))` invalid sau în afara intervalului (după autorizare).
    if method == "GET" && matches!(rule, "/api/system/history" | "/api/system/alerts") {
        let (name, default, invalid, range): (&str, i64, &str, &str) = if rule == "/api/system/history" {
            ("hours", 24, "Intervalul istoricului este invalid.", "Intervalul trebuie să fie 6, 24, 48 sau 168 de ore.")
        } else {
            ("limit", 100, "Limita este invalidă.", "Limita trebuie să fie între 1 și 500.")
        };
        if let Some(value) = crate::files::query_param(req.uri().query(), name) {
            let parsed = match value {
                None => Ok(default),
                Some(text) => crate::multipart::python_int(Some(&text)),
            };
            let valid = |n: i64| if name == "hours" { [6, 24, 48, 168].contains(&n) } else { (1..=500).contains(&n) };
            let mut response = match parsed {
                Err(_) => json_error(StatusCode::BAD_REQUEST, invalid),
                Ok(n) if !valid(n) => json_error(StatusCode::BAD_REQUEST, range),
                Ok(_) => unsupported(),
            };
            if let Some(session) = &signed {
                refresh(&files, session, Utc::now(), &mut response);
            }
            return response;
        }
    }
    let mut response = match body_rule(&method, rule) {
        Some(message) => {
            let (parts, body) = match crate::auth::buffer(req).await {
                Ok(buffered) => buffered,
                Err(_) => return unsupported(),
            };
            if crate::auth::json_object(&parts.headers, &body).is_none() {
                // `Vary: Cookie` doar dacă Flask a citit sesiunea (decoratorul de autorizare).
                if matches!(auth, Auth::Public | Auth::Device) {
                    crate::files::error(StatusCode::BAD_REQUEST, message)
                } else {
                    json_error(StatusCode::BAD_REQUEST, message)
                }
            } else {
                unsupported()
            }
        }
        None => unsupported(),
    };
    if let Some(session) = &signed {
        refresh(&files, session, Utc::now(), &mut response);
    }
    response
}

/// O formă de cerere pe care Rust nu o reproduce (Python ar fi răspuns specific).
fn unsupported() -> Response {
    let mut response = crate::files::error(StatusCode::BAD_REQUEST, "Cererea nu poate fi procesată.");
    // Marcaj intern: main.rs notează cererea în jurnal și scoate antetul înainte de răspuns.
    response.headers_mut().insert("x-rust-unsupported", HeaderValue::from_static("1"));
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn werkzeug_rules() {
        assert!(matches("/api/files/<path:relative_path>", "/api/files/a/b c"));
        assert!(!matches("/api/files/<path:relative_path>", "/api/files/"));
        assert!(matches("/api/watchers/<int:watcher_id>/check", "/api/watchers/12/check"));
        assert!(!matches("/api/watchers/<int:watcher_id>/check", "/api/watchers/x/check"));
        assert!(matches!(route("GET", "/api/nimic"), Err(None)));
        assert!(matches!(route("PUT", "/api/health"), Err(Some(_))));
        assert_eq!(route("POST", "/api/watchers").ok().map(|r| r.1), Some(Auth::WatcherAdmin));
        assert_eq!(route("DELETE", "/api/shares/3").ok().map(|r| r.1), Some(Auth::Login));
    }
}
