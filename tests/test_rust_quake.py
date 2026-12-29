"""Earthquake alerts on the real Rust server, with a stand-in for the EMSC catalogue."""
from datetime import datetime, timedelta, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
import unittest

from tests import test_rust_server
from tests.test_rust_server import BINARY, ROOT, port, stop


def quake(identity, magnitude, minutes, lat=45.7, lon=26.6, region="ROMANIA"):
    at = datetime.now(timezone.utc) - timedelta(minutes=minutes)
    return {"type": "Feature", "properties": {
        "unid": identity, "time": at.strftime("%Y-%m-%dT%H:%M:%S.%fZ"), "mag": magnitude, "lat": lat, "lon": lon,
        "depth": 120.4, "evtype": "ke", "flynn_region": region}}


class Catalogue(BaseHTTPRequestHandler):
    status, features, paths = 200, [], []

    def do_GET(self):
        self.paths.append(self.path)
        body = json.dumps({"type": "FeatureCollection", "features": self.features}).encode() if self.status == 200 else b""
        self.send_response(self.status)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_):
        pass


@unittest.skipUnless(BINARY.is_file(), "Build the Rust release first")
class QuakeTests(unittest.TestCase):
    request = classmethod(test_rust_server.ServerTests.request.__func__)

    @classmethod
    def setUpClass(cls):
        source = ThreadingHTTPServer(("127.0.0.1", 0), Catalogue)
        threading.Thread(target=source.serve_forever, daemon=True).start()
        cls.addClassCleanup(source.shutdown)
        home = tempfile.TemporaryDirectory()
        cls.addClassCleanup(home.cleanup)
        cls.data = Path(home.name) / "cloud-in-buzunar-data"
        cls.port = port()
        env = dict(os.environ, HOME=home.name, CLOUD_DATA_DIR=str(cls.data), CLOUD_RUST_PORT=str(cls.port),
                   CLOUD_RUST_STANDALONE="true", CLOUD_RUST_AGENT="false", CLOUD_HONEYPOT="false",
                   CLOUD_QUAKE_TEST_ENDPOINT=f"http://127.0.0.1:{source.server_port}/query")
        subprocess.run([sys.executable, "-c",
                        "from app.main import app; from app.database import create_user; "
                        "create_user('test-admin','test-password-123','admin'); "
                        "create_user('test-member','test-password-123','user')"], cwd=ROOT, env=env, check=True)
        Catalogue.features = [quake("strong", 4.6, 5), quake("small", 3.4, 6), quake("yesterday", 5.0, 1500),
                              quake("far", 5.0, 7, 42.0, 19.0, "ALBANIA")]
        cls.rust = subprocess.Popen([str(BINARY)], cwd=ROOT, env=env)
        cls.addClassCleanup(stop, cls.rust)
        for _ in range(80):
            try:
                if cls.request("GET", "/api/health")[0] == 200:
                    return
            except OSError:
                time.sleep(.15)
        raise RuntimeError("Server startup failed")

    def cookie(self, name):
        code, _, headers = self.request("POST", "/api/auth/login", {"username": name, "password": "test-password-123"})
        self.assertEqual(code, 200)
        return {"Cookie": headers["Set-Cookie"].split(";")[0]}

    def alerts(self):
        with sqlite3.connect(self.data / "cloud-in-buzunar.sqlite3", timeout=10) as db:
            return db.execute("SELECT alert_key, category, severity, title FROM system_alert_events ORDER BY id").fetchall()

    def wait(self, ready):
        until = time.time() + 20
        while time.time() < until and not ready():
            time.sleep(.2)
        self.assertTrue(ready())

    def test_alerts_once_and_follows_corrections(self):
        self.wait(lambda: self.alerts())
        first = ("earthquake:strong", "earthquake", "warning", "Earthquake M 4.6: Romania")
        self.assertEqual(self.alerts(), [first], "not the small, old or distant ones")
        self.assertNotIn("start=&", Catalogue.paths[0])
        code, listed, _ = self.request("GET", "/api/system/earthquakes", headers=self.cookie("test-admin"))
        self.assertEqual((code, listed["enabled"], listed["alert_from"]), (200, True, 4.0))
        self.assertEqual([(q["id"], q["alert"]) for q in listed["earthquakes"]],
                         [("strong", True), ("small", False), ("far", False), ("yesterday", True)])

        # The magnitude of one is raised, another is withdrawn, the source fails for a while.
        Catalogue.features = [quake("strong", 4.4, 5), quake("small", 5.7, 6)]
        self.wait(lambda: len(self.alerts()) == 2)
        self.assertEqual(self.alerts()[1], ("earthquake:small", "earthquake", "critical", "Earthquake M 5.7: Romania"))
        Catalogue.status = 503
        seen = len(Catalogue.paths)
        self.wait(lambda: len(Catalogue.paths) > seen + 2)
        _, listed, _ = self.request("GET", "/api/system/earthquakes", headers=self.cookie("test-admin"))
        self.assertEqual([(q["id"], q["magnitude"]) for q in listed["earthquakes"]],
                         [("strong", 4.4), ("small", 5.7), ("yesterday", 5.0)])
        Catalogue.status = 204
        self.wait(lambda: not self.request("GET", "/api/system/earthquakes", headers=self.cookie("test-admin"))[1]["earthquakes"])
        self.assertEqual(len(self.alerts()), 2)

    def test_what_was_felt_at_home_is_confirmed(self):
        # Felt a minute after it began; also weaker than the limit of the distant news.
        with sqlite3.connect(self.data / "cloud-in-buzunar.sqlite3", timeout=10) as db:
            db.execute("DELETE FROM system_alert_events")
            db.execute("INSERT INTO room_quakes (at_ms) VALUES (?)", (int((time.time() - 9 * 60) * 1000),))
        Catalogue.status, Catalogue.features = 200, [quake("felt", 5.1, 10, region="ROMANIA"), quake("felt-less", 3.2, 10.5)]
        for _ in range(60):
            with sqlite3.connect(self.data / "cloud-in-buzunar.sqlite3", timeout=10) as db:
                alerts = db.execute("SELECT alert_key, title FROM system_alert_events").fetchall()
                state, emsc = db.execute("SELECT state, emsc_json FROM room_quakes").fetchone()
            if state == "confirmed":
                break
            time.sleep(.2)
        self.assertEqual((state, json.loads(emsc)["id"]), ("confirmed", "felt"))
        time.sleep(1.5)
        with sqlite3.connect(self.data / "cloud-in-buzunar.sqlite3", timeout=10) as db:
            alerts = db.execute("SELECT alert_key, title FROM system_alert_events").fetchall()
        # Announced once, by the home and not a second time as distant news.
        self.assertEqual(alerts, [("room:earthquake:confirmed", "Earthquake confirmed: M 5.1, Romania")])

    def test_only_administrators_see_the_list(self):
        self.assertEqual(self.request("GET", "/api/system/earthquakes")[0], 401)
        self.assertEqual(self.request("GET", "/api/system/earthquakes", headers=self.cookie("test-member"))[0], 403)


if __name__ == "__main__":
    unittest.main()
