"""Drive the real Rust server without Python behind it, in a disposable HOME: honeypot and new accounts."""
import http.client
import json
import os
from pathlib import Path
import re
import socket
import sqlite3
import subprocess
import sys
import tempfile
import time
import unittest

from tests.test_rust_server import BINARY, ROOT, port, stop


@unittest.skipUnless(BINARY.is_file(), "Build the Rust release first")
class StandaloneTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        home = tempfile.TemporaryDirectory()
        cls.addClassCleanup(home.cleanup)
        cls.data = Path(home.name) / "cloud-in-buzunar-data"
        cls.port, cls.ssh = port(), port()
        while cls.ssh % 100 == 23 or cls.ssh == cls.port:
            cls.ssh = port()
        env = dict(os.environ, HOME=home.name, CLOUD_DATA_DIR=str(cls.data), CLOUD_RUST_PORT=str(cls.port),
                   CLOUD_RUST_STANDALONE="true", CLOUD_RUST_AGENT="false", CLOUD_HONEYPOT_PORTS=str(cls.ssh))
        subprocess.run([sys.executable, "-c",
                        "from app.main import app; from app.database import create_user; "
                        "create_user('test-admin','test-password-123','admin'); "
                        "create_user('test-member','test-password-123','user')"], cwd=ROOT, env=env, check=True)
        cls.rust = subprocess.Popen([str(BINARY)], cwd=ROOT, env=env)
        cls.addClassCleanup(stop, cls.rust)
        for _ in range(80):
            try:
                if cls.request("GET", "/api/health")[0] == 200:
                    return
            except OSError:
                time.sleep(.15)
        raise RuntimeError("Server startup failed")

    @classmethod
    def request(cls, method, path, body=None, ip="192.0.2.1", headers=None):
        con = http.client.HTTPConnection("127.0.0.1", cls.port, timeout=10)
        try:
            con.request(method, path, body, {"X-Forwarded-For": ip, "User-Agent": "scanner", **(headers or {})})
            res = con.getresponse()
            return res.status, res.read().decode(), res.headers
        finally:
            con.close()

    def login(self, name, password, ip="192.0.2.1"):
        return self.request("POST", "/api/auth/login", json.dumps({"username": name, "password": password}), ip,
                            {"Content-Type": "application/json"})

    def summary(self, name="test-admin"):
        cookie = self.login(name, "test-password-123")[2]["Set-Cookie"].split(";")[0]
        return self.request("GET", "/api/system/honeypot", headers={"Cookie": cookie})

    def alerts(self, ip):
        with sqlite3.connect(self.data / "cloud-in-buzunar.sqlite3") as db:
            return [row[0] for row in db.execute(
                "SELECT severity FROM system_alert_events WHERE alert_key = ? ORDER BY id", (f"honeypot:{ip}",))]

    def test_decoy_file_and_canary_login(self):
        ip = "192.0.2.10"
        status, body, _ = self.request("GET", "/.env", ip=ip)
        self.assertEqual(status, 200)
        user, password = re.search(r"ADMIN_USER=(\S+)\nADMIN_PASSWORD=(\S+)", body).groups()
        self.assertEqual(self.alerts(ip), ["warning"])
        self.request("GET", "/.git/config", ip=ip)
        self.assertEqual(self.alerts(ip), ["warning"], "one alert per address")
        # The decoy account opens nothing, and the attacker sees the ordinary error.
        status, body, headers = self.login(user, password, ip)
        self.assertEqual((status, json.loads(body)), (401, {"error": "Invalid credentials"}))
        self.assertIsNone(headers["Set-Cookie"])
        self.assertEqual(self.alerts(ip), ["warning", "critical"])

    def test_login_decoy_never_stores_the_password(self):
        status, body, _ = self.request("POST", "/wp-login.php", "log=root&pwd=typed-secret-value", "192.0.2.20",
                                       {"Content-Type": "application/x-www-form-urlencoded"})
        self.assertEqual(status, 200)
        self.assertIn("Incorrect username or password", body)
        event = next(e for e in json.loads(self.summary()[1])["events"] if e["ip"] == "192.0.2.20")
        self.assertEqual((event["username"], event["kind"], event["agent"]), ("root", "login", "scanner"))
        for file in self.data.glob("honeypot*"):
            self.assertNotIn(b"typed-secret-value", file.read_bytes())

    def test_ssh_decoy(self):
        with socket.create_connection(("127.0.0.1", self.ssh), timeout=5) as sock:
            self.assertTrue(sock.recv(64).startswith(b"SSH-2.0-"))
            sock.sendall(b"SSH-2.0-probe\r\n")
            self.assertEqual(sock.recv(64), b"")
        time.sleep(.3)
        events = json.loads(self.summary()[1])["events"]
        self.assertTrue(any(e["kind"] == "ssh" and e["agent"] == "SSH-2.0-probe" for e in events))

    def test_panel_is_for_administrators(self):
        self.assertEqual(self.request("GET", "/api/system/honeypot")[0], 401)
        self.assertEqual(self.summary("test-member")[0], 403)
        self.assertEqual(self.summary()[0], 200)

    def test_new_account_on_a_fresh_installation(self):
        for name, pages in (("test-member", ["/api/files"]), ("test-admin", ["/api/files", "/api/system/status"])):
            cookie = {"Cookie": self.login(name, "test-password-123")[2]["Set-Cookie"].split(";")[0]}
            for page in pages:
                self.assertEqual(self.request("GET", page, headers=cookie)[0], 200, (name, page))

    def test_real_pages_are_untouched(self):
        self.assertIn("<title>Sign in</title>", self.request("GET", "/")[1])
        self.assertEqual(self.request("GET", "/api/files/.env")[0], 401)
        self.assertEqual(self.request("GET", "/missing")[0], 404)


if __name__ == "__main__":
    unittest.main()
