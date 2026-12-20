// Generat din app/database.py (textul SQL exact, ca sqlite_master să rămână identic).
// Python 3.14.6. Regenerare: vezi docs/rust-migration.md, etapa 8a.

pub const AI_MESSAGE_INDEX: &str = "\nCREATE INDEX IF NOT EXISTS ai_messages_user_history\nON ai_messages (\n    user_id,\n    id\n)\n";

pub const AI_MESSAGE_SCHEMA: &str = "\nCREATE TABLE IF NOT EXISTS ai_messages (\n    id INTEGER PRIMARY KEY AUTOINCREMENT,\n    user_id INTEGER NOT NULL,\n    role TEXT NOT NULL\n        CHECK (role IN ('user', 'assistant')),\n    content TEXT NOT NULL,\n    created_at TEXT NOT NULL,\n    FOREIGN KEY (user_id)\n        REFERENCES users(id)\n        ON DELETE CASCADE\n)\n";

pub const FILE_SHARE_OWNER_INDEX: &str = "\nCREATE INDEX IF NOT EXISTS file_shares_owner\nON file_shares (owner_user_id, created_at DESC)\n";

pub const FILE_SHARE_SCHEMA: &str = "\nCREATE TABLE IF NOT EXISTS file_shares (\n    id INTEGER PRIMARY KEY AUTOINCREMENT,\n    owner_user_id INTEGER NOT NULL,\n    created_by_user_id INTEGER NOT NULL,\n    token_hash TEXT NOT NULL UNIQUE,\n    relative_path TEXT NOT NULL,\n    file_name TEXT NOT NULL,\n    expires_at TEXT NOT NULL,\n    max_downloads INTEGER\n        CHECK (max_downloads IS NULL OR max_downloads > 0),\n    download_count INTEGER NOT NULL DEFAULT 0\n        CHECK (download_count >= 0),\n    created_at TEXT NOT NULL,\n    revoked_at TEXT,\n    last_downloaded_at TEXT,\n    FOREIGN KEY (owner_user_id)\n        REFERENCES users(id) ON DELETE CASCADE,\n    FOREIGN KEY (created_by_user_id)\n        REFERENCES users(id) ON DELETE CASCADE\n)\n";

pub const FILE_SHARE_TOKEN_INDEX: &str = "\nCREATE UNIQUE INDEX IF NOT EXISTS file_shares_token\nON file_shares (token_hash)\n";

pub const LOGIN_ATTEMPT_INDEX: &str = "\nCREATE INDEX IF NOT EXISTS login_attempts_lookup\nON login_attempts (\n    username COLLATE NOCASE,\n    ip_address,\n    attempted_at\n)\n";

pub const LOGIN_ATTEMPT_SCHEMA: &str = "\nCREATE TABLE IF NOT EXISTS login_attempts (\n    id INTEGER PRIMARY KEY AUTOINCREMENT,\n    username TEXT NOT NULL,\n    ip_address TEXT NOT NULL,\n    was_successful INTEGER NOT NULL\n        CHECK (was_successful IN (0, 1)),\n    attempted_at TEXT NOT NULL\n)\n";

pub const MONITOR_DEVICE_INDEX: &str = "\nCREATE INDEX IF NOT EXISTS monitor_devices_user\nON monitor_devices (\n    user_id,\n    revoked_at\n)\n";

pub const MONITOR_DEVICE_SCHEMA: &str = "\nCREATE TABLE IF NOT EXISTS monitor_devices (\n    id INTEGER PRIMARY KEY AUTOINCREMENT,\n    user_id INTEGER NOT NULL,\n    device_name TEXT NOT NULL,\n    token_hash TEXT NOT NULL UNIQUE,\n    created_at TEXT NOT NULL,\n    last_seen_at TEXT NOT NULL,\n    revoked_at TEXT,\n    FOREIGN KEY (user_id)\n        REFERENCES users(id)\n        ON DELETE CASCADE\n)\n";

pub const MONITOR_PAIRING_CODE_SCHEMA: &str = "\nCREATE TABLE IF NOT EXISTS monitor_pairing_codes (\n    code_hash TEXT PRIMARY KEY,\n    user_id INTEGER NOT NULL,\n    expires_at TEXT NOT NULL,\n    created_at TEXT NOT NULL,\n    FOREIGN KEY (user_id)\n        REFERENCES users(id)\n        ON DELETE CASCADE\n)\n";

pub const MONITOR_RECORDING_INDEX: &str = "\nCREATE INDEX IF NOT EXISTS monitor_recordings_timeline\nON monitor_recordings (\n    ended_at DESC,\n    id DESC\n)\n";

pub const MONITOR_RECORDING_SCHEMA: &str = "\nCREATE TABLE IF NOT EXISTS monitor_recordings (\n    id INTEGER PRIMARY KEY AUTOINCREMENT,\n    user_id INTEGER NOT NULL,\n    mode TEXT NOT NULL CHECK (mode IN ('audio', 'video')),\n    camera_facing TEXT\n        CHECK (\n            camera_facing IS NULL\n            OR camera_facing IN ('environment', 'user')\n        ),\n    file_name TEXT NOT NULL UNIQUE,\n    started_at TEXT NOT NULL,\n    ended_at TEXT NOT NULL,\n    size_bytes INTEGER NOT NULL CHECK (size_bytes >= 0),\n    container TEXT NOT NULL DEFAULT 'mp4'\n        CHECK (container IN ('mp4', 'webm')),\n    speech_status TEXT NOT NULL DEFAULT 'pending'\n        CHECK (\n            speech_status IN (\n                'pending',\n                'processing',\n                'complete',\n                'unavailable',\n                'failed'\n            )\n        ),\n    speech_events_json TEXT NOT NULL DEFAULT '[]',\n    created_at TEXT NOT NULL,\n    FOREIGN KEY (user_id)\n        REFERENCES users(id)\n        ON DELETE CASCADE\n)\n";

pub const MONITOR_RECORDING_SETTINGS_SCHEMA: &str = "\nCREATE TABLE IF NOT EXISTS monitor_recording_settings (\n    id INTEGER PRIMARY KEY CHECK (id = 1),\n    desired_mode TEXT NOT NULL\n        CHECK (desired_mode IN ('off', 'audio', 'video')),\n    actual_mode TEXT NOT NULL\n        CHECK (actual_mode IN ('off', 'audio', 'video')),\n    retention_hours INTEGER NOT NULL\n        CHECK (retention_hours IN (24, 48, 72, 96, 120)),\n    camera_facing TEXT NOT NULL DEFAULT 'environment'\n        CHECK (camera_facing IN ('environment', 'user')),\n    updated_at TEXT NOT NULL\n)\n";

pub const MONITOR_SESSION_INDEX: &str = "\nCREATE INDEX IF NOT EXISTS monitor_sessions_source_activity\nON monitor_sessions (\n    source_updated_at\n)\n";

pub const MONITOR_SESSION_SCHEMA: &str = "\nCREATE TABLE IF NOT EXISTS monitor_sessions (\n    session_id TEXT PRIMARY KEY,\n    source_user_id INTEGER NOT NULL,\n    viewer_user_id INTEGER,\n    offer_json TEXT NOT NULL,\n    answer_json TEXT,\n    created_at TEXT NOT NULL,\n    source_updated_at TEXT NOT NULL,\n    viewer_updated_at TEXT,\n    FOREIGN KEY (source_user_id)\n        REFERENCES users(id)\n        ON DELETE CASCADE,\n    FOREIGN KEY (viewer_user_id)\n        REFERENCES users(id)\n        ON DELETE SET NULL\n)\n";

pub const MONITOR_SOURCE_INDEX: &str = "\nCREATE INDEX IF NOT EXISTS monitor_sources_activity\nON monitor_sources (\n    last_seen_at\n)\n";

pub const MONITOR_SOURCE_SCHEMA: &str = "\nCREATE TABLE IF NOT EXISTS monitor_sources (\n    source_id TEXT PRIMARY KEY,\n    user_id INTEGER NOT NULL,\n    desired_state TEXT NOT NULL\n        CHECK (desired_state IN ('armed', 'live')),\n    actual_state TEXT NOT NULL\n        CHECK (\n            actual_state IN (\n                'armed',\n                'starting',\n                'live',\n                'error'\n            )\n        ),\n    camera_facing TEXT NOT NULL\n        CHECK (camera_facing IN ('environment', 'user')),\n    speaker_supported INTEGER NOT NULL DEFAULT 0,\n    speaker_only INTEGER NOT NULL DEFAULT 0,\n    error_message TEXT,\n    created_at TEXT NOT NULL,\n    last_seen_at TEXT NOT NULL,\n    FOREIGN KEY (user_id)\n        REFERENCES users(id)\n        ON DELETE CASCADE\n)\n";

pub const PRIVATE_MESSAGE_CONVERSATION_INDEX: &str = "\nCREATE INDEX IF NOT EXISTS private_messages_conversation\nON private_messages (\n    sender_id,\n    recipient_id,\n    id\n)\n";

pub const PRIVATE_MESSAGE_SCHEMA: &str = "\nCREATE TABLE IF NOT EXISTS private_messages (\n    id INTEGER PRIMARY KEY AUTOINCREMENT,\n    sender_id INTEGER NOT NULL,\n    recipient_id INTEGER NOT NULL,\n    content TEXT NOT NULL,\n    created_at TEXT NOT NULL,\n    read_at TEXT,\n    CHECK (sender_id != recipient_id),\n    FOREIGN KEY (sender_id)\n        REFERENCES users(id)\n        ON DELETE CASCADE,\n    FOREIGN KEY (recipient_id)\n        REFERENCES users(id)\n        ON DELETE CASCADE\n)\n";

pub const PRIVATE_MESSAGE_UNREAD_INDEX: &str = "\nCREATE INDEX IF NOT EXISTS private_messages_unread\nON private_messages (\n    recipient_id,\n    read_at,\n    id\n)\n";

pub const REGISTRATION_ATTEMPT_INDEX: &str = "\nCREATE INDEX IF NOT EXISTS registration_attempts_lookup\nON registration_attempts (\n    ip_address,\n    attempted_at\n)\n";

pub const REGISTRATION_ATTEMPT_SCHEMA: &str = "\nCREATE TABLE IF NOT EXISTS registration_attempts (\n    id INTEGER PRIMARY KEY AUTOINCREMENT,\n    ip_address TEXT NOT NULL,\n    attempted_at TEXT NOT NULL\n)\n";

pub const REGISTRATION_REQUEST_SCHEMA: &str = "\nCREATE TABLE IF NOT EXISTS registration_requests (\n    id INTEGER PRIMARY KEY AUTOINCREMENT,\n    username TEXT NOT NULL UNIQUE COLLATE NOCASE,\n    password_hash TEXT NOT NULL,\n    created_at TEXT NOT NULL\n)\n";

pub const SYSTEM_ALERT_DELIVERY_SCHEMA: &str = "\nCREATE TABLE IF NOT EXISTS system_alert_deliveries (\n    device_id INTEGER NOT NULL,\n    event_id INTEGER NOT NULL,\n    acknowledged_at TEXT NOT NULL,\n    PRIMARY KEY (device_id, event_id),\n    FOREIGN KEY (device_id)\n        REFERENCES monitor_devices(id) ON DELETE CASCADE,\n    FOREIGN KEY (event_id)\n        REFERENCES system_alert_events(id) ON DELETE CASCADE\n)\n";

pub const SYSTEM_ALERT_EVENT_INDEX: &str = "\nCREATE INDEX IF NOT EXISTS system_alert_events_timeline\nON system_alert_events (created_at DESC, id DESC)\n";

pub const SYSTEM_ALERT_EVENT_SCHEMA: &str = "\nCREATE TABLE IF NOT EXISTS system_alert_events (\n    id INTEGER PRIMARY KEY AUTOINCREMENT,\n    alert_key TEXT NOT NULL,\n    category TEXT NOT NULL,\n    severity TEXT NOT NULL CHECK (severity IN ('warning', 'critical', 'info')),\n    title TEXT NOT NULL,\n    message TEXT NOT NULL,\n    event_type TEXT NOT NULL\n        CHECK (event_type IN ('triggered', 'repeated', 'resolved', 'test')),\n    created_at TEXT NOT NULL\n)\n";

pub const SYSTEM_ALERT_SETTINGS_SCHEMA: &str = "\nCREATE TABLE IF NOT EXISTS system_alert_settings (\n    id INTEGER PRIMARY KEY CHECK (id = 1),\n    enabled INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),\n    alert_server INTEGER NOT NULL DEFAULT 1\n        CHECK (alert_server IN (0, 1)),\n    alert_charger INTEGER NOT NULL DEFAULT 1\n        CHECK (alert_charger IN (0, 1)),\n    alert_battery INTEGER NOT NULL DEFAULT 1\n        CHECK (alert_battery IN (0, 1)),\n    alert_thermal INTEGER NOT NULL DEFAULT 1\n        CHECK (alert_thermal IN (0, 1)),\n    alert_storage INTEGER NOT NULL DEFAULT 1\n        CHECK (alert_storage IN (0, 1)),\n    alert_services INTEGER NOT NULL DEFAULT 1\n        CHECK (alert_services IN (0, 1)),\n    battery_low_percent INTEGER NOT NULL DEFAULT 25\n        CHECK (battery_low_percent BETWEEN 5 AND 80),\n    storage_warning_percent INTEGER NOT NULL DEFAULT 90\n        CHECK (storage_warning_percent BETWEEN 50 AND 99),\n    thermal_warning_c REAL NOT NULL DEFAULT 42\n        CHECK (thermal_warning_c BETWEEN 30 AND 60),\n    cooldown_minutes INTEGER NOT NULL DEFAULT 60\n        CHECK (cooldown_minutes BETWEEN 5 AND 1440),\n    updated_at TEXT NOT NULL\n)\n";

pub const SYSTEM_ALERT_STATE_SCHEMA: &str = "\nCREATE TABLE IF NOT EXISTS system_alert_states (\n    alert_key TEXT PRIMARY KEY,\n    category TEXT NOT NULL,\n    severity TEXT NOT NULL CHECK (severity IN ('warning', 'critical')),\n    title TEXT NOT NULL,\n    message TEXT NOT NULL,\n    is_active INTEGER NOT NULL CHECK (is_active IN (0, 1)),\n    first_seen_at TEXT NOT NULL,\n    last_seen_at TEXT NOT NULL,\n    last_alerted_at TEXT NOT NULL,\n    resolved_at TEXT\n)\n";

pub const SYSTEM_METRIC_INDEX: &str = "\nCREATE INDEX IF NOT EXISTS system_metrics_timeline\nON system_metrics (recorded_at, id)\n";

pub const SYSTEM_METRIC_SCHEMA: &str = "\nCREATE TABLE IF NOT EXISTS system_metrics (\n    id INTEGER PRIMARY KEY AUTOINCREMENT,\n    recorded_at TEXT NOT NULL,\n    cpu_usage_percent REAL,\n    gpu_usage_percent REAL,\n    battery_temperature_c REAL,\n    cpu_temperature_c REAL,\n    gpu_temperature_c REAL,\n    skin_temperature_c REAL,\n    thermal_severity INTEGER,\n    battery_percent INTEGER,\n    voltage_v REAL,\n    current_a REAL,\n    power_w REAL\n)\n";

pub const USER_SCHEMA: &str = "\nCREATE TABLE IF NOT EXISTS users (\n    id INTEGER PRIMARY KEY AUTOINCREMENT,\n    username TEXT NOT NULL UNIQUE COLLATE NOCASE,\n    password_hash TEXT NOT NULL,\n    role TEXT NOT NULL CHECK (role IN ('admin', 'user')),\n    is_active INTEGER NOT NULL DEFAULT 1\n        CHECK (is_active IN (0, 1)),\n    created_at TEXT NOT NULL\n)\n";

pub const WEB_WATCHER_DUE_INDEX: &str = "\nCREATE INDEX IF NOT EXISTS web_watchers_due\nON web_watchers (enabled, next_check_at, id)\n";

pub const WEB_WATCHER_SCHEMA: &str = "\nCREATE TABLE IF NOT EXISTS web_watchers (\n    id INTEGER PRIMARY KEY AUTOINCREMENT,\n    name TEXT NOT NULL,\n    url TEXT NOT NULL,\n    mode TEXT NOT NULL\n        CHECK (mode IN ('change', 'contains', 'missing')),\n    needle TEXT,\n    interval_minutes INTEGER NOT NULL\n        CHECK (interval_minutes BETWEEN 15 AND 1440),\n    enabled INTEGER NOT NULL DEFAULT 1\n        CHECK (enabled IN (0, 1)),\n    last_hash TEXT,\n    last_match INTEGER CHECK (last_match IS NULL OR last_match IN (0, 1)),\n    last_status TEXT NOT NULL DEFAULT 'never'\n        CHECK (last_status IN ('never', 'ok', 'changed', 'alert', 'error')),\n    last_checked_at TEXT,\n    next_check_at TEXT,\n    last_changed_at TEXT,\n    last_error TEXT,\n    consecutive_failures INTEGER NOT NULL DEFAULT 0\n        CHECK (consecutive_failures >= 0),\n    created_at TEXT NOT NULL,\n    updated_at TEXT NOT NULL\n)\n";

// Coloanele adăugate de initialize_database pe baze vechi (textul exact, ajunge în sqlite_master).
pub const CAMERA_FACING_COLUMN: &str = "\n                ALTER TABLE monitor_recording_settings\n                ADD COLUMN camera_facing TEXT NOT NULL\n                    DEFAULT 'environment'\n                    CHECK (camera_facing IN ('environment', 'user'))\n                ";

pub const CONTAINER_COLUMN: &str = "\n                ALTER TABLE monitor_recordings\n                ADD COLUMN container TEXT NOT NULL\n                    DEFAULT 'mp4'\n                    CHECK (container IN ('mp4', 'webm'))\n                ";

pub const SPEECH_STATUS_COLUMN: &str = "\n                ALTER TABLE monitor_recordings\n                ADD COLUMN speech_status TEXT NOT NULL\n                    DEFAULT 'pending'\n                    CHECK (\n                        speech_status IN (\n                            'pending',\n                            'processing',\n                            'complete',\n                            'unavailable',\n                            'failed'\n                        )\n                    )\n                ";

pub const SPEECH_EVENTS_COLUMN: &str = "\n                ALTER TABLE monitor_recordings\n                ADD COLUMN speech_events_json TEXT NOT NULL DEFAULT '[]'\n                ";

