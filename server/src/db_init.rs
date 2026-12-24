//! Crearea și actualizarea bazei de date (etapa 8a), ca `initialize_database()` din
//! app/database.py, plus cheile pe care Python le crea la pornire (`flask-secret-key`)
//! sau la nevoie (`message-encryption-key`).
//!
//! Textul SQL vine din `schema_sql.rs`, generat din Python, deci `sqlite_master` rămâne
//! identic, inclusiv pentru coloanele adăugate pe baze vechi. Totul rulează într-o singură
//! tranzacție: o actualizare întreruptă nu lasă baza la jumătate.

use crate::schema_sql::*;
use rusqlite::{Connection, params};
use std::{
    io::Write,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::Path,
};

fn random_bytes(count: usize) -> std::io::Result<Vec<u8>> {
    let mut bytes = vec![0u8; count];
    std::io::Read::read_exact(&mut std::fs::File::open("/dev/urandom")?, &mut bytes)?;
    Ok(bytes)
}

/// `flask-secret-key` ca în app/main.py: `secrets.token_hex(32)`, creat doar dacă lipsește.
pub fn ensure_session_key(data: &Path) -> std::io::Result<()> {
    let path = data.join("flask-secret-key");
    if path.exists() {
        return Ok(());
    }
    let hex: String = random_bytes(32)?.iter().map(|b| format!("{b:02x}")).collect();
    std::fs::write(&path, hex)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
}

/// `load_master_key()` din app/message_crypto.py: creat exclusiv dacă lipsește, apoi 0600.
pub fn ensure_message_key(data: &Path) -> std::io::Result<()> {
    let path = data.join("message-encryption-key");
    match std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path) {
        Ok(mut file) => {
            let mut encoded = crate::web::b64_encode(&random_bytes(32)?);
            while encoded.len() % 4 != 0 {
                encoded.push('=');
            }
            file.write_all(encoded.as_bytes())?;
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
}

/// Without Python nobody creates the message key on first use. It is made at startup, but only
/// while there are no messages: with some, a missing key must be restored, not replaced.
pub fn first_message_key(data: &Path) -> Result<(), Box<dyn std::error::Error>> {
    if !data.join("message-encryption-key").exists() {
        let db = Connection::open(data.join("cloud-in-buzunar.sqlite3"))?;
        if db.query_row("SELECT count(*) FROM private_messages", [], |r| r.get::<_, i64>(0))? > 0 {
            return Err("the message encryption key is missing; restore it from a backup".into());
        }
        ensure_message_key(data)?;
    }
    Ok(())
}

fn table_sql(db: &Connection, table: &str) -> rusqlite::Result<String> {
    db.query_row("SELECT sql FROM sqlite_master WHERE type = 'table' AND name = ?1", [table], |r| r.get(0))
}

fn columns(db: &Connection, table: &str) -> rusqlite::Result<Vec<String>> {
    let mut statement = db.prepare(&format!("PRAGMA table_info({table})"))?;
    statement.query_map([], |r| r.get::<_, String>(1))?.collect()
}

fn now() -> String {
    crate::files::isoformat(chrono::Utc::now())
}

/// `initialize_database()`.
pub fn initialize(data: &Path) -> Result<(), String> {
    std::fs::create_dir_all(data).map_err(|e| e.to_string())?;
    let mut db = Connection::open(data.join("cloud-in-buzunar.sqlite3")).map_err(|e| e.to_string())?;
    db.busy_timeout(std::time::Duration::from_secs(10)).map_err(|e| e.to_string())?;
    db.pragma_update(None, "foreign_keys", true).map_err(|e| e.to_string())?;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(|e| e.to_string())?;
    run(&tx, data).map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())
}

fn run(db: &Connection, data: &Path) -> Result<(), Box<dyn std::error::Error>> {
    for sql in [
        USER_SCHEMA,
        LOGIN_ATTEMPT_SCHEMA,
        LOGIN_ATTEMPT_INDEX,
        REGISTRATION_REQUEST_SCHEMA,
        REGISTRATION_ATTEMPT_SCHEMA,
        REGISTRATION_ATTEMPT_INDEX,
        PRIVATE_MESSAGE_SCHEMA,
    ] {
        db.execute_batch(sql)?;
    }
    // Mesajele vechi aveau limita de 2000 de caractere în tabel; textul criptat e mai lung.
    if table_sql(db, "private_messages")?.contains("length(content) BETWEEN 1 AND 2000") {
        db.execute_batch(
            "DROP INDEX IF EXISTS private_messages_conversation;
             DROP INDEX IF EXISTS private_messages_unread;
             ALTER TABLE private_messages RENAME TO private_messages_legacy;",
        )?;
        db.execute_batch(PRIVATE_MESSAGE_SCHEMA)?;
        db.execute_batch(
            "INSERT INTO private_messages (id, sender_id, recipient_id, content, created_at, read_at)
             SELECT id, sender_id, recipient_id, content, created_at, read_at FROM private_messages_legacy;
             DROP TABLE private_messages_legacy;",
        )?;
    }
    db.execute_batch(PRIVATE_MESSAGE_CONVERSATION_INDEX)?;
    db.execute_batch(PRIVATE_MESSAGE_UNREAD_INDEX)?;
    let plain: Vec<(i64, String)> = {
        let mut statement =
            db.prepare("SELECT id, content FROM private_messages WHERE content NOT LIKE 'aes256ctr-hmacsha256:v1:%'")?;
        statement.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?
    };
    if !plain.is_empty() {
        ensure_message_key(data)?;
        let keys = crate::messages::load_keys(data).ok_or("The message encryption key is invalid.")?;
        for (message, content) in plain {
            let encrypted = crate::messages::encrypt(&content, &keys).ok_or("The message could not be encrypted.")?;
            db.execute("UPDATE private_messages SET content = ?1 WHERE id = ?2", params![encrypted, message])?;
        }
    }
    for sql in [AI_MESSAGE_SCHEMA, AI_MESSAGE_INDEX, MONITOR_SESSION_SCHEMA, MONITOR_SESSION_INDEX, MONITOR_SOURCE_SCHEMA, MONITOR_SOURCE_INDEX] {
        db.execute_batch(sql)?;
    }
    let source_columns = columns(db, "monitor_sources")?;
    for column in ["speaker_supported", "speaker_only"] {
        if !source_columns.iter().any(|c| c == column) {
            db.execute_batch(&format!("ALTER TABLE monitor_sources ADD COLUMN {column} INTEGER NOT NULL DEFAULT 0"))?;
        }
    }
    for sql in [MONITOR_PAIRING_CODE_SCHEMA, MONITOR_DEVICE_SCHEMA, MONITOR_DEVICE_INDEX, MONITOR_RECORDING_SETTINGS_SCHEMA] {
        db.execute_batch(sql)?;
    }
    if !columns(db, "monitor_recording_settings")?.iter().any(|c| c == "camera_facing") {
        db.execute_batch(CAMERA_FACING_COLUMN)?;
    }
    if table_sql(db, "monitor_recording_settings")?.contains("retention_hours IN (24, 48)") {
        db.execute_batch("ALTER TABLE monitor_recording_settings RENAME TO monitor_recording_settings_legacy")?;
        db.execute_batch(MONITOR_RECORDING_SETTINGS_SCHEMA)?;
        db.execute_batch(
            "INSERT INTO monitor_recording_settings (id, desired_mode, actual_mode, retention_hours, camera_facing, updated_at)
             SELECT id, desired_mode, actual_mode, retention_hours, camera_facing, updated_at
             FROM monitor_recording_settings_legacy;
             DROP TABLE monitor_recording_settings_legacy;",
        )?;
    }
    db.execute(
        "INSERT OR IGNORE INTO monitor_recording_settings (id, desired_mode, actual_mode, retention_hours, camera_facing, updated_at)
         VALUES (1, 'off', 'off', 48, 'environment', ?1)",
        [now()],
    )?;
    db.execute_batch(MONITOR_RECORDING_SCHEMA)?;
    let recording_columns = columns(db, "monitor_recordings")?;
    for (column, sql) in
        [("container", CONTAINER_COLUMN), ("speech_status", SPEECH_STATUS_COLUMN), ("speech_events_json", SPEECH_EVENTS_COLUMN)]
    {
        if !recording_columns.iter().any(|c| c == column) {
            db.execute_batch(sql)?;
        }
    }
    db.execute("UPDATE monitor_recordings SET speech_status = 'pending' WHERE speech_status = 'processing'", [])?;
    for sql in [
        MONITOR_RECORDING_INDEX,
        SYSTEM_METRIC_SCHEMA,
        SYSTEM_METRIC_INDEX,
        FILE_SHARE_SCHEMA,
        FILE_SHARE_TOKEN_INDEX,
        FILE_SHARE_OWNER_INDEX,
        SYSTEM_ALERT_SETTINGS_SCHEMA,
    ] {
        db.execute_batch(sql)?;
    }
    db.execute("INSERT OR IGNORE INTO system_alert_settings (id, updated_at) VALUES (1, ?1)", [now()])?;
    for sql in [
        SYSTEM_ALERT_EVENT_SCHEMA,
        SYSTEM_ALERT_EVENT_INDEX,
        SYSTEM_ALERT_STATE_SCHEMA,
        SYSTEM_ALERT_DELIVERY_SCHEMA,
        WEB_WATCHER_SCHEMA,
        WEB_WATCHER_DUE_INDEX,
    ] {
        db.execute_batch(sql)?;
    }
    Ok(())
}
