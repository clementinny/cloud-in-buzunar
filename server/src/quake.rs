//! Earthquake alerts for Romania and its surroundings, from the public EMSC catalogue.
//!
//! This is information after the fact, not early warning: the catalogue publishes an earthquake
//! minutes after the shaking. The server only downloads the public list for the whole region, so
//! nothing about the owner or the phone's location is sent.

use crate::{
    files::{Files, blocking, error, find_user, isoformat, open},
    room,
};
use axum::{
    Json,
    extract::Request,
    http::{Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use chrono::{DateTime, Duration as Span, Utc};
use rusqlite::params;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};

const SOURCE: &str = "https://www.seismicportal.eu/fdsnws/event/1/query";
const POLL: Duration = Duration::from_secs(60);
/// Every minute only the last hours are asked for; the whole week once an hour.
const FULL_EVERY: u32 = 60;
const KEEP_DAYS: i64 = 7;
const LISTED: f64 = 3.0;
const ALERT_ROMANIA: f64 = 4.0;
const ALERT_AROUND: f64 = 5.5;
const CRITICAL: f64 = 5.5;
const FRESH_MINUTES: i64 = 60;
const LIMIT: usize = 300;

static ACTIVE: OnceLock<Arc<Quakes>> = OnceLock::new();

#[derive(Clone, Debug, PartialEq)]
struct Quake {
    id: String,
    at: DateTime<Utc>,
    magnitude: f64,
    depth: f64,
    latitude: f64,
    longitude: f64,
    region: String,
}

impl Quake {
    /// Vrancea earthquakes are felt in half the country, so there is one threshold for all of it.
    fn in_romania(&self) -> bool {
        (43.5..=48.4).contains(&self.latitude) && (20.2..=30.0).contains(&self.longitude)
    }

    fn matters(&self) -> bool {
        self.magnitude >= if self.in_romania() { ALERT_ROMANIA } else { ALERT_AROUND }
    }

    fn shown(&self) -> Value {
        json!({"id": self.id, "time": isoformat(self.at), "magnitude": self.magnitude, "depth_km": self.depth,
               "latitude": self.latitude, "longitude": self.longitude, "region": self.region, "alert": self.matters()})
    }
}

struct State {
    found: BTreeMap<String, Quake>,
    updated: Option<DateTime<Utc>>,
}

struct Quakes {
    db: PathBuf,
    source: String,
    state: Mutex<State>,
}

/// "BLACK SEA" -> "Black Sea"; control characters never reach the alert.
fn region(text: &str) -> String {
    let words = text.split_whitespace().map(|word| {
        let mut letters = word.chars().filter(|c| !c.is_control());
        let first = letters.next().map(|c| c.to_uppercase().collect::<String>()).unwrap_or_default();
        first + &letters.flat_map(char::to_lowercase).collect::<String>()
    });
    words.collect::<Vec<_>>().join(" ").chars().take(80).collect()
}

fn parse(text: &str) -> Option<Vec<Quake>> {
    let reply: Value = serde_json::from_str(text).ok()?;
    let quakes = reply["features"].as_array()?.iter().take(LIMIT).filter_map(|feature| {
        let p = &feature["properties"];
        let id = p["unid"].as_str().filter(|id| {
            !id.is_empty() && id.len() <= 40 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        })?;
        // "ke": a known earthquake; quarry blasts and explosions have other codes.
        if !p["evtype"].as_str().is_none_or(|kind| kind.ends_with('e')) {
            return None;
        }
        Some(Quake {
            id: id.to_owned(),
            at: DateTime::parse_from_rfc3339(p["time"].as_str()?).ok()?.to_utc(),
            magnitude: p["mag"].as_f64()?,
            depth: p["depth"].as_f64().unwrap_or(0.0).abs(),
            latitude: p["lat"].as_f64()?,
            longitude: p["lon"].as_f64()?,
            region: region(p["flynn_region"].as_str().unwrap_or("Unknown region")),
        })
    });
    Some(quakes.collect())
}

impl Quakes {
    /// `None` when the source cannot be reached. No earthquakes is a 204 without a body.
    async fn download(&self, since: DateTime<Utc>) -> Option<Vec<Quake>> {
        let url = format!(
            "{}?format=json&minlat=41&maxlat=50.5&minlon=17&maxlon=33&minmag={LISTED}&limit={LIMIT}&orderby=time&start={}",
            self.source,
            since.format("%Y-%m-%dT%H:%M:%S")
        );
        let output = tokio::process::Command::new("curl")
            .args(["-q", "-sS", "--proto", "=http,https", "--compressed", "--connect-timeout", "10", "--max-time", "25"])
            .args(["--max-filesize", "2000000", "-w", "\n%{http_code}", "--", &url])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .output()
            .await
            .ok()?;
        let text = String::from_utf8_lossy(&output.stdout);
        match text.rsplit_once('\n')? {
            (_, "204") => Some(Vec::new()),
            (body, "200") => parse(body),
            _ => None,
        }
    }

    /// Replaces what the reply covers: magnitudes are revised and false entries withdrawn.
    fn remember(&self, quakes: &[Quake], since: DateTime<Utc>) {
        let Ok(mut state) = self.state.lock() else { return };
        let oldest = Utc::now() - Span::days(KEEP_DAYS);
        state.found.retain(|_, q| q.at >= oldest && q.at < since);
        state.found.extend(quakes.iter().filter(|q| q.at >= oldest).map(|q| (q.id.clone(), q.clone())));
        state.updated = Some(Utc::now());
    }

    fn felt(&self, quakes: &[Quake], now: DateTime<Utc>) -> rusqlite::Result<Vec<String>> {
        let listed: Vec<room::Listed> =
            quakes.iter().map(|q| room::Listed { id: q.id.clone(), at: q.at, magnitude: q.magnitude, region: q.region.clone() }).collect();
        let mut db = open(&self.db, true)?;
        let tx = db.transaction()?;
        let felt = room::confirm(&tx, &listed, now.timestamp_millis())?;
        tx.commit()?;
        Ok(felt)
    }

    fn alert(&self, quakes: &[Quake]) -> rusqlite::Result<()> {
        let now = Utc::now();
        // Those that were felt at home are announced there, also to somebody who is at home.
        let felt = self.felt(quakes, now).unwrap_or_else(|problem| {
            eprintln!("earthquakes felt: {problem}");
            Vec::new()
        });
        let news = |q: &&Quake| q.matters() && !felt.contains(&q.id) && now.signed_duration_since(q.at) < Span::minutes(FRESH_MINUTES);
        let news: Vec<&Quake> = quakes.iter().filter(news).collect();
        if news.is_empty() {
            return Ok(());
        }
        let db = open(&self.db, true)?;
        let enabled: bool = db.query_row("SELECT enabled FROM system_alert_settings WHERE id = 1", [], |r| r.get(0))?;
        if !enabled {
            return Ok(());
        }
        for quake in news {
            let (title, message) = text(quake);
            db.execute(
                "INSERT INTO system_alert_events (alert_key, category, severity, title, message, event_type, created_at)
                 SELECT ?1, 'earthquake', ?2, ?3, ?4, 'triggered', ?5
                 WHERE NOT EXISTS (SELECT 1 FROM system_alert_events WHERE alert_key = ?1)",
                params![
                    format!("earthquake:{}", quake.id),
                    if quake.magnitude >= CRITICAL { "critical" } else { "warning" },
                    title,
                    message,
                    isoformat(now)
                ],
            )?;
        }
        Ok(())
    }
}

fn text(quake: &Quake) -> (String, String) {
    (
        format!("Earthquake M {:.1}: {}", quake.magnitude, quake.region),
        format!(
            "At {}, {:.0} km deep, near {:.2}, {:.2}. First estimate from EMSC, it can change.",
            quake.at.with_timezone(&chrono::Local).format("%H:%M:%S"),
            quake.depth,
            quake.latitude,
            quake.longitude
        ),
    )
}

/// Starts watching. The automated tests never contact the real source, only one on this machine.
pub fn start(data: &Path) {
    let off = |name: &str| std::env::var(name).is_ok_and(|v| v == "false");
    let local = std::env::var("CLOUD_QUAKE_TEST_ENDPOINT").ok().filter(|v| v.starts_with("http://127.0.0.1:"));
    if off("CLOUD_EARTHQUAKES") || (local.is_none() && off("CLOUD_RUST_AGENT")) {
        return;
    }
    let poll = if local.is_some() { Duration::from_secs(1) } else { POLL };
    let quakes = ACTIVE
        .get_or_init(|| {
            Arc::new(Quakes {
                db: data.join("cloud-in-buzunar.sqlite3"),
                source: local.unwrap_or_else(|| SOURCE.into()),
                state: Mutex::new(State { found: BTreeMap::new(), updated: None }),
            })
        })
        .clone();
    tokio::spawn(async move {
        let mut round = 0;
        loop {
            let since = Utc::now() - if round == 0 { Span::days(KEEP_DAYS) } else { Span::hours(3) };
            // After a failure the whole week is asked for again.
            round = match quakes.download(since).await {
                Some(found) => {
                    quakes.remember(&found, since);
                    let worker = quakes.clone();
                    let _ = blocking(move || worker.alert(&found).map_err(|e| eprintln!("earthquakes: {e}")).ok()).await;
                    (round + 1) % FULL_EVERY
                }
                None => 0,
            };
            tokio::time::sleep(poll).await;
        }
    });
}

/// `GET /api/system/earthquakes`, administrators only.
pub async fn admin(files: Arc<Files>, req: Request) -> Result<Response, Request> {
    if req.method() != Method::GET || req.uri().path() != "/api/system/earthquakes" {
        return Err(req);
    }
    let Some(session) = files.web.session(req.headers(), Utc::now()) else {
        return Ok(error(StatusCode::UNAUTHORIZED, "Authentication required"));
    };
    let (db, id) = (files.db.clone(), session.user_id);
    let mut response = match blocking(move || find_user(&*open(&db, false).ok()?, id)?).await.filter(|u| u.active) {
        None => return Ok(error(StatusCode::UNAUTHORIZED, "Authentication required")),
        Some(user) if user.role != "admin" => error(StatusCode::FORBIDDEN, "Administrator access required"),
        Some(_) => match ACTIVE.get().and_then(|quakes| quakes.state.lock().ok()) {
            None => Json(json!({"enabled": false})).into_response(),
            Some(state) => {
                let mut found: Vec<&Quake> = state.found.values().collect();
                found.sort_by(|a, b| b.at.cmp(&a.at));
                Json(json!({
                    "enabled": true, "updated_at": state.updated.map(isoformat), "alert_from": ALERT_ROMANIA,
                    "earthquakes": found.into_iter().map(Quake::shown).collect::<Vec<_>>(),
                }))
                .into_response()
            }
        },
    };
    response.headers_mut().insert(header::CACHE_CONTROL, header::HeaderValue::from_static("no-store"));
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feature(id: &str, mag: f64, lat: f64, lon: f64, kind: &str) -> Value {
        json!({"properties": {"unid": id, "time": "2026-12-23T10:12:58.24Z", "mag": mag, "lat": lat, "lon": lon,
                              "depth": 131.2, "evtype": kind, "flynn_region": "BLACK SEA"}})
    }

    #[test]
    fn reads_the_catalogue_and_skips_what_is_not_an_earthquake() {
        let reply = json!({"features": [
            feature("20261223_0000170", 4.0, 45.7, 26.7, "ke"), feature("20261223_0000171", 4.2, 45.7, 26.7, "kx"),
            feature("../../x", 9.0, 45.7, 26.7, "ke"), {"properties": {"unid": "a"}},
        ]});
        let found = parse(&reply.to_string()).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].region.as_str(), found[0].magnitude, found[0].depth), ("Black Sea", 4.0, 131.2));
        assert!(parse("<html>").is_none() && parse("{}").is_none());
    }

    #[test]
    fn only_earthquakes_that_matter_raise_an_alert() {
        let reply = |mag, lat, lon| parse(&json!({"features": [feature("a", mag, lat, lon, "ke")]}).to_string()).unwrap().remove(0);
        assert!(reply(4.0, 45.7, 26.6).matters(), "Vrancea");
        assert!(!reply(3.9, 45.7, 26.6).matters());
        assert!(!reply(5.0, 42.0, 19.0).matters(), "too far for its size");
        assert!(reply(5.6, 42.0, 19.0).matters());
        let (title, message) = text(&reply(4.6, 45.7, 26.6));
        assert_eq!(title, "Earthquake M 4.6: Black Sea");
        assert!(message.contains("131 km deep") && message.contains("45.70, 26.60"));
    }
}
