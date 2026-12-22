"""Compară live, doar cu citiri, resursele și energia: Python (8080) față de un server Rust
pornit separat pe datele reale (agentul oprit).

Valorile care se schimbă de la o citire la alta (procesor, temperaturi, rețea, curent) nu se
compară; se compară structura completă și câmpurile stabile.
Folosire: python tests/compare_sensors.py <cale către cloud-server>
"""

import http.client
import json
import os
import socket
import sqlite3
import subprocess
import sys
import time
from pathlib import Path

DATA = Path.home() / "cloud-in-buzunar-data"
BINARY = Path(sys.argv[1]).resolve()
PROJECT = Path(__file__).resolve().parents[1]


def free_port():
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


def shape(value):
    if isinstance(value, dict):
        return {key: shape(item) for key, item in value.items()}
    if isinstance(value, list):
        return [shape(value[0])] if value else []
    return "număr" if isinstance(value, (int, float)) and not isinstance(value, bool) else type(value).__name__


def get(port, path, cookie):
    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=60)
    connection.request("GET", path, headers={"Cookie": cookie})
    reply = connection.getresponse()
    return reply.status, json.loads(reply.read())


def pick(data, paths):
    out = {}
    for path in paths:
        value = data
        for part in path.split("."):
            value = value.get(part) if isinstance(value, dict) else None
        out[path] = value
    return out


def main():
    sys.path.insert(0, str(PROJECT))
    from flask import Flask

    app = Flask("verificare")
    app.secret_key = (DATA / "flask-secret-key").read_text().strip()
    admin = sqlite3.connect(DATA / "cloud-in-buzunar.sqlite3").execute(
        "SELECT id FROM users WHERE role = 'admin' AND is_active = 1 ORDER BY id LIMIT 1").fetchone()[0]
    cookie = "cloud_in_buzunar_session=" + app.session_interface.get_signing_serializer(app).dumps(
        {"_permanent": True, "user_id": admin})
    port = free_port()
    rust = subprocess.Popen([str(BINARY)], cwd=PROJECT, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                            env={**os.environ, "CLOUD_RUST_PORT": str(port), "CLOUD_RUST_AGENT": "false"})
    failures = []
    try:
        for _ in range(100):
            try:
                socket.create_connection(("127.0.0.1", port), timeout=1).close()
                break
            except OSError:
                time.sleep(0.2)
        stable = {
            "/api/system/resources": ["cpu.logical_cores", "cpu.source", "cpu.note", "cpu.available", "memory.total_bytes",
                                      "memory.available", "storage.total_bytes", "storage.available", "gpu.available",
                                      "gpu.source", "gpu.note", "gpu.maximum_frequency_hz", "android_cpu.available",
                                      "process_note", "network.note", "temperature.available", "temperature.health"],
            "/api/system/power": ["battery.available", "battery.root_available", "battery.technology", "battery.health",
                                  "battery.design_capacity_ah", "battery.full_capacity_ah", "battery.health_percent",
                                  "battery.health_estimate_source", "battery.cycle_count", "battery.charge_control",
                                  "battery.acc_capacity", "battery.charger_present", "battery.plugged", "battery.status",
                                  "thermal.available", "thermal.root_available", "thermal.severity",
                                  "thermal.severity_label", "policy", "guardian"],
        }
        for path, fields in stable.items():
            (pc, p), (rc, r) = get(8080, path, cookie), get(port, path, cookie)
            problems = []
            if (pc, shape(p)) != (rc, shape(r)):
                problems.append(f"structură sau cod diferit: {pc} {rc}")
            sp, sr = pick(p, fields), pick(r, fields)
            problems += [f"{k}: {sp[k]!r} != {sr[k]!r}" for k in fields if sp[k] != sr[k]]
            if path.endswith("resources"):
                services = lambda d: [(s["id"], s["enabled"]) for s in d["managed_services"]]
                if services(p) != services(r):
                    problems.append(f"servicii: {services(p)} != {services(r)}")
                names = lambda d: {(x["name"], x["service_id"]) for x in d["processes"] if x["service_id"] != "other"}
                missing = names(p) ^ names(r)
                if missing - {("Python process", "python")}:
                    problems.append(f"procese diferite: {missing}")
            else:
                sensors = lambda d: len(d["thermal"]["sensors"])
                if sensors(p) != sensors(r):
                    problems.append(f"senzori: {sensors(p)} != {sensors(r)}")
            print(f"{'identic' if not problems else 'DIFERIT':8} {path}")
            for problem in problems:
                print("         ", problem)
            failures += problems
    finally:
        rust.terminate()
        rust.wait(timeout=10)
    print("Rezultat:", "identic" if not failures else f"{len(failures)} diferențe")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
