use super::{Server, error};
use axum::{
    Json,
    body::to_bytes,
    extract::Request,
    http::{Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use chrono::{SecondsFormat, Utc};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::time::Duration;

#[derive(Debug)]
pub enum Action {
    Arm,
    Poll,
    Disarm(String),
    Heartbeat,
    Offer,
    Answer,
    Stop(String),
    Feed,
    Ack,
    Movement,
    Node,
}
impl Action {
    pub fn parse(method: &Method, path: &str) -> Option<Self> {
        Some(match (method.as_str(), path) {
            ("POST", "/api/monitor/source/arm") => Self::Arm,
            ("POST", "/api/monitor/source/poll") => Self::Poll,
            ("POST", "/api/monitor/heartbeat") => Self::Heartbeat,
            ("POST", "/api/monitor/offer") => Self::Offer,
            ("GET", "/api/monitor/answer") => Self::Answer,
            ("GET", "/api/system/alerts/feed") => Self::Feed,
            ("POST", "/api/system/alerts/feed/ack") => Self::Ack,
            ("POST", "/api/system/alerts/device-event") => Self::Movement,
            ("POST", "/api/monitor/node") => Self::Node,
            ("DELETE", p) if p.starts_with("/api/monitor/source/") => {
                Self::Disarm(p.trim_start_matches("/api/monitor/source/").into())
            }
            ("DELETE", p) if p.starts_with("/api/monitor/session/") => {
                Self::Stop(p.trim_start_matches("/api/monitor/session/").into())
            }
            _ => return None,
        })
    }
}

type Reply = (StatusCode, Value);
type Result<T> = std::result::Result<T, Failure>;
enum Failure {
    Invalid(&'static str),
    Unauthorized,
    Database(rusqlite::Error),
}
impl From<rusqlite::Error> for Failure {
    fn from(e: rusqlite::Error) -> Self {
        Self::Database(e)
    }
}
fn unavailable() -> Response {
    error(StatusCode::SERVICE_UNAVAILABLE, "The database is not responding.")
}
fn denied() -> Response {
    error(
        StatusCode::UNAUTHORIZED,
        "Monitor device authentication required",
    )
}

pub async fn handle(s: Server, req: Request, action: Action) -> Response {
    let Some(token) = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|v| !v.is_empty())
    else {
        return denied();
    };
    let hash = format!("{:x}", Sha256::digest(token.as_bytes()));
    let query = req.uri().query().unwrap_or("").to_owned();
    let body = if req.method() == Method::POST {
        let is_json = req
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| {
                v.split(';')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .eq_ignore_ascii_case("application/json")
            });
        if !is_json {
            return error(StatusCode::BAD_REQUEST, "Expected JSON body");
        }
        let Ok(Ok(bytes)) = tokio::time::timeout(
            Duration::from_secs(10),
            to_bytes(req.into_body(), 1024 * 1024),
        )
        .await
        else {
            return error(StatusCode::PAYLOAD_TOO_LARGE, "Invalid device request");
        };
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    } else {
        json!({})
    };
    let Ok(Ok(slot)) =
        tokio::time::timeout(Duration::from_secs(2), s.db_slots.acquire_owned()).await
    else {
        return unavailable();
    };
    let result = tokio::task::spawn_blocking(move || -> Result<Reply> {
        let _slot = slot;
        let mut db = crate::db::open(&s.db, true, true, Duration::from_secs(3))?;
        // One short transaction per poll. Check revocation and ownership on every call.
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let reply = execute(&tx, &hash, action, &query, &body)?;
        tx.commit()?;
        Ok(reply)
    })
    .await;
    match result {
        Ok(Ok((status, payload))) => (status, Json(payload)).into_response(),
        Ok(Err(Failure::Invalid(message))) => error(StatusCode::BAD_REQUEST, message),
        Ok(Err(Failure::Unauthorized)) => denied(),
        Ok(Err(Failure::Database(e))) => {
            eprintln!("device sqlite error: {:?}", e.sqlite_error_code());
            unavailable()
        }
        Err(_) => unavailable(),
    }
}

fn id(value: Option<&str>) -> Result<&str> {
    value
        .filter(|v| {
            (16..=128).contains(&v.len())
                && v.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        })
        .ok_or(Failure::Invalid("Invalid monitor session ID"))
}
/// Cât așteaptă o transmisie live un browser înainte ca telefonul să revină la înregistrare.
const UNWATCHED_LIVE_SECONDS: i64 = 30;

fn timestamp(seconds_ago: i64) -> String {
    (Utc::now() - chrono::Duration::seconds(seconds_ago))
        .to_rfc3339_opts(SecondsFormat::Micros, false)
}

fn execute(db: &Connection, hash: &str, action: Action, query: &str, p: &Value) -> Result<Reply> {
    let (device,user,name):(i64,i64,String)=db.query_row(
        "SELECT d.id,d.user_id,d.device_name FROM monitor_devices d JOIN users u ON u.id=d.user_id
         WHERE d.token_hash=? AND d.revoked_at IS NULL AND u.is_active=1 AND u.role='admin'",
        [hash],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))
    ).optional()?.ok_or(Failure::Unauthorized)?;
    let now = timestamp(0);
    db.execute(
        "UPDATE monitor_devices SET last_seen_at=? WHERE id=? AND last_seen_at<?",
        params![now, device, timestamp(10)],
    )?;
    if !p.is_object() {
        return Err(Failure::Invalid("Expected JSON body"));
    }
    // Device query values are URL-safe session IDs or decimal limits.
    let param = |key: &str| {
        query
            .split('&')
            .filter_map(|s| s.split_once('='))
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v)
    };
    let response = match action {
        Action::Arm => {
            let source = id(p["source_id"].as_str())?;
            let camera = p["camera_facing"].as_str().unwrap_or("");
            if !matches!(camera, "environment" | "user") {
                return Err(Failure::Invalid("Invalid camera selection"));
            }
            db.execute("DELETE FROM monitor_sessions", [])?;
            db.execute("DELETE FROM monitor_sources", [])?;
            db.execute("INSERT INTO monitor_sources(source_id,user_id,desired_state,actual_state,camera_facing,speaker_supported,created_at,last_seen_at)
                VALUES(?,?,'armed','armed',?,?,?,?)",params![source,user,camera,p["speaker_supported"]==true,now,now])?;
            return Ok((
                StatusCode::CREATED,
                json!({"armed":true,"source_id":source,"desired_state":"armed"}),
            ));
        }
        Action::Poll => {
            let source = id(p["source_id"].as_str())?;
            let state = p["actual_state"].as_str().unwrap_or("");
            if !matches!(state, "armed" | "starting" | "live" | "error") {
                return Err(Failure::Invalid("Invalid source state"));
            }
            let mode = p
                .get("recording_mode")
                .map_or("off", |v| v.as_str().unwrap_or(""));
            if !matches!(mode, "off" | "audio" | "video") {
                return Err(Failure::Invalid("Invalid recording mode"));
            }
            let message = match &p["error"] {
                Value::Null => None,
                Value::String(m) => {
                    Some(m.trim().chars().take(500).collect::<String>()).filter(|v| !v.is_empty())
                }
                _ => return Err(Failure::Invalid("Invalid source error")),
            };
            db.execute("UPDATE monitor_sources SET actual_state=?1,error_message=?2,last_seen_at=?3
              WHERE source_id=?4 AND user_id=?5 AND (actual_state!=?1 OR error_message IS NOT ?2 OR last_seen_at<?6)",
              params![state,message,now,source,user,timestamp(10)])?;
            // Nimeni nu privește: altfel camera rămâne pe live, iar înregistrarea nu mai repornește.
            if db.execute("DELETE FROM monitor_sessions WHERE source_user_id=? AND answer_json IS NULL AND created_at<?",
                params![user,timestamp(UNWATCHED_LIVE_SECONDS)])? > 0 {
                db.execute("UPDATE monitor_sources SET desired_state='armed',speaker_only=0
                    WHERE source_id=? AND user_id=? AND desired_state='live'",params![source,user])?;
            }
            let result=db.query_row("SELECT s.desired_state,s.camera_facing,s.speaker_only,r.desired_mode,r.camera_facing,r.retention_hours
                FROM monitor_sources s CROSS JOIN monitor_recording_settings r WHERE s.source_id=? AND s.user_id=? AND r.id=1",
                params![source,user],|r|Ok(json!({"armed":true,"desired_state":r.get::<_,String>(0)?,
                    "camera_facing":r.get::<_,String>(1)?,"speaker_only":r.get::<_,bool>(2)?,
                    "recording_mode":r.get::<_,String>(3)?,"recording_camera_facing":r.get::<_,String>(4)?,
                    "retention_hours":r.get::<_,i64>(5)?}))).optional()?;
            let Some(status) = result else {
                return Ok((StatusCode::NOT_FOUND, json!({"armed":false})));
            };
            db.execute("UPDATE monitor_recording_settings SET actual_mode=?1,updated_at=?2 WHERE id=1 AND actual_mode!=?1",params![mode,now])?;
            status
        }
        Action::Disarm(source) => {
            let removed = db.execute(
                "DELETE FROM monitor_sources WHERE source_id=? AND user_id=?",
                params![id(Some(&source))?, user],
            )? > 0;
            if removed {
                db.execute("DELETE FROM monitor_sessions", [])?;
                db.execute("UPDATE monitor_recording_settings SET actual_mode='off',desired_mode='off',updated_at=? WHERE id=1",[now])?;
            }
            json!({"armed":false,"disarmed":removed})
        }
        Action::Offer => {
            let session = id(p["session_id"].as_str())?;
            let offer = &p["offer"];
            let sdp = offer["sdp"].as_str().unwrap_or("");
            if offer["type"] != "offer" || sdp.trim().is_empty() || sdp.chars().count() > 200000 {
                return Err(Failure::Invalid("Invalid WebRTC description"));
            }
            db.execute("DELETE FROM monitor_sessions", [])?;
            db.execute("INSERT INTO monitor_sessions(session_id,source_user_id,offer_json,created_at,source_updated_at) VALUES(?,?,?,?,?)",
                params![session,user,json!({"type":"offer","sdp":sdp}).to_string(),now,now])?;
            return Ok((
                StatusCode::CREATED,
                json!({"active":true,"session_id":session}),
            ));
        }
        Action::Heartbeat => {
            let session = id(p["session_id"].as_str())?;
            let updated=db.execute("UPDATE monitor_sessions SET source_updated_at=? WHERE session_id=? AND source_user_id=?",params![now,session,user])?>0;
            let expired=updated && db.execute("DELETE FROM monitor_sessions WHERE session_id=? AND answer_json IS NOT NULL AND
                (viewer_updated_at IS NULL OR viewer_updated_at<?)",params![session,timestamp(12)])?>0;
            json!({"active":updated && !expired})
        }
        Action::Answer => {
            let session = id(param("session_id"))?;
            let answer:Option<Option<String>>=db.query_row("SELECT answer_json FROM monitor_sessions WHERE session_id=? AND source_user_id=? AND source_updated_at>=?",
                params![session,user,timestamp(15)],|r|r.get(0)).optional()?;
            json!({"active":answer.is_some(),"answer":answer.flatten().and_then(|v|serde_json::from_str::<Value>(&v).ok()).filter(Value::is_object)})
        }
        Action::Stop(session) => {
            let speaker = param("speaker_source_id")
                .map(|v| id(Some(v)))
                .transpose()?;
            let removed = db.execute(
                "DELETE FROM monitor_sessions WHERE session_id=? AND source_user_id=?",
                params![id(Some(&session))?, user],
            )? > 0;
            if let Some(source) = speaker {
                db.execute("UPDATE monitor_sources SET desired_state='armed',speaker_only=0 WHERE source_id=? AND user_id=? AND speaker_only=1 AND NOT EXISTS(SELECT 1 FROM monitor_sessions)",params![source,user])?;
            }
            json!({"active":false,"stopped":removed})
        }
        Action::Feed => {
            let limit = param("limit")
                .unwrap_or("50")
                .parse::<i64>()
                .ok()
                .filter(|v| (1..=100).contains(v))
                .ok_or(Failure::Invalid("The limit is invalid."))?;
            feed(db, device, limit, &now)?
        }
        Action::Ack => {
            let invalid = || Failure::Invalid("The event list is invalid.");
            let events = p["event_ids"]
                .as_array()
                .filter(|v| v.len() <= 100 && p.as_object().unwrap().len() == 1)
                .ok_or_else(invalid)?;
            let mut count = 0;
            for item in events {
                let event = item.as_i64().filter(|i| *i > 0).ok_or_else(invalid)?;
                count+=db.execute("INSERT OR IGNORE INTO system_alert_deliveries(device_id,event_id,acknowledged_at)
                    SELECT ?,id,? FROM system_alert_events WHERE id=?",params![device,now,event])?;
            }
            json!({"acknowledged":count})
        }
        // Packets of the sensor node in the room, passed on by the phone that hears it.
        Action::Node => crate::room::receive(db, p)?.ok_or(Failure::Invalid("The packets of the node are invalid."))?,
        Action::Movement => {
            if p.as_object().unwrap().len() != 2
                || p["type"] != "movement"
                || !p["score"]
                    .as_f64()
                    .is_some_and(|v| (0.0..=50.0).contains(&v))
            {
                return Err(Failure::Invalid("The device event is invalid."));
            }
            let key = format!("device:{device}:movement");
            let title = "The monitor phone was moved";
            let message = format!("{name} detected that it was moved from its stable position.");
            db.execute("INSERT INTO system_alert_events(alert_key,category,severity,title,message,event_type,created_at)
                VALUES(?,'device','warning',?,?,'triggered',?)",params![key,title,message,now])?;
            return Ok((
                StatusCode::CREATED,
                json!({"id":db.last_insert_rowid(),"alert_key":key,"category":"device","severity":"warning","title":title,"message":message}),
            ));
        }
    };
    Ok((StatusCode::OK, response))
}

fn feed(db: &Connection, device: i64, limit: i64, now: &str) -> Result<Value> {
    let version: String = db.query_row(
        "SELECT updated_at FROM system_alert_settings WHERE id=1",
        [],
        |row| row.get(0),
    )?;
    let mut events=db.prepare("SELECT id,alert_key,category,severity,title,message,event_type,created_at FROM system_alert_events e
        WHERE NOT EXISTS (SELECT 1 FROM system_alert_deliveries d WHERE d.device_id=?1 AND d.event_id=e.id)
          AND e.created_at>=(SELECT created_at FROM monitor_devices WHERE id=?1) ORDER BY id DESC LIMIT ?2")?;
    let mut alerts=events.query_map(params![device,limit], |r|Ok(json!({
        "id":r.get::<_,i64>(0)?,"alert_key":r.get::<_,String>(1)?,"category":r.get::<_,String>(2)?,
        "severity":r.get::<_,String>(3)?,"title":r.get::<_,String>(4)?,"message":r.get::<_,String>(5)?,
        "event_type":r.get::<_,String>(6)?,"created_at":r.get::<_,String>(7)?
    })))?.collect::<rusqlite::Result<Vec<_>>>()?;
    alerts.reverse();
    let mut active=db.prepare("SELECT alert_key,category,severity,title,message,first_seen_at,last_seen_at,last_alerted_at
        FROM system_alert_states WHERE is_active=1 ORDER BY first_seen_at DESC")?;
    let states=active.query_map([], |r|Ok(json!({
        "alert_key":r.get::<_,String>(0)?,"category":r.get::<_,String>(1)?,"severity":r.get::<_,String>(2)?,
        "title":r.get::<_,String>(3)?,"message":r.get::<_,String>(4)?,"first_seen_at":r.get::<_,String>(5)?,
        "last_seen_at":r.get::<_,String>(6)?,"last_alerted_at":r.get::<_,String>(7)?
    })))?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(
        json!({"configuration_version":version,"generated_at":now,"active_alerts":states,
        "next_after_id":alerts.last().map_or(json!(0),|a|a["id"].clone()),"alerts":alerts}),
    )
}
