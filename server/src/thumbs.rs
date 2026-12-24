//! Small pictures for the Media page: `GET /api/media-thumbnails/<path>`, with the same
//! `owner_id` rule as the rest of the library. A library of phone photos is hundreds of MB;
//! its thumbnails are a few MB.
//!
//! ffmpeg makes them on first use, one at a time and on the slow cores. The file is handed
//! over already open, so neither its name nor its content can make ffmpeg open another one.

use crate::{
    files::{Files, blocking, error, find_user, open, percent_decode, resolve},
    media, speech,
};
use axum::{
    body::Body,
    extract::Request,
    http::{HeaderValue, Method, StatusCode, header},
    response::Response,
};
use chrono::Utc;
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::{Duration, SystemTime},
};
use tokio::sync::Semaphore;

const PREFIX: &str = "/api/media-thumbnails/";
const SIDE: u32 = 640;
const LIMIT: Duration = Duration::from_secs(25);
/// About 100 MB; the oldest go first.
const KEPT: usize = 3000;
/// Containers and pictures only: no playlists or scripts, which name other files.
const FORMATS: &str = "jpeg_pipe,png_pipe,webp_pipe,bmp_pipe,tiff_pipe,gif,mov,matroska,webm,avi,mpegts,mpeg,asf,flv,ogg";

static WORK: Semaphore = Semaphore::const_new(1);

fn folder(files: &Files) -> Option<PathBuf> {
    Some(files.uploads.parent()?.join("cache").join("thumbnails"))
}

/// A changed file gets another name, so an old picture is never shown for it.
fn cached(files: &Files, target: &Path) -> Option<PathBuf> {
    let meta = std::fs::metadata(target).ok()?;
    let changed = meta.modified().ok()?.duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let key = Sha256::digest(format!("{SIDE}|{}|{}|{changed}", target.display(), meta.len()).as_bytes());
    Some(folder(files)?.join(format!("{:.40x}.jpg", key)))
}

/// Called before a media file is deleted: its small picture must not outlive it.
pub(crate) fn forget(files: &Files, target: &Path) {
    if let Some(path) = cached(files, target) {
        let _ = std::fs::remove_file(path);
    }
}

fn trim(folder: &Path) {
    let Ok(entries) = std::fs::read_dir(folder) else { return };
    let mut found: Vec<(SystemTime, PathBuf)> =
        entries.flatten().filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path()))).collect();
    if found.len() > KEPT {
        found.sort();
        for (_, path) in &found[..found.len() - KEPT * 9 / 10] {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Large JPEG files are decoded directly at a fraction of their size, much faster.
fn reduction(video: bool, bytes: u64) -> &'static str {
    match bytes {
        _ if video => "0",
        0..=1_500_000 => "0",
        1_500_001..=3_000_000 => "1",
        _ => "2",
    }
}

async fn draw(target: &Path, video: bool, to: &Path) -> Option<()> {
    let bytes = std::fs::metadata(target).ok()?.len();
    let ffmpeg = crate::recordings::ffmpeg()?;
    // A film often starts black; a very short one has nothing after the first second.
    for start in if video { &["1", "0"][..] } else { &["0"][..] } {
        let mut command = speech::quiet(&ffmpeg);
        // `-nostdin`: the picture arrives there; ffmpeg must not read it as keyboard commands.
        command.args(["-hide_banner", "-nostdin", "-loglevel", "error", "-threads", "1", "-lowres", reduction(video, bytes)]);
        if *start != "0" {
            command.args(["-ss", start]);
        }
        command
            .args(["-format_whitelist", FORMATS, "-protocol_whitelist", "fd", "-fd", "0", "-i", "fd:"])
            .args(["-map", "0:v:0", "-frames:v", "1", "-map_metadata", "-1", "-vf"])
            .arg(format!(
                "scale=w='min({SIDE},iw)':h='min({SIDE},ih)':force_original_aspect_ratio=decrease:force_divisible_by=2"
            ))
            .args(["-pix_fmt", "yuvj420p", "-q:v", "4", "-f", "mjpeg", "-y"])
            .arg(to)
            .stdin(Stdio::from(std::fs::File::open(target).ok()?));
        let done = tokio::time::timeout(LIMIT, command.status()).await;
        if matches!(done, Ok(Ok(status)) if status.success()) && std::fs::metadata(to).is_ok_and(|m| m.len() > 0) {
            return Some(());
        }
    }
    None
}

/// The picture, made now if needed; an empty file remembers one that cannot be made.
async fn picture(files: &Files, target: PathBuf, video: bool) -> Option<Vec<u8>> {
    let path = cached(files, &target)?;
    if let Ok(found) = tokio::fs::read(&path).await {
        return (!found.is_empty()).then_some(found);
    }
    let _turn = WORK.acquire().await.ok()?;
    if let Ok(found) = tokio::fs::read(&path).await {
        return (!found.is_empty()).then_some(found);
    }
    let folder = path.parent()?.to_owned();
    std::fs::create_dir_all(&folder).ok()?;
    let temporary = path.with_extension("part");
    let drawn = draw(&target, video, &temporary).await;
    if drawn.is_none() {
        std::fs::write(&temporary, b"").ok()?;
    }
    // Deleted or replaced meanwhile: nothing about the old file is kept.
    if cached(files, &target).as_deref() != Some(&*path) {
        let _ = std::fs::remove_file(&temporary);
        return None;
    }
    std::fs::rename(&temporary, &path).ok()?;
    blocking(move || {
        trim(&folder);
        Some(())
    })
    .await;
    drawn?;
    tokio::fs::read(&path).await.ok()
}

pub async fn handle(files: Arc<Files>, req: Request) -> Result<Response, Request> {
    let Some(relative) = req.uri().path().strip_prefix(PREFIX).filter(|_| req.method() == Method::GET) else {
        return Err(req);
    };
    let Some(relative) = percent_decode(relative, false) else {
        return Ok(error(StatusCode::BAD_REQUEST, "Invalid media path"));
    };
    let Some(session) = files.web.session(req.headers(), Utc::now()) else {
        return Ok(error(StatusCode::UNAUTHORIZED, "Authentication required"));
    };
    let query = req.uri().query().map(str::to_owned);
    let worker = files.clone();
    let found = blocking(move || {
        let user = find_user(&*open(&worker.db, false).ok()?, session.user_id)?.filter(|u| u.active);
        let Some(user) = user else {
            return Some(Err(error(StatusCode::UNAUTHORIZED, "Authentication required")));
        };
        let owner = match media::requested(&worker.db, query.as_deref(), &user)? {
            Ok(owner) => owner,
            Err(refused) => return Some(Err(refused)),
        };
        let Ok(target) = resolve(&media::user_root(&worker, owner.id)?, &relative) else {
            return Some(Err(error(StatusCode::BAD_REQUEST, "Invalid media path")));
        };
        let kind = target.file_name().and_then(|n| n.to_str()).and_then(media::detect).and_then(|(kind, _)| kind);
        Some(match kind {
            Some(kind @ ("image" | "video")) if target.is_file() => Ok((target, kind == "video")),
            _ => Err(error(StatusCode::NOT_FOUND, "Media file not found")),
        })
    })
    .await;
    let (target, video) = match found {
        Some(Ok(found)) => found,
        Some(Err(refused)) => return Ok(refused),
        None => return Ok(error(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error")),
    };
    // On its own task: a page closed meanwhile does not waste the work already done.
    let made = tokio::spawn(async move { picture(&files, target, video).await }).await.ok().flatten();
    let Some(bytes) = made else {
        return Ok(error(StatusCode::NOT_FOUND, "There is no preview for this file."));
    };
    let mut response = Response::new(Body::from(bytes));
    response.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("image/jpeg"));
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("private, max-age=86400"));
    response.headers_mut().insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_large_pictures_are_decoded_smaller() {
        assert_eq!(reduction(false, 400_000), "0");
        assert_eq!(reduction(false, 2_000_000), "1");
        assert_eq!(reduction(false, 9_000_000), "2");
        assert_eq!(reduction(true, 9_000_000), "0");
    }

    #[test]
    fn the_oldest_pictures_go_first() {
        let folder = std::env::temp_dir().join(format!("cloud-thumbs-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        for i in 0..KEPT + 1 {
            let file = std::fs::File::create(folder.join(i.to_string())).unwrap();
            file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(i as u64)).unwrap();
        }
        trim(&folder);
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), KEPT * 9 / 10);
        assert!(!folder.join("0").exists() && folder.join(KEPT.to_string()).exists());
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
