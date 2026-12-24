"""Compară rutele web din etapa 2 între Flask și serverul Rust, pe date de test.

Rulare (din rădăcina proiectului, cu binarul compilat):
    .venv/bin/python tests/compare_rust_web.py server/target/release/cloud-server

Pornește Flask și Rust pe porturi temporare, cu un HOME temporar, deci nu atinge
datele reale. Pentru fiecare rută și fiecare tip de cookie compară codul, tipul,
corpul, antetul Vary și cookie-ul re-semnat. Apoi oprește Flask: rutele cu sesiune
validă trebuie să răspundă tot (le servește Rust), restul trebuie să dea 502.
"""

import hashlib
import http.client
import json
import os
import re
import shutil
import socket
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from datetime import datetime, timedelta, timezone
from email.utils import parsedate_to_datetime
from pathlib import Path

PROJECT = Path(__file__).resolve().parents[1]
BINARY = Path(sys.argv[1] if len(sys.argv) > 1 else "server/target/release/cloud-server").resolve()
PASSWORD = "test-password-1234"
REAL_HOME = Path.home()


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def request(port, path, cookie=None, method="GET", body=None, content_type="application/json", extra=None):
    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=30)
    headers = {"Accept": "application/json", **(extra or {})}
    if cookie:
        headers["Cookie"] = cookie
    if body is not None:
        body = body if isinstance(body, bytes) else json.dumps(body)
        headers["Content-Type"] = content_type
    connection.request(method, path, body=body, headers=headers)
    response = connection.getresponse()
    data = response.read()
    connection.close()
    headers = {name.lower(): value for name, value in response.getheaders()}
    return (response.status, response.getheader("Content-Type"), response.getheader("Vary"),
            response.getheader("Location"), response.getheader("Set-Cookie"), data, headers)


FILE_HEADERS = ("content-disposition", "content-length", "content-range", "accept-ranges", "etag",
                "last-modified", "cache-control", "x-robots-tag")


def header_problems(p, r):
    # La JSON lungimea diferă legitim: Flask adaugă un newline final și escapează non-ASCII.
    json_body = (p[1] or "").startswith("application/json")
    return [f"{name}: {p[6].get(name)!r} != {r[6].get(name)!r}" for name in FILE_HEADERS
            if p[6].get(name) != r[6].get(name) and not (json_body and name == "content-length")]


class FakeRpc(BaseHTTPRequestHandler):
    """aria2 și Transmission false: scenariile de descărcări nu ating serviciile reale."""

    calls = []
    aria2_down = False
    transmission_down = False
    ACTIVE = [{"gid": "0123456789abcdef", "status": "active", "totalLength": "3000", "completedLength": "1000",
               "downloadSpeed": "5000", "uploadSpeed": "0", "files": [{"path": "/sdcard/x/./film.mkv", "uris": []}]}]
    STOPPED = [
        {"gid": "fedcba9876543210", "status": "complete", "totalLength": "0", "completedLength": "0",
         "downloadSpeed": "0", "uploadSpeed": "0", "errorMessage": "",
         "files": [{"path": "", "uris": [{"uri": "https://example.com/dir/arhiva.zip?x=1"}]}]},
        {"gid": "1111111111111111", "status": "error", "totalLength": "300", "completedLength": "100",
         "downloadSpeed": "0", "uploadSpeed": "0", "errorMessage": "eroare de rețea",
         "bittorrent": {"info": {"name": "Torrent ș"}}, "files": []},
        {"gid": "2222222222222222", "status": "removed", "totalLength": "3", "completedLength": "1",
         "downloadSpeed": "0", "uploadSpeed": "0", "files": []},
    ]
    TORRENTS = [
        {"hash_string": "a" * 40, "name": "Linux ISO", "status": 4, "total_size": 1000, "size_when_done": 800,
         "left_until_done": 200, "percent_done": 0.75, "rate_download": 100, "rate_upload": 5, "error": 0,
         "error_string": "", "upload_ratio": 0.1, "peers_connected": 3},
        {"hash_string": "b" * 40, "name": "Seed", "status": 0, "total_size": 500, "size_when_done": 0,
         "left_until_done": 0, "percent_done": 1, "rate_download": 0, "rate_upload": 0, "error": 0,
         "error_string": "", "upload_ratio": -1, "peers_connected": 0},
        {"hash_string": "c" * 40, "status": 6, "error": 3, "error_string": "Tracker gone", "percent_done": 0.3333333,
         "total_size": 9, "left_until_done": 12, "upload_ratio": 2.5},
    ]

    def log_message(self, *args):
        pass

    def reply(self, status, payload, headers=()):
        data = json.dumps(payload).encode()
        self.send_response(status)
        for name, value in headers:
            self.send_header(name, value)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        if self.path == "/health":
            return self.reply(200, {"status": "ok"})
        return self.reply(404, {})

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers.get("Content-Length", 0))) or b"{}")
        if self.path == "/v1/chat/completions":
            FakeRpc.calls.append(("llama", body["model"], body["messages"], body["max_tokens"]))
            last = body["messages"][-1]["content"]
            if last == "eroare http":
                return self.reply(500, {"error": "fail"})
            if last == "fără choices":
                return self.reply(200, {"object": "chat.completion"})
            if last == "listă goală":
                return self.reply(200, {"choices": []})
            return self.reply(200, {"choices": [{"message": {"role": "assistant", "content": f"  Răspuns la: {last} "}}],
                                    "usage": {"prompt_tokens": len(body["messages"]), "completion_tokens": 7},
                                    "timings": {"predicted_per_second": 12.5}})
        if self.path == "/jsonrpc":
            method, params = body["method"], body["params"][1:]
            FakeRpc.calls.append(("aria2", method, params))
            if FakeRpc.aria2_down:
                return self.reply(500, {})
            gid = params[0] if params else None
            if gid == "e" * 16:
                return self.reply(400, {"id": "x", "error": {"code": 1, "message": "GID not found"}})
            if gid == "d" * 16:
                return self.reply(200, {"id": "x", "error": {"code": 1, "message": "Nu se poate opri"}})
            results = {"aria2.tellActive": FakeRpc.ACTIVE, "aria2.tellWaiting": [], "aria2.tellStopped": FakeRpc.STOPPED,
                       "aria2.addUri": "2089b05ecca3d829",
                       "aria2.getVersion": {"version": "1.37.0-test"},
                       "aria2.tellStatus": {"status": "active" if gid == "0123456789abcdef" else "complete"}}
            return self.reply(200, {"id": "x", "result": results.get(method, gid)})
        if self.headers.get("X-Transmission-Session-Id") != "sesiune-test":
            FakeRpc.calls.append(("transmission", "handshake", None))
            return self.reply(409, {}, [("X-Transmission-Session-Id", "sesiune-test")])
        FakeRpc.calls.append(("transmission", body["method"], body["params"]))
        if FakeRpc.transmission_down:
            return self.reply(500, {})
        if "f" * 40 in body["params"].get("ids", []):
            return self.reply(200, {"error": {"code": 3, "message": "invalid", "data": {"error_string": "torrent not found"}}})
        if body["method"] == "torrent_get":
            return self.reply(200, {"result": {"torrents": FakeRpc.TORRENTS}})
        if body["method"] == "torrent_add":
            source = body["params"].get("filename") or body["params"].get("metainfo", "")
            if "fail" in source or source == "ZmFpbA==":
                return self.reply(200, {"error": {"code": 3, "message": "invalid", "data": {"error_string": "invalid torrent"}}})
            key = "torrent_duplicate" if "dup" in source else "torrent_added"
            return self.reply(200, {"result": {key: {"hash_string": "e" * 40, "id": 7, "name": "test"}}})
        if body["method"] == "session_get":
            return self.reply(200, {"result": {"version": "4.1.3-test"}})
        return self.reply(200, {"result": {}})


def wait(port, path):
    for _ in range(100):
        try:
            if request(port, path)[0] == 200:
                return
        except OSError:
            pass
        time.sleep(0.2)
    raise RuntimeError(f"Serverul de pe portul {port} nu a pornit")


def main():
    temporary = tempfile.TemporaryDirectory()
    home = temporary.name
    env = {**os.environ, "HOME": home, "USERPROFILE": home}
    os.environ.update({"HOME": home, "USERPROFILE": home})
    sys.path.insert(0, str(PROJECT))
    from app import database

    database.initialize_database()
    admin = database.create_user("admin", PASSWORD, role="admin")
    member = database.create_user("member", PASSWORD, role="user")
    database.create_user("inactive", PASSWORD, role="user")
    database.create_private_message(admin, member, "salut")
    database.create_private_message(admin, member, "al doilea")
    now = datetime.now(timezone.utc)
    for minutes in (3000, 600, 30, 2):
        database.record_system_metric({
            "recorded_at": (now - timedelta(minutes=minutes)).isoformat(),
            "cpu_usage_percent": 12.5, "battery_percent": 76, "thermal_severity": "normal",
        })
    database.sync_system_alert_conditions([{
        "alert_key": "battery:low", "category": "battery", "severity": "warning",
        "title": "Battery low", "message": "Bateria are 10%.",
    }], 30)

    from app.main import app  # creează cheia sesiunii înainte de pornirea lui Rust

    db_path = Path(home) / "cloud-in-buzunar-data" / "cloud-in-buzunar.sqlite3"
    # Python și Rust vorbesc cu aria2 și Transmission false (FakeRpc); secretul copiat e doar un fișier de test.
    real_secret = REAL_HOME / "cloud-in-buzunar-data" / "aria2" / "rpc-secret"
    if real_secret.is_file():
        (db_path.parent / "aria2").mkdir(exist_ok=True)
        shutil.copy(real_secret, db_path.parent / "aria2" / "rpc-secret")
    # Python citește bateria cu termux-battery-status; Rust primește aceeași citire (agentul e oprit).
    battery = json.loads(subprocess.run(["termux-battery-status"], capture_output=True, text=True, timeout=20).stdout)
    battery_seed = f"{battery.get('percentage', '')}|{battery.get('temperature', '')}|{battery.get('status', '')}"
    python_port, rust_port = free_port(), free_port()
    fake_rpc = ThreadingHTTPServer(("127.0.0.1", 0), FakeRpc)
    threading.Thread(target=fake_rpc.serve_forever, daemon=True).start()
    rpc_port = fake_rpc.server_address[1]
    # Scriptul de servicii fals: notează comenzile și eșuează când există fișierul `fail`.
    fake_services = Path(home) / "servicii-false"
    fake_services.mkdir()
    (fake_services / "cloud-services.sh").write_text(
        f'#!{shutil.which("sh")}\necho "$@" >> "$(dirname "$0")/calls.log"\n[ -f "$(dirname "$0")/fail" ] && exit 1\nexit 0\n')
    (fake_services / "cloud-services.sh").chmod(0o755)
    # Un „llama-server” fals: doar numele din linia de comandă, ca Rust și Python să-l considere pornit.
    fake_llama = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(100000)", "llama-server",
                                   "--port", str(rpc_port), "qwen2.5-1.5b-instruct-q4_k_m.gguf"])
    python = subprocess.Popen(
        [sys.executable, "-c",
         f"import app.downloads as d; d.ARIA2_RPC_URL = 'http://127.0.0.1:{rpc_port}/jsonrpc'; "
         f"d.TRANSMISSION_RPC_URL = 'http://127.0.0.1:{rpc_port}/transmission/rpc'; "
         f"import app.ai_runtime as r; r.LLAMA_HEALTH_URL = 'http://127.0.0.1:{rpc_port}/health'; "
         f"r.get_server_pids = lambda: [{fake_llama.pid}]; "
         f"import app.ai as ai; ai.LLAMA_CHAT_URL = 'http://127.0.0.1:{rpc_port}/v1/chat/completions'; "
         f"import app.service_control as sc, pathlib; sc.SERVICE_MANAGER = pathlib.Path('{fake_services}/cloud-services.sh'); "
         f"from app.main import app; app.run(host='127.0.0.1', port={python_port}, threaded=True)"],
        cwd=PROJECT, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
    )
    rust = subprocess.Popen(
        [str(BINARY)], cwd=PROJECT, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        env={**env, "CLOUD_DATA_DIR": str(db_path.parent), "CLOUD_RUST_PORT": str(rust_port),
             "CLOUD_API_PORT": str(python_port), "CLOUD_RUST_AGENT": "false",
             "CLOUD_RUST_TEST_BATTERY": battery_seed, "CLOUD_RUST_ARIA2_PORT": str(rpc_port),
             "CLOUD_RUST_TRANSMISSION_PORT": str(rpc_port), "CLOUD_RUST_LLAMA_PORT": str(rpc_port),
             "CLOUD_RUST_SERVICE_MANAGER": str(fake_services / "cloud-services.sh"),
             # Etapa 8g: COMPARE_RUST_STANDALONE=1 compară Rust fără Python în spate.
             **({"CLOUD_RUST_STANDALONE": "true"} if os.environ.get("COMPARE_RUST_STANDALONE") else {})},
    )
    failures = []
    try:
        wait(python_port, "/api/health")
        wait(rust_port, "/api/live")

        def login(name):
            reply = request(python_port, "/api/auth/login", method="POST",
                            body={"username": name, "password": PASSWORD})
            status, set_cookie = reply[0], reply[4]
            assert status == 200, (name, status)
            return set_cookie.split(";")[0]

        cookies = {"admin": login("admin"), "member": login("member"), "inactive": login("inactive")}
        database.set_user_active("inactive", False)
        serializer = app.session_interface.get_signing_serializer(app)
        real_time = time.time
        time.time = lambda: real_time() - 13 * 3600
        cookies["expired"] = "cloud_in_buzunar_session=" + serializer.dumps({"_permanent": True, "user_id": admin})
        time.time = real_time
        name, value = cookies["admin"].split("=", 1)
        cookies["tampered"] = f"{name}={value[:-2]}AA"
        cookies["missing-user"] = "cloud_in_buzunar_session=" + serializer.dumps({"_permanent": True, "user_id": 999})
        cookies["none"] = None

        paths = [
            "/api/auth/me", "/api/messages/unread", "/api/monitor/status", "/api/system/history",
            "/api/system/history?hours=168", "/api/system/history?hours=7", "/api/system/alerts?limit=100",
            "/api/system/alerts?limit=1", "/api/system/alerts?limit=0", "/status", "/messages",
            "/api/system/status", "/api/ai/status",
        ]
        volatile = {("web", "Worker PID"), ("web", "Device uptime"), ("web", "1-minute load"), ("database", "Check"), ("memory", "Available"), ("memory", "Swap used"),
                    ("battery", "Temperature")}

        def normalize(path, data):
            if path == "/api/system/status" and isinstance(data, dict) and "services" in data:
                data["generated_at"] = None
                for service in data["services"]:
                    for item in service["metrics"]:
                        if (service["id"], item["label"]) in volatile:
                            item["value"] = None
            if path == "/api/ai/status" and isinstance(data, dict):
                data.pop("idle_seconds", None)
            return data

        def compare(label, path, cookie, extra=None):
            p = request(python_port, path, cookie, extra=extra)
            r = request(rust_port, path, cookie, extra=extra)
            problems = header_problems(p, r)
            for index, field in ((0, "cod"), (1, "tip"), (2, "Vary"), (3, "Location")):
                if p[index] != r[index]:
                    problems.append(f"{field}: {p[index]!r} != {r[index]!r}")
            if (p[1] or "").startswith("application/json"):
                p_json, r_json = normalize(path, json.loads(p[5])), normalize(path, json.loads(r[5]))
                if p_json != r_json and isinstance(p_json, dict) and "services" in p_json:
                    for ps, rs in zip(p_json["services"], r_json.get("services", [])):
                        if ps != rs:
                            problems.append(f"serviciul {ps.get('id')}: {ps} != {rs}")
                    if len(problems) == 0:
                        problems.append(f"corp JSON diferit: {p_json} != {r_json}")
                elif p_json != r_json:
                    problems.append(f"corp JSON diferit:\n  py {p[5][:300]!r}\n  rs {r[5][:300]!r}")
            elif p[5] != r[5]:
                problems.append("corp diferit")
            if bool(p[4]) != bool(r[4]):
                problems.append(f"Set-Cookie: {p[4]!r} != {r[4]!r}")
            elif p[4]:
                pv, *pa = [x.strip() for x in p[4].split(";")]
                rv, *ra = [x.strip() for x in r[4].split(";")]
                expires = lambda attrs: parsedate_to_datetime(attrs[0].split("=", 1)[1])
                if [a for a in pa if not a.startswith("Expires")] != [a for a in ra if not a.startswith("Expires")]:
                    problems.append(f"atribute cookie: {pa} != {ra}")
                elif abs((expires(pa) - expires(ra)).total_seconds()) > 3:
                    problems.append("Expires diferit")
                elif pv != rv and serializer.loads(rv.split("=", 1)[1], max_age=43200) != serializer.loads(pv.split("=", 1)[1], max_age=43200):
                    problems.append("conținutul sesiunii re-semnate diferă")
            status = "identic" if not problems else "DIFERIT"
            print(f"{status:8} {p[0]} {label:12} {path}")
            for problem in problems:
                print("         ", problem)
                failures.append((label, path, problem))

        signed = {"admin", "member"}
        pages = {"/status", "/messages"}

        def login_page_check(label, path, cookie):
            """Fără sesiune validă, Rust arată doar formularul neutru de login (schimbare voită)."""
            reply = request(rust_port, path, cookie)
            body = reply[5].decode("utf-8", "replace")
            ok = (reply[0] == 200 and "<title>Sign in</title>" in body and "My personal cloud" not in body
                  and reply[6].get("cache-control") == "private, no-store")
            print(f"{'identic' if ok else 'DIFERIT':8} {reply[0]} {label:12} {path} (login)")
            if not ok:
                failures.append((label, path, f"pagina de login lipsește: {reply[0]}"))

        for label, cookie in cookies.items():
            for path in paths:
                if path in pages and label not in signed:
                    login_page_check(label, path, cookie)
                else:
                    compare(label, path, cookie)
        for path in ("/", "/ai", "/media", "/monitor", "/monitor/source", "/watchers", "/downloads"):
            login_page_check("fără", path, None)
            login_page_check("expirat", path, cookies.get("expired"))
            reply = request(rust_port, path, cookies["admin"])
            ok = reply[0] == 200 and "<title>Sign in</title>" not in reply[5].decode("utf-8", "replace")
            print(f"{'identic' if ok else 'DIFERIT':8} {reply[0]} admin        {path} (pagina reală)")
            if not ok:
                failures.append(("admin", path, "pagina reală lipsește"))
        static = (PROJECT / "app" / "static" / "js" / "app.js").read_bytes()
        for label, cookie, expected in (("fără", None, 404), ("expirat", cookies.get("expired"), 404),
                                        ("admin", cookies["admin"], 200), ("member", cookies["member"], 200)):
            reply = request(rust_port, "/static/js/app.js", cookie)
            ok = reply[0] == expected and (expected != 200 or reply[5] == static)
            print(f"{'identic' if ok else 'DIFERIT':8} {reply[0]} {label:12} /static/js/app.js")
            if not ok:
                failures.append((label, "/static/js/app.js", f"{reply[0]} în loc de {expected}"))
        for headers, expected in (({"X-Forwarded-For": "198.51.100.1"}, {"status"}), ({}, {"service", "runtime", "status"})):
            reply = request(rust_port, "/api/live", extra=headers)
            keys = set(json.loads(reply[5]))
            ok = keys == expected
            print(f"{'identic' if ok else 'DIFERIT':8} {reply[0]} /api/live {'din afară' if headers else 'local'}: {sorted(keys)}")
            if not ok:
                failures.append(("live", "/api/live", f"{keys}"))

        # Autentificare: fiecare cerere rulează pe aceeași stare a bazei (restaurată din copie),
        # o dată la Flask și o dată la Rust; se compară răspunsul și tabelele modificate.
        from werkzeug.security import check_password_hash, generate_password_hash
        live = sqlite3.connect(db_path)
        live.execute(
            "INSERT INTO registration_requests (username, password_hash, created_at) VALUES (?, ?, ?)",
            ("cerere.test", generate_password_hash("parola-cererii-123"), datetime.now(timezone.utc).isoformat()),
        )
        live.commit()
        request_id = live.execute("SELECT id FROM registration_requests").fetchone()[0]
        live.close()

        def dump():
            connection = sqlite3.connect(db_path)
            tables = {
                "users": connection.execute("SELECT id, username, role, is_active FROM users ORDER BY id").fetchall(),
                "requests": connection.execute("SELECT id, username FROM registration_requests ORDER BY id").fetchall(),
                "logins": connection.execute(
                    "SELECT username, ip_address, was_successful FROM login_attempts ORDER BY id").fetchall(),
                "registrations": connection.execute("SELECT ip_address FROM registration_attempts ORDER BY id").fetchall(),
                "shares": connection.execute(
                    "SELECT id, owner_user_id, created_by_user_id, relative_path, file_name, max_downloads, download_count,"
                    " last_downloaded_at IS NOT NULL, revoked_at IS NOT NULL FROM file_shares ORDER BY id").fetchall(),
                "tokens": [row[0] for row in connection.execute("SELECT token_hash FROM file_shares")],
                "tree": tree(),
                "sources": connection.execute(
                    "SELECT source_id, desired_state, camera_facing, speaker_only FROM monitor_sources ORDER BY source_id"
                ).fetchall(),
                "sessions": connection.execute(
                    "SELECT session_id, viewer_user_id, answer_json, viewer_updated_at IS NOT NULL FROM monitor_sessions"
                    " ORDER BY session_id").fetchall(),
                "pairing": connection.execute("SELECT user_id FROM monitor_pairing_codes ORDER BY user_id").fetchall(),
                "devices": connection.execute("SELECT id, user_id, device_name FROM monitor_devices ORDER BY id").fetchall(),
                "recordings": [(row[0], re.sub(r"[0-9a-f]{32}", "U", row[1]), *row[2:]) for row in connection.execute(
                    "SELECT id, file_name, user_id, mode, camera_facing, started_at, ended_at, size_bytes, container"
                    " FROM monitor_recordings ORDER BY id")],
                "recording_settings": connection.execute(
                    "SELECT desired_mode, actual_mode, retention_hours, camera_facing FROM monitor_recording_settings"
                ).fetchall(),
                "device_seen": connection.execute(
                    "SELECT id, last_seen_at != '2020-01-01T00:00:00+00:00' FROM monitor_devices ORDER BY id").fetchall(),
                "media": media_tree(),
                "ai": connection.execute("SELECT user_id, role, content FROM ai_messages ORDER BY id").fetchall(),
                "ai_activity": (db_path.parent / "ai" / "last-activity").exists(),
                "watchers": connection.execute(
                    "SELECT id, name, url, mode, needle, interval_minutes, enabled, next_check_at IS NOT NULL,"
                    " last_hash IS NOT NULL, last_match, last_status, last_checked_at IS NOT NULL,"
                    " last_changed_at IS NOT NULL, last_error, consecutive_failures FROM web_watchers ORDER BY id").fetchall(),
                "watcher_events": connection.execute(
                    "SELECT alert_key, severity, title, message, event_type FROM system_alert_events"
                    " WHERE category = 'watcher' ORDER BY id").fetchall(),
                "messages": [(row[0], row[1], row[2], decrypt_or_error(row[3]), row[4] is not None) for row in connection.execute(
                    "SELECT id, sender_id, recipient_id, content, read_at FROM private_messages ORDER BY id")],
                "monitor_files": sorted(
                    re.sub(r"[0-9a-f]{32}", "U", path.relative_to(db_path.parent).as_posix())
                    for folder in ("monitor-recordings", "monitor-browser-audio")
                    for path in (db_path.parent / folder).glob("*")),
                "hashes": connection.execute(
                    "SELECT username, password_hash FROM registration_requests ORDER BY id").fetchall(),
            }
            connection.close()
            return tables

        uploads_root = db_path.parent / "uploads"

        def tree():
            """Seifurile de pe disc: tip, mărime, conținut și ținta legăturilor."""
            found = []
            if not uploads_root.exists():
                return found
            for base, dirs, names in os.walk(uploads_root):
                for name in sorted(dirs + names):
                    path = Path(base) / name
                    relative = path.relative_to(uploads_root).as_posix()
                    if path.is_symlink():
                        found.append((relative, "link", os.readlink(path)))
                    elif path.is_dir():
                        found.append((relative, "dir", None))
                    else:
                        found.append((relative, "file", hashlib.sha256(path.read_bytes()).hexdigest()))
            return sorted(found)

        from app.message_crypto import decrypt_message_content

        def decrypt_or_error(stored):
            try:
                return decrypt_message_content(stored)
            except Exception as problem:
                return f"<eroare {type(problem).__name__}>"

        def media_tree():
            """Biblioteca media; ID-urile aleatoare ale încărcărilor devin <id>."""
            import re
            root, found = db_path.parent / "media", []
            for base, dirs, names in os.walk(root):
                for name in dirs + names:
                    path = Path(base) / name
                    relative = re.sub(r"[0-9a-f]{32}", "<id>", path.relative_to(root).as_posix())
                    if path.is_symlink():
                        found.append((relative, "link"))
                    elif path.is_dir():
                        found.append((relative, "dir"))
                    else:
                        data = path.read_bytes()
                        content = json.loads(data) if name.endswith(".json") else hashlib.sha256(data).hexdigest()
                        found.append((relative, oct(path.stat().st_mode & 0o777), json.dumps(content, sort_keys=True)))
            return sorted(found)

        def restore(snapshot):
            connection = sqlite3.connect(db_path)
            snapshot.backup(connection)
            connection.close()
            for folder in SNAPSHOT_FOLDERS:
                saved, live_folder = files_snapshot / folder, db_path.parent / folder
                shutil.rmtree(live_folder, ignore_errors=True)
                if saved.exists():
                    shutil.copytree(saved, live_folder, symlinks=True)

        def cookie_value(header):
            return header.split(";")[0].split("=", 1)[1] if header else None

        files_snapshot = Path(tempfile.mkdtemp()) / "fisiere"
        SNAPSHOT_FOLDERS = ("uploads", "monitor-recordings", "monitor-browser-audio", "media")

        def mutate(label, method, path, body=None, cookie=None, content_type="application/json", setup=None, password=None,
                   extra=None, ignore=(), transform=None):
            snapshot = sqlite3.connect(":memory:")
            sqlite3.connect(db_path).backup(snapshot)
            shutil.rmtree(files_snapshot, ignore_errors=True)
            files_snapshot.mkdir(parents=True)
            for folder in SNAPSHOT_FOLDERS:
                if (db_path.parent / folder).exists():
                    shutil.copytree(db_path.parent / folder, files_snapshot / folder, symlinks=True)
            results = []
            for port in (python_port, rust_port):
                restore(snapshot)
                if setup:
                    connection = sqlite3.connect(db_path)
                    connection.executescript(setup)
                    connection.close()
                results.append((request(port, path, cookie, method, body, content_type, extra), dump()))
            (p, p_db), (r, r_db) = results
            problems = []
            problems += header_problems(p, r)
            for index, field in ((0, "cod"), (1, "tip"), (2, "Vary")):
                if p[index] != r[index]:
                    problems.append(f"{field}: {p[index]!r} != {r[index]!r}")
            if (p[1] or "").startswith("application/json") and (r[1] or "").startswith("application/json"):
                p_body, r_body = json.loads(p[5]), json.loads(r[5])
                for reply, db in ((p_body, p_db), (r_body, r_db)):
                    url = reply.get("url") if isinstance(reply, dict) else None
                    url = url if isinstance(url, str) and url.startswith("/s/") else None
                    if url and hashlib.sha256(url[3:].encode()).hexdigest() not in db["tokens"]:
                        problems.append(f"linkul {url[:12]}… nu e în baza de date")
                    if url and len(url) != 46:
                        problems.append(f"lungime token: {len(url) - 3}")
                    for key in ignore:
                        outer, _, inner = key.partition(".")
                        if isinstance(reply, dict) and inner and isinstance(reply.get(outer), dict):
                            reply[outer].pop(inner, None)
                        elif isinstance(reply, dict) and not inner:
                            reply.pop(key, None)
                    if transform and isinstance(reply, dict):
                        transform(reply)
                if p_body != r_body:
                    problems.append(f"corp: {p[5][:200]!r} != {r[5][:200]!r}")
            elif p[5] != r[5]:
                problems.append(f"corp: {p[5][:120]!r} != {r[5][:120]!r}")
            if bool(p[4]) != bool(r[4]):
                problems.append(f"Set-Cookie: {p[4]!r} != {r[4]!r}")
            elif p[4]:
                pa = [a.strip() for a in p[4].split(";")[1:] if not a.strip().startswith("Expires")]
                ra = [a.strip() for a in r[4].split(";")[1:] if not a.strip().startswith("Expires")]
                pv, rv = cookie_value(p[4]), cookie_value(r[4])
                if pa != ra or ("Max-Age=0" in pa and p[4] != r[4]):
                    problems.append(f"atribute cookie: {p[4]!r} != {r[4]!r}")
                elif pv and rv and serializer.loads(pv, max_age=43200) != serializer.loads(rv, max_age=43200):
                    problems.append("conținutul sesiunii diferă")
            p_hashes, r_hashes = p_db.pop("hashes"), r_db.pop("hashes")
            p_db.pop("tokens"), r_db.pop("tokens")
            if p_db != r_db:
                problems.append(f"baza de date: {p_db} != {r_db}")
            if password:
                for (name, hashed) in r_hashes:
                    if name != "cerere.test" and not check_password_hash(hashed, password):
                        problems.append("parola generată de Rust nu e acceptată de werkzeug")
            restore(snapshot)
            print(f"{'identic' if not problems else 'DIFERIT':8} {p[0]} {label}")
            for problem in problems:
                print("         ", problem)
                failures.append((label, path, problem))

        five_failed = "".join(
            f"INSERT INTO login_attempts (username, ip_address, was_successful, attempted_at) "
            f"VALUES ('admin', '127.0.0.1', 0, '{datetime.now(timezone.utc).isoformat()}');" for _ in range(5))
        five_registrations = "".join(
            f"INSERT INTO registration_attempts (ip_address, attempted_at) "
            f"VALUES ('127.0.0.1', '{datetime.now(timezone.utc).isoformat()}');" for _ in range(5))
        login = "/api/auth/login"
        mutate("login corect", "POST", login, {"username": "admin", "password": PASSWORD})
        mutate("login cu spații și majuscule", "POST", login, {"username": "  ADMIN ", "password": PASSWORD})
        mutate("login parolă greșită", "POST", login, {"username": "admin", "password": "gresit"})
        mutate("login utilizator inexistent", "POST", login, {"username": "nimeni", "password": PASSWORD})
        mutate("login utilizator inactiv", "POST", login, {"username": "inactive", "password": PASSWORD})
        mutate("login fără câmpuri", "POST", login, {})
        mutate("login corp text", "POST", login, b"username=admin", content_type="text/plain")
        mutate("login nume numeric", "POST", login, {"username": 5, "password": PASSWORD})
        mutate("login greșit cu sesiune", "POST", login, {"username": "admin", "password": "gresit"}, cookies["member"])
        mutate("login corect cu sesiune", "POST", login, {"username": "admin", "password": PASSWORD}, cookies["member"])
        mutate("login după 5 eșecuri", "POST", login, {"username": "admin", "password": PASSWORD}, setup=five_failed)
        forwarded = {"X-Forwarded-For": "198.51.100.7"}
        mutate("login greșit, IP din Caddy", "POST", login, {"username": "admin", "password": "gresit"}, extra=forwarded)
        mutate("login după 5 eșecuri de la alt IP", "POST", login, {"username": "admin", "password": PASSWORD},
               setup=five_failed, extra=forwarded)
        mutate("login cu X-Forwarded-For gol", "POST", login, {"username": "admin", "password": "gresit"},
               extra={"X-Forwarded-For": "198.51.100.7, "})
        mutate("logout cu sesiune", "POST", "/api/auth/logout", {}, cookies["admin"])
        mutate("logout fără sesiune", "POST", "/api/auth/logout")
        register = "/api/auth/register"
        mutate("cerere cont validă", "POST", register, {"username": "nou.user", "password": "parola-noua-1234"},
               password="parola-noua-1234")
        mutate("cerere cont cu sesiune", "POST", register, {"username": "nou.doi", "password": "parola-noua-1234"},
               cookies["member"], password="parola-noua-1234")
        mutate("cerere parolă scurtă", "POST", register, {"username": "nou.user", "password": "scurta"})
        mutate("cerere nume invalid", "POST", register, {"username": "a b", "password": "parola-noua-1234"})
        mutate("cerere nume existent", "POST", register, {"username": "Admin", "password": "parola-noua-1234"})
        mutate("cerere fără parolă", "POST", register, {"username": "nou.user"})
        mutate("cerere după 5 încercări", "POST", register, {"username": "nou.user", "password": "parola-noua-1234"},
               setup=five_registrations)
        mutate("cerere după 5 încercări de la alt IP", "POST", register,
               {"username": "nou.user", "password": "parola-noua-1234"}, setup=five_registrations, extra=forwarded,
               password="parola-noua-1234")
        approve = f"/api/admin/registrations/{request_id}/approve"
        mutate("aprobare", "POST", approve, None, cookies["admin"])
        mutate("aprobare inexistentă", "POST", "/api/admin/registrations/99999/approve", None, cookies["admin"])
        mutate("aprobare de membru", "POST", approve, None, cookies["member"])
        mutate("aprobare fără sesiune", "POST", approve)
        mutate("respingere", "DELETE", f"/api/admin/registrations/{request_id}", None, cookies["admin"])
        mutate("respingere inexistentă", "DELETE", "/api/admin/registrations/99999", None, cookies["admin"])
        compare("admin", "/api/admin/registrations", cookies["admin"])

        # Fișiere (etapa 4a): seifuri de test cu nume diacritice, dosare, arhive și o legătură în afara seifului.
        import hashlib
        uploads = db_path.parent / "uploads"
        vault, other = uploads / str(admin), uploads / str(member)
        (vault / "Docs" / "Ana").mkdir(parents=True, exist_ok=True)
        other.mkdir(parents=True, exist_ok=True)
        (vault / "raport final.pdf").write_bytes(bytes(range(256)) * 40)
        (vault / "Ședință.txt").write_text("procesul verbal\n", encoding="utf-8")
        (vault / "arhiva.tar.gz").write_bytes(b"\x1f\x8b" + b"0" * 50)
        (vault / "Docs" / "notes.md").write_text("# note\n", encoding="utf-8")
        (vault / "Docs" / "b.TXT").write_text("B", encoding="utf-8")
        (vault / "Docs" / "A.txt").write_text("A", encoding="utf-8")
        (vault / "gol.bin").write_bytes(b"")
        (other / "secret.txt").write_text("doar al membrului", encoding="utf-8")
        (vault / "link-afara").symlink_to(other / "secret.txt")
        for path in ("/api/files", "/api/files?path=Docs", "/api/files?path=Docs%2FAna", "/api/files?path=nimic",
                     "/api/files?path=raport+final.pdf", "/api/files?path=Docs%2F..", "/api/files?path=%2Fetc",
                     "/api/files/raport%20final.pdf", "/api/files/%C8%98edin%C8%9B%C4%83.txt", "/api/files/Docs/notes.md",
                     "/api/files/Docs/A.txt", "/api/files/arhiva.tar.gz", "/api/files/gol.bin", "/api/files/link-afara",
                     "/api/files/nimic.txt", "/api/files/Docs", "/api/files/Docs/../raport%20final.pdf",
                     "/api/admin/vaults", f"/api/admin/vaults/{member}/files", f"/api/admin/vaults/{member}/files/secret.txt",
                     "/api/admin/vaults/999/files", "/api/shares"):
            compare("admin", path, cookies["admin"])
        for path in ("/api/files", "/api/admin/vaults", f"/api/admin/vaults/{admin}/files", "/api/files/secret.txt",
                     "/api/shares", f"/api/shares?owner_user_id={admin}", f"/api/shares?owner_user_id={member}"):
            compare("member", path, cookies["member"])
        compare("fără", "/api/files/raport%20final.pdf", None)
        for value in ("bytes=0-9", "bytes=100-", "bytes=-4", "bytes=10200-20000", "bytes=999999-", "bytes=0-1,4-5",
                      "bytes=abc", "bytes=-0"):
            compare(f"Range {value}", "/api/files/raport%20final.pdf", cookies["admin"], {"Range": value})
        compare("Range fișier gol", "/api/files/gol.bin", cookies["admin"], {"Range": "bytes=0-"})
        etag = request(python_port, "/api/files/raport%20final.pdf", cookies["admin"])[6]["etag"]
        compare("If-None-Match", "/api/files/raport%20final.pdf", cookies["admin"], {"If-None-Match": etag})

        def make_share(path, name, hours=24, max_downloads=None):
            token = __import__("secrets").token_urlsafe(32)
            database.create_file_share(
                owner_user_id=admin, created_by_user_id=admin,
                token_hash=hashlib.sha256(token.encode()).hexdigest(), relative_path=path, file_name=name,
                expires_at=(datetime.now(timezone.utc) + timedelta(hours=hours)).isoformat(),
                max_downloads=max_downloads)
            return token

        good = make_share("raport final.pdf", "raport final.pdf")
        diacritic = make_share("Ședință.txt", "Ședință.txt")
        expired = make_share("raport final.pdf", "raport final.pdf", hours=-1)
        once = make_share("Docs/notes.md", "notes.md", max_downloads=1)
        missing = make_share("dispărut.pdf", "dispărut.pdf")
        escape = make_share("link-afara", "secret.txt")
        compare("admin", "/api/shares", cookies["admin"])
        mutate("link public", "GET", f"/s/{good}")
        mutate("link public cu diacritice", "GET", f"/s/{diacritic}")
        mutate("link public Range", "GET", f"/s/{good}", extra={"Range": "bytes=5-15"})
        mutate("link public Range nesatisfiabil", "GET", f"/s/{good}", extra={"Range": "bytes=999999-"})
        mutate("link public cu sesiune", "GET", f"/s/{good}", cookie=cookies["member"])
        mutate("link expirat", "GET", f"/s/{expired}")
        mutate("link cu limită", "GET", f"/s/{once}")
        mutate("link epuizat", "GET", f"/s/{once}", setup="UPDATE file_shares SET download_count = 1;")
        mutate("link revocat", "GET", f"/s/{good}", setup="UPDATE file_shares SET revoked_at = '2026-01-01T00:00:00+00:00';")
        mutate("link fișier lipsă", "GET", f"/s/{missing}")
        mutate("link în afara seifului", "GET", f"/s/{escape}")
        mutate("link scurt", "GET", "/s/scurt")
        mutate("link necunoscut", "GET", "/s/" + "x" * 43)

        # Scrieri (etapa 4b): fiecare scenariu pornește de la aceleași fișiere și aceeași bază.
        A, M = cookies["admin"], cookies["member"]
        folders = "/api/folders"
        for label, body in (("dosar nou", {"name": "Nou"}), ("dosar în subdosar", {"path": "Docs", "name": "Sub"}),
                            ("dosar cu spații în jur", {"name": "  Ședințe 2026  "}), ("dosar existent", {"name": "Docs"}),
                            ("dosar peste fișier", {"name": "gol.bin"}), ("dosar în dosar lipsă", {"path": "nimic", "name": "x"}),
                            ("dosar în fișier", {"path": "raport final.pdf", "name": "x"}), ("dosar fără nume", {}),
                            ("dosar nume punct", {"name": " . "}), ("dosar nume cu /", {"name": "a/b"}),
                            ("dosar nume număr", {"name": 5}), ("dosar cale număr", {"path": 5, "name": "x"}),
                            ("dosar nume lung", {"name": "ă" * 101}), ("dosar cu ..", {"path": "Docs/..", "name": "x"})):
            mutate(label, "POST", folders, body, A)
        mutate("dosar corp text", "POST", folders, "x", A, content_type="text/plain")
        mutate("dosar fără sesiune", "POST", folders, {"name": "Nou"})
        mutate("dosar admin în alt seif", "POST", f"/api/admin/vaults/{member}/folders", {"name": "De la admin"}, A)
        mutate("dosar admin seif inexistent", "POST", "/api/admin/vaults/999/folders", {"name": "x"}, A)
        mutate("dosar membru pe ruta admin", "POST", f"/api/admin/vaults/{admin}/folders", {"name": "x"}, M)
        entries = "/api/entries/"
        for label, path, body in (("redenumire fișier", "raport%20final.pdf", {"name": "raport nou.pdf"}),
                                  ("redenumire același nume", "raport%20final.pdf", {"name": " raport final.pdf "}),
                                  ("redenumire peste existent", "raport%20final.pdf", {"name": "arhiva.tar.gz"}),
                                  ("redenumire dosar", "Docs", {"name": "Documente"}),
                                  ("redenumire în subdosar", "Docs/A.txt", {"name": "Ă.txt"}),
                                  ("redenumire lipsă", "nimic.txt", {"name": "x"}),
                                  ("redenumire nume gol", "gol.bin", {"name": "  "}),
                                  ("redenumire legătură externă", "link-afara", {"name": "x"})):
            mutate(label, "PATCH", entries + path, body, A)
        mutate("redenumire admin în alt seif", "PATCH", f"/api/admin/vaults/{member}/entries/secret.txt", {"name": "s.txt"}, A)
        for label, path in (("ștergere fișier", "/api/files/Docs/A.txt"), ("ștergere fișier diacritice",
                            "/api/files/%C8%98edin%C8%9B%C4%83.txt"), ("ștergere dosar ca fișier", "/api/files/Docs"),
                            ("ștergere fișier lipsă", "/api/files/nimic"), ("ștergere legătură externă", "/api/files/link-afara"),
                            ("ștergere dosar", "/api/folders/Docs"), ("ștergere fișier ca dosar", "/api/folders/gol.bin"),
                            ("ștergere cu ..", "/api/folders/Docs/.."),
                            ("ștergere admin alt seif", f"/api/admin/vaults/{member}/files/secret.txt"),
                            ("ștergere dosar admin seif inexistent", "/api/admin/vaults/999/folders/x")):
            mutate(label, "DELETE", path, None, A)
        mutate("ștergere membru pe ruta admin", "DELETE", f"/api/admin/vaults/{admin}/files/gol.bin", None, M)
        shares = "/api/shares"
        made = ("url", "expires_at")
        for label, body, cookie in (("link nou", {"path": "raport final.pdf", "expiry_hours": 24}, A),
                                    ("link cu limită", {"path": "Docs/notes.md", "expiry_hours": "72", "max_downloads": 3}, A),
                                    ("link limită goală", {"path": "gol.bin", "expiry_hours": 1, "max_downloads": ""}, A),
                                    ("link diacritice", {"path": "Ședință.txt", "expiry_hours": 720}, A),
                                    ("link expirare greșită", {"path": "gol.bin", "expiry_hours": 5}, A),
                                    ("link fără expirare", {"path": "gol.bin"}, A),
                                    ("link limită 0", {"path": "gol.bin", "expiry_hours": 1, "max_downloads": 0}, A),
                                    ("link expirare zecimală", {"path": "gol.bin", "expiry_hours": 24.0}, A),
                                    ("link fără cale", {"expiry_hours": 24}, A),
                                    ("link cale cu ..", {"path": "Docs/../gol.bin", "expiry_hours": 24}, A),
                                    ("link fișier lipsă", {"path": "nimic.pdf", "expiry_hours": 24}, A),
                                    ("link dosar", {"path": "Docs", "expiry_hours": 24}, A),
                                    ("link admin pentru membru", {"path": "secret.txt", "expiry_hours": 6,
                                                                   "owner_user_id": member}, A),
                                    ("link membru pentru admin", {"path": "gol.bin", "expiry_hours": 6, "owner_user_id": admin}, M),
                                    ("link proprietar inexistent", {"path": "x", "expiry_hours": 6, "owner_user_id": 999}, A),
                                    ("link membru propriu", {"path": "secret.txt", "expiry_hours": 168}, M)):
            mutate(label, "POST", shares, body, cookie, ignore=made)
        good_id = sqlite3.connect(db_path).execute(
            "SELECT id FROM file_shares WHERE token_hash = ?", (hashlib.sha256(good.encode()).hexdigest(),)).fetchone()[0]
        mutate("revocare link", "DELETE", f"{shares}/{good_id}", None, A)
        mutate("revocare link deja revocat", "DELETE", f"{shares}/{good_id}", None, A,
               setup="UPDATE file_shares SET revoked_at = '2026-01-01T00:00:00+00:00';")
        mutate("revocare link de membru", "DELETE", f"{shares}/{good_id}", None, M)
        mutate("revocare link inexistent", "DELETE", f"{shares}/999999", None, A)
        mutate("revocare fără sesiune", "DELETE", f"{shares}/{good_id}", None)

        # Monitorul din browser (etapa 5).
        now_iso = lambda: datetime.now(timezone.utc).isoformat()
        stale = (datetime.now(timezone.utc) - timedelta(minutes=5)).isoformat()
        source_row = lambda sid, desired="armed", actual="armed", speaker=0, only=0, seen=None: (
            "INSERT INTO monitor_sources (source_id, user_id, desired_state, actual_state, camera_facing,"
            " speaker_supported, speaker_only, created_at, last_seen_at)"
            f" VALUES ('{sid}', {admin}, '{desired}', '{actual}', 'environment', {speaker}, {only},"
            f" '{now_iso()}', '{seen or now_iso()}');")
        session_row = lambda sid, viewer="NULL", answer="NULL": (
            "INSERT INTO monitor_sessions (session_id, source_user_id, viewer_user_id, offer_json, answer_json,"
            f" created_at, source_updated_at) VALUES ('{sid}', {admin}, {viewer}, '{{}}', {answer},"
            f" '{now_iso()}', '{now_iso()}');")
        SID = "sesiune_test-0123456789"
        armed = source_row("sursa-armata-0001")
        control = "/api/monitor/control"
        for label, body, setup in (
                ("control live", {"state": "live"}, armed),
                ("control live cameră frontală", {"state": "live", "camera_facing": "user"}, armed),
                ("control armare", {"state": "armed"}, armed + session_row(SID)),
                ("control difuzor nesuportat", {"state": "live", "speaker_only": True}, armed),
                ("control difuzor", {"state": "live", "speaker_only": True}, source_row("sursa-dif-00001", speaker=1)),
                ("control difuzor la armare", {"state": "armed", "speaker_only": True}, armed),
                ("control fără sursă", {"state": "live"}, None),
                ("control sursă veche", {"state": "live"}, source_row("sursa-veche-0001", seen=stale)),
                ("control deja live", {"state": "live", "speaker_only": True},
                 source_row("sursa-live-00001", desired="live", speaker=1)),
                ("control stare greșită", {"state": "stopped"}, armed),
                ("control stare listă", {"state": ["live"]}, armed),
                ("control cameră greșită", {"state": "live", "camera_facing": "spate"}, armed),
                ("control difuzor text", {"state": "live", "speaker_only": "da"}, armed)):
            mutate(label, "POST", control, body, A, setup=setup)
        mutate("control membru", "POST", control, {"state": "live"}, M, setup=armed)
        mutate("control fără sesiune", "POST", control, {"state": "live"}, setup=armed)
        mutate("control corp text", "POST", control, "x", A, content_type="text/plain", setup=armed)
        answer = {"type": "answer", "sdp": "v=0\r\no=- 1 2 IN IP4 127.0.0.1\r\ns=Ședință 😀\r\n"}
        for label, body, setup in (
                ("răspuns WebRTC", {"session_id": SID, "answer": answer}, session_row(SID)),
                ("răspuns sesiune inexistentă", {"session_id": SID, "answer": answer}, None),
                ("răspuns ID scurt", {"session_id": "scurt", "answer": answer}, session_row(SID)),
                ("răspuns tip ofertă", {"session_id": SID, "answer": {"type": "offer", "sdp": "x"}}, session_row(SID)),
                ("răspuns SDP gol", {"session_id": SID, "answer": {"type": "answer", "sdp": "  "}}, session_row(SID)),
                ("răspuns fără descriere", {"session_id": SID}, session_row(SID)),
                ("răspuns SDP prea mare", {"session_id": SID, "answer": {"type": "answer", "sdp": "a" * 200_001}},
                 session_row(SID))):
            mutate(label, "POST", "/api/monitor/answer", body, A, setup=setup)
        heartbeat = "/api/monitor/viewer/heartbeat"
        mutate("puls vizitator activ", "POST", heartbeat, {"session_id": SID}, A,
               setup=session_row(SID, viewer=admin, answer="'{}'"))
        mutate("puls vizitator fără răspuns", "POST", heartbeat, {"session_id": SID}, A, setup=session_row(SID, viewer=admin))
        mutate("puls vizitator ID greșit", "POST", heartbeat, {"session_id": 5}, A)
        stop = f"/api/monitor/session/{SID}"
        mutate("oprire sesiune", "DELETE", stop, None, A, setup=session_row(SID))
        mutate("oprire sesiune inexistentă", "DELETE", stop, None, A)
        mutate("oprire cu difuzor", "DELETE", stop + "?speaker_source_id=sursa-dif-00001", None, A,
               setup=session_row(SID) + source_row("sursa-dif-00001", desired="live", speaker=1, only=1))
        mutate("oprire difuzor ID greșit", "DELETE", stop + "?speaker_source_id=x", None, A, setup=session_row(SID))
        mutate("oprire ID greșit", "DELETE", "/api/monitor/session/scurt", None, A)
        mutate("cod de asociere", "POST", "/api/monitor/devices/pairing-code", None, A, ignore=("code", "expires_at"))
        mutate("cod de asociere membru", "POST", "/api/monitor/devices/pairing-code", None, M)
        code_setup = ("INSERT INTO monitor_pairing_codes (code_hash, user_id, expires_at, created_at) VALUES"
                      f" ('{hashlib.sha256(b'ABCD2345').hexdigest()}', {admin},"
                      f" '{(datetime.now(timezone.utc) + timedelta(minutes=5)).isoformat()}', '{now_iso()}');")
        pair = "/api/monitor/devices/pair"
        for label, body, setup in (
                ("asociere", {"code": "abcd-2345", "device_name": "  Telefon Ana  "}, code_setup),
                ("asociere cod greșit", {"code": "abcd-2346", "device_name": "Telefon"}, code_setup),
                ("asociere cod scurt", {"code": "abc", "device_name": "Telefon"}, code_setup),
                ("asociere fără nume", {"code": "abcd-2345", "device_name": "   "}, code_setup),
                ("asociere nume număr", {"code": "abcd-2345", "device_name": 5}, code_setup),
                ("asociere nume lung", {"code": "ABCD 2345", "device_name": "ș" * 100}, code_setup)):
            mutate(label, "POST", pair, body, setup=setup, ignore=("token",))
        recordings_dir = db_path.parent / "monitor-recordings"
        recordings_dir.mkdir(exist_ok=True)
        (db_path.parent / "monitor-browser-audio").mkdir(exist_ok=True)
        (recordings_dir / "rec-1.mp4").write_bytes(b"\x00\x00\x00\x18ftypmp42" + bytes(range(256)) * 64)
        (recordings_dir / "rec-2.webm").write_bytes(b"\x1aE\xdf\xa3" + b"o" * 3000)
        (db_path.parent / "monitor-browser-audio" / "2.webm").write_bytes(b"cache")
        recording_row = lambda rid, mode, container, name: (
            "INSERT INTO monitor_recordings (id, user_id, mode, camera_facing, file_name, started_at, ended_at,"
            f" size_bytes, container, created_at) VALUES ({rid}, {admin}, '{mode}', NULL, '{name}',"
            f" '{now_iso()}', '{now_iso()}', 1, '{container}', '{now_iso()}');")
        live = sqlite3.connect(db_path)
        live.executescript(recording_row(1, "video", "mp4", "rec-1.mp4") + recording_row(2, "audio", "webm", "rec-2.webm")
                           + recording_row(3, "audio", "webm", "lipsa.webm"))
        live.close()
        for label, path, extra in (("redare video", "/api/monitor/recordings/1", None),
                                   ("redare audio", "/api/monitor/recordings/2", None),
                                   ("redare Range", "/api/monitor/recordings/1", {"Range": "bytes=100-199"}),
                                   ("redare fișier lipsă", "/api/monitor/recordings/3", None),
                                   ("redare inexistentă", "/api/monitor/recordings/99", None),
                                   ("redare browser", "/api/monitor/recordings/2?browser=0", None)):
            compare(label, path, A, extra)
        compare("redare membru", "/api/monitor/recordings/1", M)
        for label, path in (("ștergere înregistrare", "/api/monitor/recordings/2"),
                            ("ștergere înregistrare fișier lipsă", "/api/monitor/recordings/3"),
                            ("ștergere înregistrare inexistentă", "/api/monitor/recordings/99")):
            mutate(label, "DELETE", path, None, A)

        def multipart(parts, boundary="----RustTest7MA4YWxk", newline=b"\r\n"):
            body = b""
            for name, filename, data, part_type in parts:
                body += b"--" + boundary.encode() + newline
                disposition = f'Content-Disposition: form-data; name="{name}"'
                if filename is not None:
                    disposition += f'; filename="{filename}"'
                body += disposition.encode() + newline
                if part_type:
                    body += f"Content-Type: {part_type}".encode() + newline
                body += newline + data + newline
            return body + b"--" + boundary.encode() + b"--" + newline, f"multipart/form-data; boundary={boundary}"

        # Înregistrările Monitor (etapa 8d): listă, setări, reanaliză, încărcare, redare în browser.
        old_end = (datetime.now(timezone.utc) - timedelta(days=10)).isoformat()
        (recordings_dir / "vechi.m4a").write_bytes(b"vechi")
        (db_path.parent / "monitor-browser-audio" / "60.webm").write_bytes(b"cache vechi")
        (recordings_dir / "rec-7.m4a").write_bytes(b"audio stricat")
        (recordings_dir / "rec-8.mp4").write_bytes(b"\x00\x00\x00\x18ftypmp42" + b"v" * 700)
        rec = lambda rid, mode, container, name, ended=None, status="complete", events="[3, 9]", camera="NULL": (
            "INSERT INTO monitor_recordings (id, user_id, mode, camera_facing, file_name, started_at, ended_at,"
            " size_bytes, container, speech_status, speech_events_json, created_at)"
            f" VALUES ({rid}, {admin}, '{mode}', {camera}, '{name}', '{now_iso()}', '{ended or now_iso()}', 11,"
            f" '{container}', '{status}', '{events}', '{now_iso()}');")
        live = sqlite3.connect(db_path)
        live.executescript("UPDATE monitor_recordings SET speech_status = 'complete';"
                           + rec(7, "audio", "mp4", "rec-7.m4a", events="nu e json")
                           + rec(8, "video", "mp4", "rec-8.mp4", camera="'user'", events='{"a": 1}'))
        live.close()
        rec_list = "/api/monitor/recordings"
        mutate("listă înregistrări", "GET", rec_list, None, A,
               setup=rec(60, "audio", "mp4", "vechi.m4a", ended=old_end))
        mutate("listă înregistrări expirate 24h", "GET", rec_list, None, A,
               setup="UPDATE monitor_recording_settings SET retention_hours = 24;"
                     + rec(60, "audio", "mp4", "vechi.m4a", ended=(datetime.now(timezone.utc) - timedelta(hours=30)).isoformat()))
        mutate("listă înregistrări membru", "GET", rec_list, None, M)
        mutate("listă înregistrări fără sesiune", "GET", rec_list, None)
        rec_control = "/api/monitor/recordings/control"
        live_source = source_row("sursa-live-00002", desired="live")
        for label, body, setup in (
                ("înregistrare audio", {"mode": "audio", "retention_hours": 48, "camera_facing": "user"}, armed + session_row(SID)),
                ("înregistrare video expiră", {"mode": "video", "retention_hours": 24, "camera_facing": "environment"},
                 armed + rec(60, "audio", "mp4", "vechi.m4a", ended=(datetime.now(timezone.utc) - timedelta(hours=30)).isoformat())),
                ("înregistrare oprită cu live", {"mode": "off", "retention_hours": 72, "camera_facing": "user"}, live_source),
                ("înregistrare audio cu live", {"mode": "audio", "retention_hours": 72, "camera_facing": "user"}, live_source),
                ("înregistrare pornire sursă", {"mode": "audio", "retention_hours": 72, "camera_facing": "user"},
                 source_row("sursa-start-0001", actual="starting")),
                ("înregistrare fără sursă", {"mode": "audio", "retention_hours": 48, "camera_facing": "user"}, None),
                ("înregistrare mod greșit", {"mode": "tot", "retention_hours": 48, "camera_facing": "user"}, armed),
                ("înregistrare mod listă", {"mode": ["audio"], "retention_hours": 48, "camera_facing": "user"}, armed),
                ("înregistrare păstrare 50", {"mode": "audio", "retention_hours": 50, "camera_facing": "user"}, armed),
                ("înregistrare păstrare text", {"mode": "audio", "retention_hours": "48", "camera_facing": "user"}, armed),
                ("înregistrare păstrare zecimală", {"mode": "audio", "retention_hours": 48.0, "camera_facing": "user"}, armed),
                ("înregistrare păstrare bool", {"mode": "audio", "retention_hours": True, "camera_facing": "user"}, armed),
                ("înregistrare cameră greșită", {"mode": "audio", "retention_hours": 48, "camera_facing": "spate"}, armed),
                ("înregistrare cameră lipsă", {"mode": "audio", "retention_hours": 48}, armed),
                ("înregistrare cameră listă", {"mode": "audio", "retention_hours": 48, "camera_facing": ["user"]}, armed)):
            mutate(label, "POST", rec_control, body, A, setup=setup)
        mutate("înregistrare membru", "POST", rec_control, {"mode": "off", "retention_hours": 48, "camera_facing": "user"},
               M, setup=armed)
        mutate("înregistrare corp text", "POST", rec_control, "x", A, content_type="text/plain", setup=armed)
        for label, rid in (("reanaliză", 8), ("reanaliză fișier lipsă", 30), ("reanaliză inexistentă", 99)):
            mutate(label, "POST", f"/api/monitor/recordings/{rid}/speech/reanalyze", None, A,
                   setup=rec(30, "audio", "webm", "lipsa-30.webm"))
        mutate("reanaliză membru", "POST", "/api/monitor/recordings/8/speech/reanalyze", None, M)
        start_ms = int(time.time() * 1000) - 60_000
        device_setup = ("INSERT INTO monitor_devices (user_id, device_name, token_hash, created_at, last_seen_at)"
                        f" VALUES ({admin}, 'Telefon', '{hashlib.sha256(b'token-test').hexdigest()}', '{now_iso()}',"
                        " '2020-01-01T00:00:00+00:00');")

        def recording_form(mode="audio", camera=None, container=None, start=start_ms, end=start_ms + 30_123,
                           data=b"\x00\x00\x00\x18ftypM4A " + b"a" * 500, length_header=False):
            parts = [("mode", None, mode.encode(), None)] if mode is not None else []
            if camera is not None:
                parts.append(("camera_facing", None, camera.encode(), None))
            if container is not None:
                parts.append(("container", None, container.encode(), None))
            if start is not None:
                parts.append(("started_at_ms", None, str(start).encode(), None))
            if end is not None:
                parts.append(("ended_at_ms", None, str(end).encode(), None))
            if data is not None:
                parts.append(("recording", "rec.bin", data, "application/octet-stream"))
            body, kind = multipart(parts)
            if length_header:
                body = body.replace(b"Content-Type: application/octet-stream",
                                    f"Content-Type: application/octet-stream\r\nContent-Length: {len(data)}".encode())
            return body, kind

        # Analiza pornește în fundal: pe un procesor ocupat poate începe sau termina înaintea răspunsului.
        def not_analyzed_yet(reply):
            if reply.get("speech_status") in ("processing", "failed"):
                reply["speech_status"] = "pending"

        token = {"Authorization": "Bearer token-test"}
        for label, form, cookie, extra in (
                ("încărcare audio", recording_form(), A, None),
                ("încărcare audio cameră ignorată", recording_form(camera="user"), A, None),
                ("încărcare video", recording_form("video", "environment"), A, None),
                ("încărcare video webm", recording_form("video", "user", "webm"), A, None),
                ("încărcare audio webm", recording_form(container="webm", start=start_ms - 1000, end=start_ms - 1000), A, None),
                ("încărcare cu Content-Length", recording_form(length_header=True), A, None),
                ("încărcare video fără cameră", recording_form("video"), A, None),
                ("încărcare mod greșit", recording_form("poza"), A, None),
                ("încărcare fără mod", recording_form(None), A, None),
                ("încărcare container gol", recording_form(container=""), A, None),
                ("încărcare goală", recording_form(data=b""), A, None),
                ("încărcare fără fișier", recording_form(data=None), A, None),
                ("încărcare durată negativă", recording_form(end=start_ms - 1), A, None),
                ("încărcare prea lungă", recording_form(end=start_ms + 15 * 60_000 + 1), A, None),
                ("încărcare 15 minute", recording_form(end=start_ms + 15 * 60_000), A, None),
                ("încărcare fără început", recording_form(start=None), A, None),
                ("încărcare început text", recording_form(start="abc"), A, None),
                ("încărcare an 10000", recording_form(start=253402300800000, end=253402300800001), A, None),
                ("încărcare dispozitiv", recording_form(), None, token),
                ("încărcare token greșit", recording_form(), None, {"Authorization": "Bearer altul"}),
                ("încărcare fără autentificare", recording_form(), None, None),
                ("încărcare membru", recording_form(), M, None),
                ("încărcare membru cu token", recording_form(), M, token)):
            body, kind = form
            mutate(label, "POST", rec_list, body, cookie, content_type=kind, extra=extra, setup=device_setup, transform=not_analyzed_yet)
        # Aplicația Android trimite înregistrările „chunked”, fără Content-Length (etapa 8g).
        chunk_results = []
        for port in (python_port, rust_port):
            body, kind = recording_form()
            live = sqlite3.connect(db_path)
            live.executescript(device_setup)
            live.close()
            connection = http.client.HTTPConnection("127.0.0.1", port, timeout=30)
            connection.request("POST", rec_list, body=iter([body[:700], body[700:]]), encode_chunked=True,
                               headers={"Content-Type": kind, "Authorization": "Bearer token-test", "Accept": "application/json"})
            reply = connection.getresponse()
            payload = json.loads(reply.read())
            connection.close()
            uploaded = payload.pop("id", None)
            for key in ("started_at", "ended_at", "play_url"):
                payload.pop(key, None)
            chunk_results.append((reply.status, payload))
            live = sqlite3.connect(db_path)
            live.execute("DELETE FROM monitor_devices WHERE device_name = 'Telefon'")
            if uploaded is not None:
                name = live.execute("SELECT file_name FROM monitor_recordings WHERE id = ?", (uploaded,)).fetchone()
                live.execute("DELETE FROM monitor_recordings WHERE id = ?", (uploaded,))
                if name:
                    (recordings_dir / name[0]).unlink(missing_ok=True)
            live.commit()
            live.close()
        for _, reply in chunk_results:
            not_analyzed_yet(reply)
        same = chunk_results[0] == chunk_results[1]
        print(f"{'identic' if same else 'DIFERIT':8} {chunk_results[0][0]} încărcare chunked (Android)")
        if not same:
            print("         ", chunk_results)
            failures.append(("încărcare chunked", rec_list, str(chunk_results)))
        time.sleep(1)
        ffmpeg = shutil.which("ffmpeg")
        if ffmpeg:
            subprocess.run([ffmpeg, "-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=frequency=440:duration=1",
                            "-c:a", "aac", str(recordings_dir / "rec-9.m4a")], check=True)
            live = sqlite3.connect(db_path)
            live.executescript(rec(9, "audio", "mp4", "rec-9.m4a") + rec(10, "audio", "webm", "rec-2b.webm"))
            live.close()
            (recordings_dir / "rec-2b.webm").write_bytes(b"\x1aE\xdf\xa3" + b"w" * 900)
            cache = db_path.parent / "monitor-browser-audio" / "9.webm"
            results = []
            for port in (python_port, rust_port):
                cache.unlink(missing_ok=True)
                reply = request(port, "/api/monitor/recordings/9?browser=1", A)
                results.append((reply[0], reply[1], reply[6].get("cache-control"), reply[6].get("content-disposition"),
                                reply[5][:4] == b"\x1aE\xdf\xa3", cache.is_file() and oct(cache.stat().st_mode & 0o777)))
            print(f"{'identic' if results[0] == results[1] else 'DIFERIT':8} {results[0][0]} redare browser cu conversie")
            if results[0] != results[1]:
                print("         ", results)
                failures.append(("redare browser cu conversie", "", f"{results}"))
            compare("redare browser din cache", "/api/monitor/recordings/9?browser=1", A)
            compare("redare browser webm", "/api/monitor/recordings/10?browser=1", A)
            compare("redare browser video", "/api/monitor/recordings/8?browser=1", A)
            compare("redare browser conversie eșuată", "/api/monitor/recordings/7?browser=1", A)
        else:
            print("ffmpeg lipsește: redarea cu conversie nu a fost testată")

        # Pagina de stare, scrieri (etapa 8b-1): setări de alertă, test, servicii, protecție termică.
        config_file, policy_file = db_path.parent / "autostart.conf", db_path.parent / "thermal-policy.json"
        calls_file, fail_flag = fake_services / "calls.log", fake_services / "fail"

        def admin_state():
            connection = sqlite3.connect(db_path)
            settings = connection.execute("SELECT * FROM system_alert_settings").fetchall()
            events = connection.execute(
                "SELECT alert_key, category, severity, title, message, event_type FROM system_alert_events ORDER BY id").fetchall()
            connection.close()
            read = lambda path: path.read_text() if path.exists() else None
            return {"settings": [row[:-1] for row in settings], "events": events, "config": read(config_file),
                    "policy": read(policy_file), "calls": read(calls_file),
                    "modes": [oct(p.stat().st_mode & 0o777) for p in (config_file, policy_file) if p.exists()]}

        def admin_case(label, path, body, cookie=A, config=None, policy=None, fail=False, content_type="application/json"):
            results = []
            for port in (python_port, rust_port):
                snapshot_db = sqlite3.connect(":memory:")
                sqlite3.connect(db_path).backup(snapshot_db)
                for target, text in ((config_file, config), (policy_file, policy)):
                    target.unlink(missing_ok=True)
                    if text is not None:
                        target.write_text(text)
                calls_file.unlink(missing_ok=True)
                fail_flag.unlink(missing_ok=True)
                if fail:
                    fail_flag.write_text("x")
                reply = request(port, path, cookie, "POST", body, content_type)
                results.append((reply, admin_state()))
                restore(snapshot_db)
            for target in (config_file, policy_file, calls_file, fail_flag):
                target.unlink(missing_ok=True)
            (p, p_state), (r, r_state) = results
            problems = [f"{field}: {p[i]!r} != {r[i]!r}" for i, field in ((0, "cod"), (1, "tip"), (2, "Vary")) if p[i] != r[i]]
            if (p[1] or "").startswith("application/json") and (r[1] or "").startswith("application/json"):
                pb, rb = json.loads(p[5]), json.loads(r[5])
                for item in (pb, rb):
                    if isinstance(item.get("settings"), dict):
                        item["settings"].pop("updated_at", None)
                    item.pop("id", None)
                if pb != rb:
                    problems.append(f"corp: {p[5][:250]!r} != {r[5][:250]!r}")
            elif p[5] != r[5]:
                problems.append("corp diferit")
            if p_state != r_state:
                problems.append(f"stare: {[k for k in p_state if p_state[k] != r_state[k]]} {p_state} != {r_state}"[:600])
            print(f"{'identic' if not problems else 'DIFERIT':8} {p[0]} {label}")
            for problem in problems:
                print("         ", problem)
                failures.append((label, path, problem))

        good_settings = {"enabled": True, "alert_server": True, "alert_charger": False, "alert_battery": True,
                         "alert_thermal": True, "alert_storage": False, "alert_services": True,
                         "battery_low_percent": 15, "storage_warning_percent": 90, "thermal_warning_c": 42.5,
                         "cooldown_minutes": 30}
        settings_path = "/api/system/alerts/settings"
        admin_case("alerte setări", settings_path, good_settings)
        admin_case("alerte setări prag întreg", settings_path, {**good_settings, "thermal_warning_c": 45})
        admin_case("alerte setări un boolean greșit", settings_path, {**good_settings, "alert_server": "da"})
        # Cu două câmpuri booleene greșite, Python raportează unul la întâmplare (mulțime), deci cazul nu e comparabil.
        admin_case("alerte setări întreg în afara limitei", settings_path, {**good_settings, "cooldown_minutes": 2})
        admin_case("alerte setări real pentru întreg", settings_path, {**good_settings, "battery_low_percent": 15.0})
        admin_case("alerte setări prag termic mare", settings_path, {**good_settings, "thermal_warning_c": 61})
        admin_case("alerte setări câmp lipsă", settings_path, {k: v for k, v in good_settings.items() if k != "enabled"})
        admin_case("alerte setări câmp în plus", settings_path, {**good_settings, "x": 1})
        admin_case("alerte setări corp text", settings_path, "x", content_type="text/plain")
        admin_case("alerte setări membru", settings_path, good_settings, cookie=M)
        admin_case("alertă de test", "/api/system/alerts/test", {})
        services = "/api/system/resources/services/"
        admin_case("serviciu AI pornit", services + "ai", {"enabled": True}, config="A=1\n\n\nSTART_AI = false\nB=2")
        admin_case("serviciu aria2 oprit", services + "aria2", {"enabled": False})
        admin_case("serviciu Transmission pornit eșuat", services + "transmission", {"enabled": True},
                   config="START_TRANSMISSION=false\n", fail=True)
        admin_case("serviciu Transmission oprit eșuat", services + "transmission", {"enabled": False}, fail=True)
        admin_case("serviciu necunoscut", services + "caddy", {"enabled": True})
        admin_case("serviciu stare text", services + "ai", {"enabled": "da"})
        admin_case("buton Transmission pornit", "/api/downloads/transmission/service", {"enabled": True})
        admin_case("buton Transmission oprit", "/api/downloads/transmission/service", {"enabled": False},
                   config="START_AI=true\nSTART_TRANSMISSION=true\n")
        policy_path = "/api/system/power/policy"
        admin_case("protecție termică", policy_path, {"warning_temperature_c": 41.25, "stop_ai": False})
        admin_case("protecție termică peste fișier", policy_path, {"critical_temperature_c": 50},
                   policy='{"warning_temperature_c": 39, "charge_limit_percent": 80, "extra": 1}')
        admin_case("protecție boolean greșit", policy_path, {"enabled": "da"})
        admin_case("protecție prag mare", policy_path, {"critical_temperature_c": 56})
        admin_case("protecție ordine greșită", policy_path, {"warning_temperature_c": 44})
        admin_case("protecție câmp necunoscut", policy_path, {"charge_limit_percent": 80})
        admin_case("protecție prag text", policy_path, {"warning_temperature_c": "41"})
        admin_case("protecție prag null", policy_path, {"warning_temperature_c": None})

        # Backup și migrare (etapa 7d): arhive de test construite cu tarfile.
        import io
        import tarfile

        def make_archive(path, members, mtime):
            with tarfile.open(path, "w:gz") as archive:
                for name, data in members:
                    info = tarfile.TarInfo(name)
                    if data is None:
                        info.type = tarfile.DIRTYPE
                        archive.addfile(info)
                    else:
                        info.size = len(data)
                        archive.addfile(info, io.BytesIO(data))
            os.utime(path, (mtime, mtime))

        backups_dir = db_path.parent / "backups"
        backups_dir.mkdir(exist_ok=True)
        manifest_good = json.dumps({"created_at": "2026-12-01T01:30:00+00:00", "uploads_included": True,
                           "message_encryption_key_included": 1}).encode()
        make_archive(backups_dir / "cloud-in-buzunar-20261201T013000000000Z.tar.gz",
                     [("database.sqlite3", b"x" * 5000), ("manifest.json", manifest_good)], 1_765_000_000)
        make_archive(backups_dir / "cloud-in-buzunar-20261202T013000000000Z.tar.gz",
                     [("manifest.json", b'{"created_at": "vechi"}'), ("manifest.json", b'{"uploads_included": 0}')], 1_765_100_000)
        make_archive(backups_dir / "cloud-in-buzunar-20261203T013000000000Z.tar.gz", [("manifest.json", b"nu e json")], 1_765_200_000)
        make_archive(backups_dir / "cloud-in-buzunar-20261204T013000000000Z.tar.gz", [("altceva.txt", b"x")], 1_765_300_000)
        make_archive(backups_dir / "cloud-in-buzunar-20261205T013000000000Z.tar.gz", [("manifest.json", None)], 1_765_400_000)
        (backups_dir / "cloud-in-buzunar-20261201T013000000000Z.tar.gz.sha256").write_text("abc  x\n")
        (backups_dir / "before-ai-memory.sqlite3").write_bytes(b"x")
        migrations_dir = Path(home) / "cloud-in-buzunar-migrations"
        migrations_dir.mkdir(exist_ok=True)
        first, second = "cloud-in-buzunar-migration-20260912T155030Z.tar.gz", "cloud-in-buzunar-migration-20261001T101010Z.tar.gz"
        make_archive(migrations_dir / first, [("manifest.json", b"{}"), ("date.bin", bytes(range(256)) * 50)], 1_760_000_000)
        make_archive(migrations_dir / second, [("manifest.json", b"{}")], 1_761_000_000)
        digest = hashlib.sha256((migrations_dir / first).read_bytes()).hexdigest().upper()
        (migrations_dir / f"{first}.sha256").write_text(f"{digest}  {first}\n")
        (migrations_dir / f"{second}.sha256").write_text(f"{digest}  alt-nume.tar.gz\n")
        (migrations_dir / "cloud-in-buzunar-migration-20261101T000000Z.tar.gz").symlink_to(migrations_dir / first)
        (migrations_dir / "cloud-in-buzunar-migration-gresit.tar.gz").write_bytes(b"x")
        corrupt = backups_dir / "cloud-in-buzunar-20261206T013000000000Z.tar.gz"
        corrupt.write_bytes(b"\x1f\x8b corupt")
        compare("backup arhivă coruptă (Python dă 500)", "/api/admin/backups", A)
        corrupt.unlink()
        for label, path, cookie, extra in (
                ("backup listă", "/api/admin/backups", A, None),
                ("backup membru", "/api/admin/backups", M, None),
                ("migrări listă", "/api/admin/migrations", A, None),
                ("migrare descărcare", f"/api/admin/migrations/{first}/download", A, None),
                ("migrare Range", f"/api/admin/migrations/{first}/download", A, {"Range": "bytes=10-109"}),
                ("migrare checksum", f"/api/admin/migrations/{first}/checksum", A, None),
                ("migrare checksum alt nume", f"/api/admin/migrations/{second}/checksum", A, None),
                ("migrare legătură", "/api/admin/migrations/cloud-in-buzunar-migration-20261101T000000Z.tar.gz/download", A, None),
                ("migrare nume invalid", "/api/admin/migrations/x.tar.gz/download", A, None),
                ("migrare lipsă", "/api/admin/migrations/cloud-in-buzunar-migration-20200101T000000Z.tar.gz/download", A, None),
                ("migrare checksum lipsă", "/api/admin/migrations/cloud-in-buzunar-migration-20200101T000000Z.tar.gz/checksum", A, None),
                ("migrare membru", f"/api/admin/migrations/{first}/download", M, None)):
            compare(label, path, cookie, extra)
        (migrations_dir / f"{second}.sha256").unlink()
        compare("migrare fără checksum", f"/api/admin/migrations/{second}/checksum", A)

        # Backup și migrare, scrieri (etapa 8f). Arhivele reale sunt create de Python în HOME-ul de test.
        tool_env = {**os.environ, "HOME": home}
        subprocess.run([sys.executable, "-m", "app.backup", "create", "--keep", "20"], cwd=PROJECT, env=tool_env,
                       check=True, capture_output=True)
        real_backup = max(backups_dir.glob("cloud-in-buzunar-2*.tar.gz"), key=lambda p: p.stat().st_mtime).name
        for label, name, cookie in (("backup verificare", real_backup, A),
                                    ("backup verificare checksum invalid", "cloud-in-buzunar-20261201T013000000000Z.tar.gz", A),
                                    ("backup verificare fără checksum", "cloud-in-buzunar-20261202T013000000000Z.tar.gz", A),
                                    ("backup verificare nume invalid", "x.tar.gz", A),
                                    ("backup verificare lipsă", "cloud-in-buzunar-20200101T000000000000Z.tar.gz", A),
                                    ("backup verificare membru", real_backup, M)):
            mutate(label, "POST", f"/api/admin/backups/{name}/verify", None, cookie)
        for label, name, body, content_type in (
                ("backup restaurare fără JSON", real_backup, "x", "text/plain"),
                ("backup restaurare confirmare greșită", real_backup, {"confirmation": "altceva"}, "application/json"),
                ("backup restaurare lipsă", "cloud-in-buzunar-20200101T000000000000Z.tar.gz",
                 {"confirmation": "cloud-in-buzunar-20200101T000000000000Z.tar.gz"}, "application/json"),
                ("backup restaurare nume invalid", "x.tar.gz", {"confirmation": "x.tar.gz"}, "application/json"),
                ("backup restaurare", real_backup, {"confirmation": real_backup}, "application/json")):
            mutate(label, "POST", f"/api/admin/backups/{name}/restore", body, A, content_type=content_type,
                   ignore=("safety_backup", "restored_at"))
        for label, body in (("migrare export listă", [1]), ("migrare export opțiune necunoscută", {"tot": True}),
                            ("migrare export opțiune text", {"media": "da"})):
            mutate(label, "POST", "/api/admin/migrations", body, A)
        mutate("migrare export membru", "POST", "/api/admin/migrations", {}, M)
        portable = Path(home) / "portabil.tar.gz"
        subprocess.run([sys.executable, "scripts/cloud-migrate.py", "export", "--output", str(portable)], cwd=PROJECT,
                       env=tool_env, check=True, capture_output=True)
        portable_name = "cloud-in-buzunar-migration-20261215T000000Z.tar.gz"
        portable_sha = hashlib.sha256(portable.read_bytes()).hexdigest()

        def upload_form(filename=portable_name, data=None, sha=None):
            fields = [] if sha is None else [("sha256", None, sha.encode(), None)]
            return multipart(fields + [("archive", filename, portable.read_bytes() if data is None else data,
                                        "application/gzip")])

        for label, form in (("migrare import nume greșit", upload_form("arhiva.tar.gz")),
                            ("migrare import checksum format", upload_form(sha="a b c")),
                            ("migrare import checksum altă arhivă", upload_form(sha=f"{portable_sha}  alta.tar.gz")),
                            ("migrare import checksum scurt", upload_form(sha="abc")),
                            ("migrare import checksum diferit", upload_form(sha="0" * 64)),
                            ("migrare import goală", upload_form(data=b"")),
                            ("migrare import nu e arhivă", upload_form(data=b"nu e gzip" * 10)),
                            ("migrare import", upload_form(sha=f"{portable_sha.upper()} *{portable_name}")),
                            ("migrare import din nou", upload_form()),
                            ("migrare import alt conținut", upload_form(data=(backups_dir / real_backup).read_bytes()))):
            body, kind = form
            mutate(label, "POST", "/api/admin/migrations/imports", body, A, content_type=kind)
        for label, name, body, content_type in (
                ("migrare restaurare fără JSON", portable_name, "x", "text/plain"),
                ("migrare restaurare confirmare greșită", portable_name, {"confirmation": "alt"}, "application/json"),
                ("migrare restaurare nume invalid", "x.tar.gz", {"confirmation": "x.tar.gz"}, "application/json"),
                ("migrare restaurare lipsă", "cloud-in-buzunar-migration-20200101T000000Z.tar.gz",
                 {"confirmation": "cloud-in-buzunar-migration-20200101T000000Z.tar.gz"}, "application/json")):
            mutate(label, "POST", f"/api/admin/migrations/{name}/restore", body, A, content_type=content_type)

        # AI (etapa 7c), cu llama-server fals.
        def ai_rows(*rows):
            now = datetime.now(timezone.utc).isoformat()
            return "".join(f"INSERT INTO ai_messages (user_id, role, content, created_at) VALUES ({user}, '{role}', '{text}', '{now}');"
                           for user, role, text in rows)

        history_setup = ai_rows((admin, "user", "Ține minte: culoarea mea e verde"), (admin, "assistant", "Am reținut."),
                                (member, "user", "mesaj al membrului"))
        many = ai_rows(*[(admin, "user" if i % 2 == 0 else "assistant", f"mesaj {i}") for i in range(14)])

        def ai_case(label, method, path, body=None, cookie=A, setup=None):
            results = []
            for port in (python_port, rust_port):
                FakeRpc.calls.clear()
                snapshot_ai = sqlite3.connect(":memory:")
                sqlite3.connect(db_path).backup(snapshot_ai)
                activity = db_path.parent / "ai" / "last-activity"
                activity.unlink(missing_ok=True)
                if setup:
                    connection = sqlite3.connect(db_path)
                    connection.executescript(setup)
                    connection.close()
                reply = request(port, path, cookie, method, body)
                results.append((reply, dump(), list(FakeRpc.calls)))
                restore(snapshot_ai)
                activity.unlink(missing_ok=True)
            (p, p_db, p_calls), (r, r_db, r_calls) = results
            problems = [f"{field}: {p[i]!r} != {r[i]!r}" for i, field in ((0, "cod"), (1, "tip"), (2, "Vary")) if p[i] != r[i]]
            if (p[1] or "").startswith("application/json") and json.loads(p[5]) != json.loads(r[5]):
                problems.append(f"corp: {p[5][:300]!r} != {r[5][:300]!r}")
            for item in (p_db, r_db):
                item.pop("hashes"), item.pop("tokens")
            if p_db != r_db:
                problems.append(f"baza de date: {[k for k in p_db if p_db[k] != r_db[k]]}")
            if p_calls != r_calls:
                problems.append(f"apeluri llama: {p_calls} != {r_calls}")
            if bool(p[4]) != bool(r[4]):
                problems.append(f"Set-Cookie: {p[4]!r} != {r[4]!r}")
            print(f"{'identic' if not problems else 'DIFERIT':8} {p[0]} {label}")
            for problem in problems:
                print("         ", problem)
                failures.append((label, path, problem))

        (db_path.parent / "models").mkdir(exist_ok=True)
        (db_path.parent / "models" / "qwen2.5-1.5b-instruct-q4_k_m.gguf").write_bytes(b"model fals")
        for label, body, cookie in (("AI model rapid (deja pornit)", {"mode": "rapid"}, A),
                                    ("AI model calitate fără fișier", {"mode": "quality"}, A),
                                    ("AI model necunoscut", {"mode": "turbo"}, A),
                                    ("AI model membru", {"mode": "rapid"}, M)):
            ai_case(label, "POST", "/api/ai/model", body, cookie)
        chat = "/api/ai/chat"
        for label, method, path, body, cookie, setup in (
                ("AI istoric gol", "GET", "/api/ai/history", None, A, None),
                ("AI istoric", "GET", "/api/ai/history", None, A, history_setup),
                ("AI istoric membru", "GET", "/api/ai/history", None, M, history_setup),
                ("AI ștergere istoric", "DELETE", "/api/ai/history", None, A, history_setup),
                ("AI chat", "POST", chat, {"message": "  Salut, Ședință 😀 "}, A, history_setup),
                ("AI chat istoric lung", "POST", chat, {"message": "ultimul"}, A, many),
                ("AI chat gol", "POST", chat, {"message": "   "}, A, None),
                ("AI chat prea lung", "POST", chat, {"message": "ă" * 2001}, A, None),
                ("AI chat număr", "POST", chat, {"message": 5}, A, None),
                ("AI chat eroare HTTP", "POST", chat, {"message": "eroare http"}, A, None),
                ("AI chat fără choices", "POST", chat, {"message": "fără choices"}, A, None),
                ("AI chat listă goală", "POST", chat, {"message": "listă goală"}, A, None),
                ("AI chat membru", "POST", chat, {"message": "întrebare"}, M, None),
                ("AI chat fără sesiune", "POST", chat, {"message": "x"}, None, None),
                ("AI stare", "GET", "/api/ai/status", None, A, None)):
            ai_case(label, method, path, body, cookie, setup)

        # Verificări web (etapa 7b): urmăriri inserate direct (crearea validează adresa prin DNS, în Python).
        def watcher_row(wid, name, enabled, created):
            return ("INSERT INTO web_watchers (id, name, url, mode, needle, interval_minutes, enabled, last_status,"
                    " next_check_at, created_at, updated_at) VALUES"
                    f" ({wid}, '{name}', 'https://example.com/{wid}', 'contains', 'preț', 60, {enabled}, 'ok',"
                    f" NULL, '{created}', '{created}');")
        watchers_setup = (watcher_row(1, "Știri", 1, "2026-01-01T00:00:00+00:00")
                          + watcher_row(2, "Preț", 0, "2026-02-01T00:00:00+00:00")
                          + watcher_row(3, "Același moment", 1, "2026-02-01T00:00:00+00:00"))
        for label, method, path, body, cookie, setup in (
                ("urmăriri listă goală", "GET", "/api/watchers", None, A, None),
                ("urmăriri listă", "GET", "/api/watchers", None, A, watchers_setup),
                ("urmăriri membru", "GET", "/api/watchers", None, M, watchers_setup),
                ("urmărire activare", "PATCH", "/api/watchers/2/enabled", {"enabled": True}, A, watchers_setup),
                ("urmărire dezactivare", "PATCH", "/api/watchers/1/enabled", {"enabled": False}, A, watchers_setup),
                ("urmărire stare text", "PATCH", "/api/watchers/1/enabled", {"enabled": "da"}, A, watchers_setup),
                ("urmărire activare inexistentă", "PATCH", "/api/watchers/9/enabled", {"enabled": True}, A, watchers_setup),
                ("urmărire ștergere", "DELETE", "/api/watchers/3", None, A, watchers_setup),
                ("urmărire ștergere inexistentă", "DELETE", "/api/watchers/9", None, A, watchers_setup)):
            mutate(label, method, path, body, cookie, setup=setup,
                   transform=lambda reply: reply.update(next_check_at=reply.get("next_check_at") is not None)
                   if "next_check_at" in reply else None)

        # Verificări web (etapa 8e): creare, editare, verificare. Adresele IP publice nu cer DNS.
        def watcher_times(reply):
            for item in (reply, reply.get("watcher")):
                if isinstance(item, dict):
                    for key in ("next_check_at", "last_checked_at", "last_changed_at"):
                        if key in item:
                            item[key] = item[key] is not None

        def check_row(wid, url, mode="change", needle="NULL", failures=0, last_match="NULL", last_hash="NULL"):
            return ("INSERT INTO web_watchers (id, name, url, mode, needle, interval_minutes, enabled, last_status,"
                    " last_hash, last_match, consecutive_failures, next_check_at, created_at, updated_at) VALUES"
                    f" ({wid}, 'Verificare {wid}', '{url}', '{mode}', {needle}, 30, 1, 'ok', {last_hash}, {last_match},"
                    f" {failures}, NULL, '2026-01-01T00:00:00+00:00', '2026-01-01T00:00:00+00:00');")
        watch_good = {"name": "  Pagina mea  ", "url": " https://1.1.1.1/stare?x=1 ", "mode": "change", "interval_minutes": 30}
        for label, body in (
                ("urmărire nouă", watch_good),
                ("urmărire nouă conține", {**watch_good, "mode": "contains", "needle": "  Preț nou ", "enabled": False}),
                ("urmărire nouă lipsește", {**watch_good, "mode": "missing", "needle": "x", "interval_minutes": 1440}),
                ("urmărire nume scurt", {**watch_good, "name": " a "}),
                ("urmărire nume număr", {**watch_good, "name": 5}),
                ("urmărire tip greșit", {**watch_good, "mode": "orice"}),
                ("urmărire tip listă", {**watch_good, "mode": ["change"]}),
                ("urmărire interval mic", {**watch_good, "interval_minutes": 10}),
                ("urmărire interval text", {**watch_good, "interval_minutes": "30"}),
                ("urmărire interval zecimal", {**watch_good, "interval_minutes": 30.0}),
                ("urmărire interval bool", {**watch_good, "interval_minutes": True}),
                ("urmărire stare text", {**watch_good, "enabled": "da"}),
                ("urmărire stare null", {**watch_good, "enabled": None}),
                ("urmărire fără text", {**watch_good, "mode": "contains"}),
                ("urmărire text lung", {**watch_good, "mode": "contains", "needle": "a" * 501}),
                ("urmărire adresă număr", {**watch_good, "url": 5}),
                ("urmărire adresă goală", {**watch_good, "url": "   "}),
                ("urmărire adresă FTP", {**watch_good, "url": "ftp://1.1.1.1/"}),
                ("urmărire fără gazdă", {**watch_good, "url": "https:///x"}),
                ("urmărire cu parolă", {**watch_good, "url": "https://u:p@1.1.1.1/"}),
                ("urmărire localhost", {**watch_good, "url": "http://LocalHost./"}),
                ("urmărire .local", {**watch_good, "url": "http://imprimanta.local/"}),
                ("urmărire port greșit", {**watch_good, "url": "http://1.1.1.1:99999/"}),
                ("urmărire port text", {**watch_good, "url": "http://1.1.1.1:ab/"}),
                ("urmărire port zero", {**watch_good, "url": "http://1.1.1.1:0/"}),
                ("urmărire rețea locală", {**watch_good, "url": "http://192.168.1.1/"}),
                ("urmărire 100.64", {**watch_good, "url": "http://100.64.0.1/"}),
                ("urmărire domeniu inexistent", {**watch_good, "url": "https://nu-exista.invalid/"}),
                ("urmărire adresă non-ASCII", {**watch_good, "url": "https://ș.ro/"}),
                ("urmărire IPv6", {**watch_good, "url": "http://[::1]/"})):
            mutate(label, "POST", "/api/watchers", body, A, transform=watcher_times)
        mutate("urmărire nouă membru", "POST", "/api/watchers", watch_good, M)
        mutate("urmărire nouă corp text", "POST", "/api/watchers", "x", A, content_type="text/plain")
        edit_setup = check_row(5, "https://192.0.2.1/", failures=2, last_hash="'abc'")
        for label, wid, body in (("urmărire editare", 5, {**watch_good, "mode": "contains", "needle": "a"}),
                                 ("urmărire editare inexistentă", 9, watch_good),
                                 ("urmărire editare greșită", 5, {**watch_good, "interval_minutes": 5})):
            mutate(label, "PUT", f"/api/watchers/{wid}", body, A, setup=edit_setup, transform=watcher_times)
        for label, wid, setup in (
                ("verificare adresă privată", 5, check_row(5, "https://192.0.2.1/")),
                ("verificare a treia eroare", 5, check_row(5, "https://192.0.2.1/", failures=2, last_hash="'abc'",
                                                            mode="contains", needle="'x'", last_match=1)),
                ("verificare localhost", 5, check_row(5, "http://localhost:8080/")),
                ("verificare inexistentă", 9, None),
                ("verificare example.com", 5, check_row(5, "https://example.com/", failures=4, last_hash="'abc'")),
                ("verificare text găsit", 5, check_row(5, "https://example.com/", mode="contains",
                                                       needle="'EXAMPLE domain'", last_match=0)),
                ("verificare text dispărut", 5, check_row(5, "https://example.com/", mode="missing",
                                                          needle="'nu apare aici'")),
                ("verificare cu redirecționare", 5, check_row(5, "http://python.org/", mode="contains",
                                                              needle="'python'", last_match=1))):
            mutate(label, "POST", f"/api/watchers/{wid}/check", None, A, setup=setup, transform=watcher_times)

        # Mesaje (etapa 7a): criptate cu cheia de test din HOME-ul temporar.
        def read_marks(reply):
            for message in reply.get("messages", []):
                message["read_at"] = message["read_at"] is not None

        inactive_id = sqlite3.connect(db_path).execute("SELECT id FROM users WHERE username = 'inactive'").fetchone()[0]
        conversation = f"/api/messages/conversations/{member}"
        legacy = (f"INSERT INTO private_messages (sender_id, recipient_id, content, created_at) VALUES"
                  f" ({member}, {admin}, 'mesaj vechi necriptat', '{datetime.now(timezone.utc).isoformat()}');")
        broken = (f"INSERT INTO private_messages (sender_id, recipient_id, content, created_at) VALUES"
                  f" ({member}, {admin}, 'aes256ctr-hmacsha256:v1:AAAA', '{datetime.now(timezone.utc).isoformat()}');")
        long_text = "ș" * 200
        long_message = (f"INSERT INTO private_messages (sender_id, recipient_id, content, created_at) VALUES"
                        f" ({member}, {admin}, '{long_text}', '{datetime.now(timezone.utc).isoformat()}');")
        for label, path, cookie, setup in (
                ("contacte admin", "/api/messages/contacts", A, None),
                ("contacte membru", "/api/messages/contacts", M, None),
                ("contacte cu mesaj vechi", "/api/messages/contacts", A, legacy),
                ("contacte mesaj lung", "/api/messages/contacts", A, long_message),
                ("contacte mesaj corupt", "/api/messages/contacts", A, broken),
                ("contacte fără sesiune", "/api/messages/contacts", None, None),
                ("conversație admin", conversation, A, None),
                ("conversație membru", f"/api/messages/conversations/{admin}", M, None),
                ("conversație după ID", conversation + "?after_id=1", A, None),
                ("conversație după ID text", conversation + "?after_id=abc", A, None),
                ("conversație cu sine", f"/api/messages/conversations/{admin}", A, None),
                ("conversație inactiv", f"/api/messages/conversations/{inactive_id}", A, None),
                ("conversație inexistentă", "/api/messages/conversations/999", A, None),
                ("conversație mesaj vechi", conversation, A, legacy),
                ("conversație mesaj corupt", conversation, A, broken)):
            mutate(label, "GET", path, None, cookie, setup=setup, transform=read_marks)
        for label, path, body in (
                ("trimitere", conversation, {"content": "  Salut, Ședință 😀  "}),
                ("trimitere goală", conversation, {"content": "   "}),
                ("trimitere prea lungă", conversation, {"content": "a" * 2001}),
                ("trimitere 2000", conversation, {"content": "ă" * 2000}),
                ("trimitere număr", conversation, {"content": 5}),
                ("trimitere fără conținut", conversation, {}),
                ("trimitere sieși", f"/api/messages/conversations/{admin}", {"content": "x"}),
                ("trimitere inactiv", f"/api/messages/conversations/{inactive_id}", {"content": "x"}),
                ("trimitere inexistent", "/api/messages/conversations/999", {"content": "x"})):
            mutate(label, "POST", path, body, A, ignore=("message.created_at",))
        mutate("trimitere corp text", "POST", conversation, "x", A, content_type="text/plain")

        # Descărcări (etapa 6b), cu serverele RPC false.
        config = db_path.parent / "autostart.conf"
        secret = db_path.parent / "aria2" / "rpc-secret"

        def downloads_case(label, method, path, cookie=A, prepare=None, cleanup=None):
            results = []
            for port in (python_port, rust_port):
                if prepare:
                    prepare()
                FakeRpc.calls.clear()
                reply = request(port, path, cookie, method)
                results.append((reply, list(FakeRpc.calls)))
                if cleanup:
                    cleanup()
            (p, p_calls), (r, r_calls) = results
            problems = [f"{field}: {p[i]!r} != {r[i]!r}" for i, field in ((0, "cod"), (1, "tip"), (2, "Vary")) if p[i] != r[i]]
            if (p[1] or "").startswith("application/json") and (r[1] or "").startswith("application/json"):
                if json.loads(p[5]) != json.loads(r[5]):
                    problems.append(f"corp: {p[5][:300]!r} != {r[5][:300]!r}")
            elif p[5] != r[5]:
                problems.append("corp diferit")
            if bool(p[4]) != bool(r[4]):
                problems.append(f"Set-Cookie: {p[4]!r} != {r[4]!r}")
            if p_calls != r_calls:
                problems.append(f"apeluri RPC: {p_calls} != {r_calls}")
            print(f"{'identic' if not problems else 'DIFERIT':8} {p[0]} {label}")
            for problem in problems:
                print("         ", problem)
                failures.append((label, path, problem))

        def toggle(name, value):
            return lambda: setattr(FakeRpc, name, value)

        def write_config(text):
            return lambda: config.write_text(text) if text is not None else config.unlink(missing_ok=True)

        saved_secret = secret.read_bytes() if secret.exists() else b"secret-test"
        secret.parent.mkdir(exist_ok=True)
        secret.write_bytes(saved_secret)
        listing = "/api/downloads"
        downloads_case("descărcări listă", "GET", listing)
        downloads_case("descărcări membru", "GET", listing, cookie=M)
        downloads_case("descărcări aria2 oprit", "GET", listing, prepare=toggle("aria2_down", True),
                       cleanup=toggle("aria2_down", False))
        downloads_case("descărcări Transmission oprit", "GET", listing, prepare=toggle("transmission_down", True),
                       cleanup=toggle("transmission_down", False))
        downloads_case("descărcări Transmission dezactivat", "GET", listing,
                       prepare=write_config("START_ARIA2=true\nSTART_TRANSMISSION=false\n"), cleanup=write_config(None))
        downloads_case("descărcări setare litere mici", "GET", listing,
                       prepare=write_config(" start_transmission = TRUE \n"), cleanup=write_config(None))
        downloads_case("descărcări fără secret aria2", "GET", listing, prepare=lambda: secret.unlink(),
                       cleanup=lambda: secret.write_bytes(saved_secret))
        for label, method, path in (
                ("aria2 pauză", "POST", "/api/downloads/0123456789abcdef/pause"),
                ("aria2 reluare", "POST", "/api/downloads/0123456789abcdef/resume"),
                ("aria2 ștergere activă", "DELETE", "/api/downloads/0123456789abcdef"),
                ("aria2 ștergere terminată", "DELETE", "/api/downloads/fedcba9876543210"),
                ("aria2 ștergere necunoscută", "DELETE", f"/api/downloads/{'e' * 16}"),
                ("aria2 pauză cu eroare", "POST", f"/api/downloads/{'d' * 16}/pause"),
                ("aria2 ID invalid", "POST", "/api/downloads/xyz/pause"),
                ("aria2 ID majuscule", "POST", "/api/downloads/0123456789ABCDEF/pause"),
                ("aria2 ruta transmission", "POST", "/api/downloads/transmission/pause"),
                ("Transmission pauză", "POST", f"/api/downloads/transmission/{'a' * 40}/pause"),
                ("Transmission reluare", "POST", f"/api/downloads/transmission/{'b' * 40}/resume"),
                ("Transmission ștergere", "DELETE", f"/api/downloads/transmission/{'a' * 40}"),
                ("Transmission hash majuscule", "POST", f"/api/downloads/transmission/{'A' * 40}/pause"),
                ("Transmission hash invalid", "POST", "/api/downloads/transmission/xyz/pause"),
                ("Transmission eroare", "DELETE", f"/api/downloads/transmission/{'f' * 40}")):
            downloads_case(label, method, path)
        downloads_case("aria2 pauză fără secret", "POST", "/api/downloads/0123456789abcdef/pause",
                       prepare=lambda: secret.unlink(), cleanup=lambda: secret.write_bytes(saved_secret))
        def create_case(label, body, cookie=A, content_type="application/json", path="/api/downloads"):
            results = []
            for port in (python_port, rust_port):
                FakeRpc.calls.clear()
                reply = request(port, path, cookie, "POST", body, content_type)
                results.append((reply, list(FakeRpc.calls)))
            (p, p_calls), (r, r_calls) = results
            problems = [f"{field}: {p[i]!r} != {r[i]!r}" for i, field in ((0, "cod"), (1, "tip")) if p[i] != r[i]]
            if (p[1] or "").startswith("application/json") and (r[1] or "").startswith("application/json"):
                if json.loads(p[5]) != json.loads(r[5]):
                    problems.append(f"corp: {p[5][:250]!r} != {r[5][:250]!r}")
            elif p[5] != r[5]:
                problems.append("corp diferit")
            if p_calls != r_calls:
                problems.append(f"apeluri RPC: {p_calls} != {r_calls}")
            print(f"{'identic' if not problems else 'DIFERIT':8} {p[0]} {label}")
            for problem in problems:
                print("         ", problem)
                failures.append((label, path, problem))

        magnet = "magnet:?xt=urn:btih:" + "c" * 40
        for label, body, cookie in (
                ("descărcare HTTP", {"url": " https://example.com/a.iso ", "destination": "files"}, A),
                ("descărcare magnet", {"url": magnet, "destination": "media"}, A),
                ("descărcare magnet dublură", {"url": magnet + "&dn=dup", "destination": "media"}, A),
                ("descărcare magnet eroare", {"url": magnet + "&dn=fail", "destination": "media"}, A),
                ("descărcare magnet greșit", {"url": "magnet:xt=1", "destination": "files"}, A),
                ("descărcare FTP", {"url": "ftp://example.com/a", "destination": "files"}, A),
                ("descărcare fără gazdă", {"url": "https:///a", "destination": "files"}, A),
                ("descărcare goală", {"url": "  ", "destination": "files"}, A),
                ("descărcare URL număr", {"url": 5, "destination": "files"}, A),
                ("descărcare alt proprietar", {"url": "http://example.com/b", "destination": "files", "owner_id": member}, A),
                ("descărcare proprietar inexistent", {"url": "http://example.com/b", "destination": "files", "owner_id": 999}, A),
                ("descărcare proprietar text", {"url": "http://example.com/b", "destination": "files", "owner_id": "1"}, A),
                ("descărcare destinație greșită", {"url": "http://example.com/b", "destination": "x"}, A),
                ("descărcare spațiu în URL", {"url": "http://example.com/a b", "destination": "files"}, A),
                ("descărcare membru", {"url": "http://example.com/b", "destination": "files"}, M)):
            create_case(label, body, cookie)
        create_case("descărcare corp text", "x", content_type="text/plain")
        torrent_boundary = "----TorrentTest42"

        def torrent_form(fields, filename="linux.torrent", data=b"d8:announce3:urle"):
            body = b""
            for name, value in fields:
                body += (f"--{torrent_boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n").encode()
            if filename is not None:
                body += (f"--{torrent_boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\n"
                         "Content-Type: application/x-bittorrent\r\n\r\n").encode() + data + b"\r\n"
            return body + f"--{torrent_boundary}--\r\n".encode()

        form_type = f"multipart/form-data; boundary={torrent_boundary}"
        for label, body in (
                ("torrent", torrent_form([("owner_id", admin), ("destination", "media")])),
                ("torrent alt proprietar", torrent_form([("owner_id", member), ("destination", "files")])),
                ("torrent extensie greșită", torrent_form([("owner_id", admin), ("destination", "media")], filename="a.txt")),
                ("torrent gol", torrent_form([("owner_id", admin), ("destination", "media")], data=b"")),
                ("torrent eroare Transmission", torrent_form([("owner_id", admin), ("destination", "media")], data=b"fail")),
                ("torrent fără proprietar", torrent_form([("destination", "media")])),
                ("torrent proprietar text", torrent_form([("owner_id", "abc"), ("destination", "media")])),
                ("torrent proprietar inexistent", torrent_form([("owner_id", 999), ("destination", "media")])),
                ("torrent fără destinație", torrent_form([("owner_id", admin)])),
                ("torrent fără fișier", torrent_form([("owner_id", admin), ("destination", "media")], filename=None))):
            create_case(label, body, path="/api/downloads/torrent", content_type=form_type)
        downloads_case("Transmission pauză oprit", "POST", f"/api/downloads/transmission/{'a' * 40}/pause",
                       prepare=toggle("transmission_down", True), cleanup=toggle("transmission_down", False))

        # Biblioteca media (etapa 6a).
        media_root = db_path.parent / "media"
        (media_root / str(admin)).mkdir(parents=True, exist_ok=True)
        (media_root / str(member)).mkdir(parents=True, exist_ok=True)
        (media_root / str(admin) / "film.mp4").write_bytes(b"\x00\x00\x00\x18ftypmp42" + bytes(range(256)) * 100)
        (media_root / str(admin) / "poza.JPG").write_bytes(b"\xff\xd8\xff" + b"j" * 500)
        (media_root / str(admin) / "Ședință.mp3").write_bytes(b"ID3" + b"m" * 300)
        (media_root / str(admin) / "nota.txt").write_text("nu e media")
        (media_root / str(admin) / "arhiva.mp4.gz").write_bytes(b"\x1f\x8b" + b"z" * 50)
        (media_root / str(admin) / "link.mp4").symlink_to(media_root / str(admin) / "film.mp4")
        (media_root / str(member) / "m.png").write_bytes(b"\x89PNG" + b"p" * 80)
        os.utime(media_root / str(admin) / "poza.JPG", (1_700_000_000, 1_700_000_000))
        temp = media_root / ".uploads" / str(admin)
        temp.mkdir(parents=True, exist_ok=True)
        pending, full = "a" * 32, "c" * 32
        (temp / f"{pending}.part").write_bytes(b"")
        (temp / f"{pending}.json").write_text(json.dumps({"filename": "partial.mp4", "size": 20, "fingerprint": "fp-p",
                                                          "media_type": "video", "mime_type": "video/mp4"}))
        (temp / f"{full}.part").write_bytes(b"abcd")
        (temp / f"{full}.json").write_text(json.dumps({"filename": "gata.mp4", "size": 4, "fingerprint": "fp-g",
                                                       "media_type": "video", "mime_type": "video/mp4"}))
        for label, path, cookie, extra in (
                ("media listă", "/api/media", A, None), ("media listă membru", "/api/media", M, None),
                ("media listă alt proprietar", f"/api/media?owner_id={member}", A, None),
                ("media listă membru cu owner", f"/api/media?owner_id={admin}", M, None),
                ("media proprietar inexistent", "/api/media?owner_id=999", A, None),
                ("media proprietar text", "/api/media?owner_id=abc", A, None),
                ("media owner gol", "/api/media?owner_id=", A, None),
                ("media redare", "/api/media/film.mp4", A, None),
                ("media descărcare", "/api/media/film.mp4?download=1", A, None),
                ("media Range", "/api/media/film.mp4", A, {"Range": "bytes=10-99"}),
                ("media diacritice", "/api/media/%C8%98edin%C8%9B%C4%83.mp3", A, None),
                ("media majuscule", "/api/media/poza.JPG", A, None),
                ("media nesuportat", "/api/media/nota.txt", A, None),
                ("media lipsă", "/api/media/nimic.mp4", A, None),
                ("media gz inline", "/api/media/arhiva.mp4.gz", A, None),
                ("media gz descărcare", "/api/media/arhiva.mp4.gz?download=1", A, None),
                ("media legătură", "/api/media/link.mp4", A, None),
                ("media alt proprietar", f"/api/media/m.png?owner_id={member}", A, None),
                ("media fără sesiune", "/api/media/film.mp4", None, None)):
            compare(label, path, cookie, extra)
        for label, path, cookie in (("media ștergere", "/api/media/film.mp4", A),
                                    ("media ștergere nesuportat", "/api/media/nota.txt", A),
                                    ("media ștergere lipsă", "/api/media/nimic.mp4", A),
                                    ("media ștergere alt proprietar", f"/api/media/m.png?owner_id={member}", A),
                                    ("media ștergere membru cu owner", f"/api/media/m.png?owner_id={member}", M)):
            mutate(label, "DELETE", path, None, cookie)
        init = "/api/media/uploads"
        for label, body, path in (
                ("încărcare reluabilă nouă", {"filename": "nou.mp4", "size": 1000, "fingerprint": "fp-1"}, init),
                ("încărcare reluabilă reluată", {"filename": "partial.mp4", "size": 20, "fingerprint": "fp-p"}, init),
                ("încărcare reluabilă alt proprietar", {"filename": "pt.mp4", "size": 5, "fingerprint": "x"},
                 f"{init}?owner_id={member}"),
                ("încărcare reluabilă mărime 0", {"filename": "a.mp4", "size": 0, "fingerprint": "x"}, init),
                ("încărcare reluabilă mărime text", {"filename": "a.mp4", "size": "5", "fingerprint": "x"}, init),
                ("încărcare reluabilă mărime reală", {"filename": "a.mp4", "size": 5.5, "fingerprint": "x"}, init),
                ("încărcare reluabilă mărime bool", {"filename": "a.mp4", "size": True, "fingerprint": "x"}, init),
                ("încărcare reluabilă prea mare", {"filename": "a.mp4", "size": 60 * 1024 ** 3, "fingerprint": "x"}, init),
                ("încărcare reluabilă fără amprentă", {"filename": "a.mp4", "size": 5}, init),
                ("încărcare reluabilă nume cu /", {"filename": "a/b.mp4", "size": 5, "fingerprint": "x"}, init),
                ("încărcare reluabilă nesuportat", {"filename": "a.txt", "size": 5, "fingerprint": "x"}, init),
                ("încărcare reluabilă existent", {"filename": "film.mp4", "size": 5, "fingerprint": "x"}, init)):
            mutate(label, "POST", path, body, A, ignore=("upload_id",) if "nouă" in label or "alt" in label else ())
        chunk = f"/api/media/uploads/{pending}"
        for label, path, body, extra in (
                ("bucată", chunk, b"0123456789", {"X-Upload-Offset": "0"}),
                ("bucată decalaj greșit", chunk, b"0123456789", {"X-Upload-Offset": "5"}),
                ("bucată prea mare", chunk, b"x" * 30, {"X-Upload-Offset": "0"}),
                ("bucată goală", chunk, b"", {"X-Upload-Offset": "0"}),
                ("bucată fără decalaj", chunk, b"x", None),
                ("bucată decalaj text", chunk, b"x", {"X-Upload-Offset": "abc"}),
                ("bucată ID invalid", "/api/media/uploads/xyz", b"x", {"X-Upload-Offset": "0"}),
                ("bucată necunoscută", f"/api/media/uploads/{'b' * 32}", b"x", {"X-Upload-Offset": "0"})):
            mutate(label, "PUT", path, body, A, content_type="application/octet-stream", extra=extra)
        for label, path in (("finalizare", f"/api/media/uploads/{full}/complete"),
                            ("finalizare incompletă", f"/api/media/uploads/{pending}/complete"),
                            ("finalizare necunoscută", f"/api/media/uploads/{'b' * 32}/complete")):
            mutate(label, "POST", path, None, A)
        for label, name, data in (("media încărcare simplă", "nou.png", b"\x89PNG" + b"n" * 64),
                                  ("media încărcare nesuportat", "x.txt", b"x"),
                                  ("media încărcare existent", "film.mp4", b"x"),
                                  ("media încărcare nume gol", "", b"x")):
            body, content_type = multipart([("file", name, data, "application/octet-stream")])
            # Fișierul nou e scris la momente diferite în cele două rulări.
            mutate(label, "POST", "/api/media", body, A, content_type=content_type, ignore=("modified_at",))

        # Încărcări (etapa 4c): corpuri multipart ca cele trimise de browser, plus forme neobișnuite.
        def upload_case(label, parts, path="/api/files", cookie=A, **options):
            body, content_type = multipart(parts, **options)
            mutate(label, "POST", path, body, cookie, content_type=content_type)

        binary = bytes(range(256)) * 4096 + b"\r\n------RustTest7MA4YWx\r\n--\r\n"
        (vault / "rupt.txt").symlink_to(vault / "nu-exista")
        text = ("file", "nou.txt", b"continut nou\n", "text/plain")
        upload_case("încărcare în rădăcină", [text])
        upload_case("încărcare în subdosar", [("path", None, b"Docs", None), text])
        upload_case("încărcare cale după fișier", [text, ("path", None, b"Docs/Ana", None)])
        upload_case("încărcare binar 1 MB", [("file", "date.bin", binary, "application/octet-stream")])
        upload_case("încărcare nume cu diacritice", [("file", "Ședință nouă.pdf", b"%PDF", "application/pdf")])
        upload_case("încărcare nume cu spații în jur", [("file", "  spatii.txt ", b"x", "text/plain")])
        upload_case("încărcare fișier gol", [("file", "zero.txt", b"", "text/plain")])
        upload_case("încărcare nume existent", [("file", "gol.bin", b"x", None)])
        upload_case("încărcare peste dosar", [("file", "Docs", b"x", None)])
        upload_case("încărcare peste legătură ruptă", [("file", "rupt.txt", b"x", None)])
        upload_case("încărcare nume ..", [("file", "..", b"x", None)])
        upload_case("încărcare nume gol", [("file", "", b"x", None)])
        upload_case("încărcare nume cu %22", [("file", "a%22b.txt", b"x", None)])
        upload_case("încărcare dosar lipsă", [("path", None, b"nimic", None), text])
        upload_case("încărcare în fișier", [("path", None, "raport final.pdf".encode(), None), text])
        upload_case("încărcare cale cu ..", [("path", None, b"Docs/..", None), text])
        upload_case("încărcare fără fișier", [("path", None, b"Docs", None)])
        upload_case("încărcare două fișiere", [text, ("file", "al-doilea.txt", b"y", None)])
        upload_case("încărcare câmp în plus", [("descriere", None, b"x", None), text])
        upload_case("încărcare doar LF", [text], newline=b"\n")
        upload_case("încărcare admin alt seif", [("file", "de-la-admin.txt", b"a", None)],
                    path=f"/api/admin/vaults/{member}/files")
        upload_case("încărcare admin seif inexistent", [text], path="/api/admin/vaults/999/files")
        upload_case("încărcare membru pe ruta admin", [text], path=f"/api/admin/vaults/{admin}/files", cookie=M)
        upload_case("încărcare fără sesiune", [text], cookie=None)
        mutate("încărcare corp text", "POST", "/api/files", b"x", A, content_type="text/plain")

        # Integrare: cont cerut și aprobat prin Rust, apoi login prin Flask cu aceeași parolă.
        status = request(rust_port, register, None, "POST", {"username": "rust.user", "password": "parola-rust-12345"})[0]
        new_id = sqlite3.connect(db_path).execute(
            "SELECT id FROM registration_requests WHERE username = 'rust.user'").fetchone()[0]
        approved = request(rust_port, f"/api/admin/registrations/{new_id}/approve", cookies["admin"], "POST")[0]
        flask_login = request(python_port, login, None, "POST", {"username": "rust.user", "password": "parola-rust-12345"})[0]
        rust_login = request(rust_port, login, None, "POST", {"username": "rust.user", "password": "parola-rust-12345"})[0]
        print(f"integrare: cerere {status}, aprobare {approved}, login Flask {flask_login}, login Rust {rust_login}")
        if (status, approved, flask_login, rust_login) != (201, 201, 200, 200):
            failures.append(("integrare", "auth", "cont creat de Rust"))

        # Monitor cu sursă și sesiune active (inserate direct, cu timp curent).
        connection = sqlite3.connect(db_path)
        stamp = datetime.now(timezone.utc).isoformat()
        connection.execute(
            "INSERT INTO monitor_sources (source_id, user_id, desired_state, actual_state, camera_facing,"
            " speaker_supported, speaker_only, error_message, created_at, last_seen_at)"
            " VALUES ('source-test-0000000001', ?, 'live', 'live', 'user', 1, 0, NULL, ?, ?)",
            (member, stamp, stamp),
        )
        connection.execute(
            "INSERT INTO monitor_sessions (session_id, source_user_id, offer_json, answer_json, created_at,"
            " source_updated_at) VALUES ('session-test-000000001', ?, '{\"type\":\"offer\",\"sdp\":\"v=0\"}', NULL, ?, ?)",
            (member, stamp, stamp),
        )
        connection.commit()
        connection.close()
        compare("admin", "/api/monitor/status", cookies["admin"])

        # Fără Flask: ce e servit de Rust răspunde în continuare, restul dă 502.
        python.terminate()
        python.wait(timeout=10)
        served = {"/api/auth/me", "/api/messages/unread", "/messages", "/api/ai/status"}
        admin_only = {"/api/monitor/status", "/api/system/history", "/api/system/history?hours=168",
                      "/api/system/alerts?limit=100", "/api/system/alerts?limit=1", "/api/system/status"}
        # În modul fără Python (etapa 8g) nu mai există 502: răspunsurile au fost comparate mai sus.
        for label, cookie in ([] if os.environ.get("COMPARE_RUST_STANDALONE") else cookies.items()):
            for path in paths:
                expected = 200 if (label == "admin" and path in served | admin_only | {"/status"}) or (
                    label == "member" and path in served) or (path in pages and label not in signed) else 502
                status = request(rust_port, path, cookie)[0]
                if status != expected:
                    failures.append((label, path, f"fără Flask: {status} în loc de {expected}"))
                    print(f"DIFERIT  fără Flask {label} {path}: {status} != {expected}")
        status = request(rust_port, "/api/files/raport%20final.pdf", cookies["admin"])[0]
        if status != 200:
            failures.append(("download", "/api/files", f"fără Flask: {status}"))
        status = request(rust_port, f"/s/{good}")[0]
        if status != 200:
            failures.append(("link public", "/s/", f"fără Flask: {status}"))
        body, content_type = multipart([("file", "fara-flask.txt", b"rust", "text/plain")])
        status = request(rust_port, "/api/files", cookies["admin"], "POST", body, content_type)[0]
        if status != 201:
            failures.append(("încărcare", "/api/files", f"fără Flask: {status}"))
            print(f"DIFERIT  fără Flask încărcare: {status} != 201")
        for label, method, path, body, expected in (
                ("downloads", "GET", "/api/downloads", None, 200),
                ("AI istoric", "GET", "/api/ai/history", None, 200),
                ("backup listă", "GET", "/api/admin/backups", None, 200),
                ("migrare descărcare", "GET", "/api/admin/migrations/cloud-in-buzunar-migration-20260912T155030Z.tar.gz/download", None, 200),
                ("AI chat", "POST", "/api/ai/chat", {"message": "fără Flask"}, 200),
                ("contacte", "GET", "/api/messages/contacts", None, 200),
                ("trimitere mesaj", "POST", f"/api/messages/conversations/{member}", {"content": "fără Flask"}, 201),
                ("redare înregistrare", "GET", "/api/monitor/recordings/1", None, 200),
                ("cod de asociere", "POST", "/api/monitor/devices/pairing-code", None, 201),
                ("puls vizitator", "POST", "/api/monitor/viewer/heartbeat", {"session_id": SID}, 200),
                ("dosar nou", "POST", "/api/folders", {"name": "fara-flask"}, 201),
                ("redenumire", "PATCH", "/api/entries/gol.bin", {"name": "gol2.bin"}, 200),
                ("ștergere fișier", "DELETE", "/api/files/gol2.bin", None, 200),
                ("ștergere dosar", "DELETE", "/api/folders/fara-flask", None, 200),
                ("link nou", "POST", "/api/shares", {"path": "Docs/notes.md", "expiry_hours": 24}, 201),
                ("revocare link", "DELETE", f"/api/shares/{good_id}", None, 200)):
            status = request(rust_port, path, cookies["admin"], method, body)[0]
            if status != expected:
                failures.append((label, path, f"fără Flask: {status} în loc de {expected}"))
                print(f"DIFERIT  fără Flask {label} {path}: {status} != {expected}")
        for label, method, path, body, expected in (
            ("logout", "POST", "/api/auth/logout", None, 200),
            ("login", "POST", "/api/auth/login", {"username": "admin", "password": PASSWORD}, 200),
            # Fără Python (etapa 8g), Rust răspunde singur cu 400 „Expected JSON body”.
            ("login text", "POST", "/api/auth/login", b"x", 400 if os.environ.get("COMPARE_RUST_STANDALONE") else 502),
        ):
            status = request(rust_port, path, None, method, body, "text/plain" if isinstance(body, bytes) else "application/json")[0]
            if status != expected:
                failures.append((label, path, f"fără Flask: {status} în loc de {expected}"))
                print(f"DIFERIT  fără Flask {label}: {status} != {expected}")
        print("Fără Flask: verificat")
    finally:
        fake_llama.kill()
        for process in (python, rust):
            if process.poll() is None:
                process.terminate()
                process.wait(timeout=10)
        temporary.cleanup()
    print("Rezultat:", "identic" if not failures else f"{len(failures)} diferențe")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
