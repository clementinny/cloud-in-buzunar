"""Compară rutele web din etapa 2 între Flask și serverul Rust, pe date de test.

Rulare (din rădăcina proiectului, cu binarul compilat):
    .venv/bin/python tests/compare_rust_web.py server/target/release/cloud-server

Pornește Flask și Rust pe porturi temporare, cu un HOME temporar, deci nu atinge
datele reale. Pentru fiecare rută și fiecare tip de cookie compară codul, tipul,
corpul, antetul Vary și cookie-ul re-semnat. Apoi oprește Flask: rutele cu sesiune
validă trebuie să răspundă tot (le servește Rust), restul trebuie să dea 502.
"""

import http.client
import json
import os
import shutil
import socket
import sqlite3
import subprocess
import sys
import tempfile
import time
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


def request(port, path, cookie=None, method="GET", body=None):
    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
    headers = {"Accept": "application/json"}
    if cookie:
        headers["Cookie"] = cookie
    if body is not None:
        body = json.dumps(body)
        headers["Content-Type"] = "application/json"
    connection.request(method, path, body=body, headers=headers)
    response = connection.getresponse()
    data = response.read()
    connection.close()
    return response.status, response.getheader("Content-Type"), response.getheader("Vary"), response.getheader("Location"), response.getheader("Set-Cookie"), data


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
        "title": "Baterie scăzută", "message": "Bateria are 10%.",
    }], 30)

    from app.main import app  # creează cheia sesiunii înainte de pornirea lui Rust

    db_path = Path(home) / "cloud-in-buzunar-data" / "cloud-in-buzunar.sqlite3"
    # aria2 și Transmission sunt serviciile reale de pe telefon; RPC-ul aria2 cere secretul real.
    real_secret = REAL_HOME / "cloud-in-buzunar-data" / "aria2" / "rpc-secret"
    if real_secret.is_file():
        (db_path.parent / "aria2").mkdir(exist_ok=True)
        shutil.copy(real_secret, db_path.parent / "aria2" / "rpc-secret")
    # Python citește bateria cu termux-battery-status; Rust primește aceeași citire (agentul e oprit).
    battery = json.loads(subprocess.run(["termux-battery-status"], capture_output=True, text=True, timeout=20).stdout)
    battery_seed = f"{battery.get('percentage', '')}|{battery.get('temperature', '')}|{battery.get('status', '')}"
    python_port, rust_port = free_port(), free_port()
    python = subprocess.Popen(
        [sys.executable, "-c", f"from app.main import app; app.run(host='127.0.0.1', port={python_port}, threaded=True)"],
        cwd=PROJECT, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
    )
    rust = subprocess.Popen(
        [str(BINARY)], cwd=PROJECT, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        env={**env, "CLOUD_DATA_DIR": str(db_path.parent), "CLOUD_RUST_PORT": str(rust_port),
             "CLOUD_API_PORT": str(python_port), "CLOUD_RUST_AGENT": "false",
             "CLOUD_RUST_TEST_BATTERY": battery_seed},
    )
    failures = []
    try:
        wait(python_port, "/api/health")
        wait(rust_port, "/api/live")

        def login(name):
            status, *_, set_cookie, _ = request(python_port, "/api/auth/login", method="POST",
                                                body={"username": name, "password": PASSWORD})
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
        volatile = {("web", "PID worker"), ("web", "Uptime dispozitiv"), ("database", "Verificare"),
                    ("battery", "Temperatură")}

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

        def compare(label, path, cookie):
            p = request(python_port, path, cookie)
            r = request(rust_port, path, cookie)
            problems = []
            for index, field in ((0, "cod"), (1, "tip"), (2, "Vary"), (3, "Location")):
                if p[index] != r[index]:
                    problems.append(f"{field}: {p[index]!r} != {r[index]!r}")
            if (p[1] or "").startswith("application/json"):
                if normalize(path, json.loads(p[5])) != normalize(path, json.loads(r[5])):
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

        for label, cookie in cookies.items():
            for path in paths:
                compare(label, path, cookie)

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
        for label, cookie in cookies.items():
            for path in paths:
                expected = 200 if (label == "admin" and path in served | admin_only | {"/status"}) or (
                    label == "member" and path in served) else 502
                status = request(rust_port, path, cookie)[0]
                if status != expected:
                    failures.append((label, path, f"fără Flask: {status} în loc de {expected}"))
                    print(f"DIFERIT  fără Flask {label} {path}: {status} != {expected}")
        print("Fără Flask: verificat")
    finally:
        for process in (python, rust):
            if process.poll() is None:
                process.terminate()
                process.wait(timeout=10)
        temporary.cleanup()
    print("Rezultat:", "identic" if not failures else f"{len(failures)} diferențe")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
