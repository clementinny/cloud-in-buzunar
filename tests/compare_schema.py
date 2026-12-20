"""Compară crearea și actualizarea bazei de date: Python (`initialize_database`) față de Rust
(`cloud-server init-database`).

Cazuri: bază nouă; bază în format vechi (mesaje necriptate cu limita veche, coloane lipsă,
retenție veche); a doua rulare (fără schimbări); copia bazei reale (fără schimbări, se afișează
doar rezultatul, nu datele).
Folosire: python tests/compare_schema.py <cale către cloud-server>
"""

import hashlib
import os
import shutil
import sqlite3
import stat
import subprocess
import sys
import tempfile
from pathlib import Path

PROJECT = Path(__file__).resolve().parents[1]
BINARY = Path(sys.argv[1]).resolve()
REAL_DATA = Path.home() / "cloud-in-buzunar-data"
sys.path.insert(0, str(PROJECT))


def python_init(home):
    subprocess.run([sys.executable, "-c", "from app.database import initialize_database; initialize_database()"],
                   cwd=PROJECT, env={**os.environ, "HOME": str(home)}, check=True)


def rust_init(home):
    subprocess.run([str(BINARY), "init-database"], cwd=PROJECT, check=True,
                   env={**os.environ, "HOME": str(home), "CLOUD_DATA_DIR": str(Path(home) / "cloud-in-buzunar-data")})


def decrypt(data_dir, content):
    import app.message_crypto as crypto
    crypto.DATA_DIR = data_dir
    crypto.MESSAGE_KEY_PATH = data_dir / "message-encryption-key"
    return crypto.decrypt_message_content(content)


def snapshot(home):
    data_dir = Path(home) / "cloud-in-buzunar-data"
    db = sqlite3.connect(data_dir / "cloud-in-buzunar.sqlite3")
    schema = sorted(db.execute("SELECT type, name, tbl_name, sql FROM sqlite_master WHERE name NOT LIKE 'sqlite_%'"))
    tables = [row[0] for row in db.execute("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'")]
    rows = {}
    for table in sorted(tables):
        columns = [c[1] for c in db.execute(f"PRAGMA table_info({table})")]
        kept = [c for c in columns if c != "updated_at"]
        values = db.execute(f"SELECT {', '.join(kept)} FROM {table} ORDER BY rowid").fetchall()
        if table == "private_messages":
            index = kept.index("content")
            values = [tuple(decrypt(data_dir, v) if i == index else v for i, v in enumerate(row)) for row in values]
        rows[table] = (kept, values)
    db.close()
    return schema, rows


def key_state(path):
    if not path.exists():
        return None
    return oct(stat.S_IMODE(path.stat().st_mode)), len(path.read_bytes().strip())


LEGACY = """
CREATE TABLE monitor_sources (
    source_id TEXT PRIMARY KEY,
    user_id INTEGER NOT NULL,
    desired_state TEXT NOT NULL,
    actual_state TEXT NOT NULL,
    camera_facing TEXT NOT NULL,
    error_message TEXT,
    created_at TEXT NOT NULL,
    last_seen_at TEXT NOT NULL
);
CREATE TABLE monitor_recording_settings (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    desired_mode TEXT NOT NULL,
    actual_mode TEXT NOT NULL,
    retention_hours INTEGER NOT NULL
        CHECK (retention_hours IN (24, 48)),
    updated_at TEXT NOT NULL
);
CREATE TABLE monitor_recordings (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id INTEGER NOT NULL,
    mode TEXT NOT NULL,
    camera_facing TEXT,
    file_name TEXT NOT NULL UNIQUE,
    started_at TEXT NOT NULL,
    ended_at TEXT NOT NULL,
    size_bytes INTEGER NOT NULL,
    created_at TEXT NOT NULL
);
INSERT INTO users (id, username, password_hash, role, is_active, created_at)
    VALUES (1, 'ana', 'x', 'admin', 1, '2026-01-01'), (2, 'bogdan', 'x', 'user', 1, '2026-01-01');
INSERT INTO private_messages (sender_id, recipient_id, content, created_at)
    VALUES (1, 2, 'salut', '2026-01-02'), (2, 1, 'Ședință mâine la 10 😀', '2026-01-03'), (1, 2, 'încă unul', '2026-01-04');
INSERT INTO monitor_recording_settings VALUES (1, 'audio', 'off', 24, '2026-01-01');
INSERT INTO monitor_recordings (user_id, mode, file_name, started_at, ended_at, size_bytes, created_at)
    VALUES (1, 'audio', 'r1.mp4', '2026-01-05', '2026-01-05', 10, '2026-01-05');
"""


def legacy_database(home):
    from app import database
    data_dir = Path(home) / "cloud-in-buzunar-data"
    data_dir.mkdir(parents=True)
    db = sqlite3.connect(data_dir / "cloud-in-buzunar.sqlite3")
    db.execute(database.USER_SCHEMA)
    db.execute(database.PRIVATE_MESSAGE_SCHEMA.replace(
        "content TEXT NOT NULL,", "content TEXT NOT NULL CHECK (length(content) BETWEEN 1 AND 2000),"))
    db.executescript(LEGACY)
    db.commit()
    db.close()


def main():
    failures = []

    def check(label, condition, detail=""):
        print(f"{'identic' if condition else 'DIFERIT':8} {label}" + (f": {detail}" if detail and not condition else ""))
        if not condition:
            failures.append(label)

    with tempfile.TemporaryDirectory() as root:
        root = Path(root)
        python_home, rust_home = root / "python", root / "rust"
        python_home.mkdir()
        rust_home.mkdir()
        python_init(python_home)
        rust_init(rust_home)
        p, r = snapshot(python_home), snapshot(rust_home)
        check("bază nouă: schemă", p[0] == r[0], [x for x in p[0] if x not in r[0]][:2])
        check("bază nouă: date inițiale", p[1] == r[1])
        secret = rust_home / "cloud-in-buzunar-data" / "flask-secret-key"
        check("cheia sesiunii creată de Rust (0600, 64 de caractere)", key_state(secret) == ("0o600", 64), key_state(secret))
        rust_init(rust_home)
        check("a doua rulare nu schimbă nimic", snapshot(rust_home) == r)

        legacy_python, legacy_rust = root / "legacy-python", root / "legacy-rust"
        legacy_database(legacy_python)
        shutil.copytree(legacy_python, legacy_rust)
        python_init(legacy_python)
        rust_init(legacy_rust)
        p, r = snapshot(legacy_python), snapshot(legacy_rust)
        check("bază veche: schemă după actualizare", p[0] == r[0], [x for x in p[0] if x not in r[0]][:2])
        differing = [t for t in p[1] if p[1][t] != r[1].get(t)]
        check("bază veche: date după actualizare (mesaje decriptate)", not differing, differing)
        key = legacy_rust / "cloud-in-buzunar-data" / "message-encryption-key"
        check("cheia mesajelor creată de Rust (0600)", key_state(key) == key_state(
            legacy_python / "cloud-in-buzunar-data" / "message-encryption-key"), key_state(key))

        if (REAL_DATA / "cloud-in-buzunar.sqlite3").exists():
            real = root / "real"
            (real / "cloud-in-buzunar-data").mkdir(parents=True)
            source = sqlite3.connect(REAL_DATA / "cloud-in-buzunar.sqlite3")
            target = sqlite3.connect(real / "cloud-in-buzunar-data" / "cloud-in-buzunar.sqlite3")
            source.backup(target)
            source.close()
            target.close()
            for name in ("message-encryption-key", "flask-secret-key"):
                if (REAL_DATA / name).exists():
                    shutil.copy2(REAL_DATA / name, real / "cloud-in-buzunar-data" / name)
            before = snapshot(real)
            rust_init(real)
            after = snapshot(real)
            digest = lambda s: hashlib.sha256(repr(s).encode()).hexdigest()[:12]
            check("copia bazei reale rămâne neschimbată", before == after, f"{digest(before)} != {digest(after)}")

    print("Rezultat:", "identic" if not failures else f"{len(failures)} diferențe")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
