//! An album seen through its link, without an account: `/a/<token>`. The page says nothing about
//! the server behind it. Only the photos in that album can be reached, by their number in it.
//!
//!   `/a/<token>`         the page          `/a/<token>/photos`    what is in it
//!   `/a/<token>/s/<n>`   small picture     `/a/<token>/l/<n>`     large picture, without metadata
//!   `/a/<token>/f/<n>`   the file itself: films, and photos if downloading is allowed
//!   `/a/<token>/zip`     everything, if downloading is allowed

use crate::{
    albums::{self, Photo},
    files::{Files, Wanted, blocking, content_type, disposition_as, error, id, isoformat, open, query_param, send_file, sha256_hex, wanted},
    thumbs::{self, Size},
};
use axum::{
    Json,
    extract::Request,
    http::{HeaderValue, Method, StatusCode, header},
    response::{Html, IntoResponse, Response},
};
use chrono::Utc;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use std::sync::{Arc, OnceLock};

/// The template with its viewer inside: a visitor gets nothing from `/static`.
fn page() -> &'static str {
    static PAGE: OnceLock<String> = OnceLock::new();
    PAGE.get_or_init(|| {
        let read = |path: &str| std::fs::read_to_string(path).unwrap_or_default();
        read("app/templates/album.html")
            .replace("/* photo-viewer.css */", &read("app/static/css/photo-viewer.css"))
            .replace("/* photo-viewer.js */", &read("app/static/js/photo-viewer.js"))
    })
}

const GONE: &str = "<!doctype html><html lang=\"en\"><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width\">\
<title>Link unavailable</title><body style=\"margin:0;min-height:100vh;display:grid;place-items:center;background:#05010d;color:#e8fbff;font-family:monospace\">\
<p>This link has expired or was withdrawn.</p>";

struct Shared {
    album: i64,
    owner: i64,
    name: String,
    allow_download: bool,
}

fn find(files: &Files, token: &str) -> Option<Option<Shared>> {
    open(&files.db, false)
        .ok()?
        .query_row(
            "SELECT media_albums.id, media_albums.owner_user_id, media_albums.name, media_album_shares.allow_download
             FROM media_album_shares JOIN media_albums ON media_albums.id = media_album_shares.album_id
             JOIN users ON users.id = media_albums.owner_user_id
             WHERE media_album_shares.token_hash = ?1 AND media_album_shares.expires_at > ?2 AND users.is_active = 1",
            params![sha256_hex(token), isoformat(Utc::now())],
            |r| Ok(Shared { album: r.get(0)?, owner: r.get(1)?, name: r.get(2)?, allow_download: r.get(3)? }),
        )
        .optional()
        .ok()
}

fn contents(files: &Files, token: &str, shared: &Shared) -> Option<Response> {
    let db = open(&files.db, true).ok()?;
    db.execute(
        "UPDATE media_album_shares SET views = views + 1, last_viewed_at = ?1 WHERE token_hash = ?2",
        params![isoformat(Utc::now()), sha256_hex(token)],
    )
    .ok()?;
    let photos: Vec<Value> = albums::photos(files, &db, shared.album, shared.owner)?
        .iter()
        .map(|p| {
            // The name of the file only matters to someone who may download it.
            let name = shared.allow_download.then_some(&p.path);
            json!({"id": p.id, "media_type": p.kind, "taken": p.taken, "modified_at": p.modified, "name": name})
        })
        .collect();
    Some(Json(json!({"name": shared.name, "allow_download": shared.allow_download, "photos": photos})).into_response())
}

fn one(files: &Files, shared: &Shared, number: i64) -> Option<Option<Photo>> {
    let db = open(&files.db, false).ok()?;
    Some(albums::photos(files, &db, shared.album, shared.owner)?.into_iter().find(|p| p.id == number))
}

async fn answer(files: Arc<Files>, query: Option<String>, wanted: Option<Wanted>, token: String, rest: String) -> Option<Response> {
    let gone = || (StatusCode::NOT_FOUND, Html(GONE)).into_response();
    let missing = || error(StatusCode::NOT_FOUND, "Link unavailable");
    let (worker, key) = (files.clone(), token.clone());
    let well_formed = token.len() == 43 && token.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'));
    let shared = if well_formed { blocking(move || find(&worker, &key)).await? } else { None };
    let Some(shared) = shared else {
        return Some(if rest.is_empty() { gone() } else { missing() });
    };
    match rest.split_once('/').unwrap_or((&rest, "")) {
        ("", "") => Some(Html(page()).into_response()),
        ("photos", "") => blocking(move || contents(&files, &token, &shared)).await,
        ("zip", "") if shared.allow_download => {
            let worker = files.clone();
            let (name, photos) = blocking(move || {
                let photos = albums::photos(&worker, &*open(&worker.db, false).ok()?, shared.album, shared.owner)?;
                Some((shared.name, photos))
            })
            .await?;
            Some(albums::zip(&name, photos))
        }
        (kind @ ("s" | "l" | "f"), number) => {
            let Some(number) = id(number) else { return Some(missing()) };
            let (worker, allow) = (files.clone(), shared.allow_download);
            let Some(photo) = blocking(move || one(&worker, &shared, number)).await? else {
                return Some(missing());
            };
            if kind != "f" {
                let size = if kind == "l" { Size::Large } else { Size::Small };
                return Some(thumbs::respond(files, photo.file.clone(), photo.video(), size).await);
            }
            if !allow && !photo.video() {
                return Some(missing());
            }
            let download = allow && query_param(query.as_deref(), "download")?.as_deref() == Some("1");
            let disposition = disposition_as(if download { "attachment" } else { "inline" }, if allow { &photo.path } else { "film" });
            // The number, not the place of the file, identifies it for the browser's cache.
            let mut response =
                send_file(&photo.file, &format!("album/{number}"), &content_type(&photo.path), Some(&disposition), &wanted?).await?;
            // A picture that can contain scripts must not run them on this address.
            response.headers_mut().insert(
                header::CONTENT_SECURITY_POLICY,
                HeaderValue::from_static("default-src 'none'; media-src 'self'; style-src 'unsafe-inline'; sandbox"),
            );
            Some(response)
        }
        _ => Some(missing()),
    }
}

pub async fn handle(files: Arc<Files>, req: Request) -> Result<Response, Request> {
    let Some(path) = req.uri().path().strip_prefix("/a/").filter(|_| req.method() == Method::GET) else {
        return Err(req);
    };
    let (token, rest) = path.split_once('/').unwrap_or((path, ""));
    let (token, rest) = (token.to_owned(), rest.to_owned());
    let (query, wanted) = (req.uri().query().map(str::to_owned), wanted(req.headers()));
    let mut response =
        answer(files, query, wanted, token, rest).await.unwrap_or_else(|| error(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error"));
    let headers = response.headers_mut();
    let fixed = [
        ("x-robots-tag", "noindex, nofollow, noarchive"),
        // The address is the key to the album.
        ("referrer-policy", "no-referrer"),
        ("x-content-type-options", "nosniff"),
    ];
    for (name, value) in fixed {
        headers.insert(name, HeaderValue::from_static(value));
    }
    headers.entry(header::CACHE_CONTROL).or_insert(HeaderValue::from_static("private, no-store"));
    headers.entry(header::CONTENT_SECURITY_POLICY).or_insert(HeaderValue::from_static(
        "default-src 'none'; img-src 'self' blob:; media-src 'self'; connect-src 'self'; style-src 'unsafe-inline'; \
         script-src 'unsafe-inline'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
    ));
    Ok(response)
}
