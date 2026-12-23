"""Photos sent by the paired phone, on the real Rust server."""
from datetime import datetime, timezone
import hashlib
import http.client
import json
import os
from pathlib import Path
import socket
import sqlite3
import subprocess
import sys
import tempfile
import time
import unittest

from tests import test_rust_server
from tests.test_rust_server import BINARY, ROOT, port, stop

TAKEN = 1_790_000_000_000


@unittest.skipUnless(BINARY.is_file(), "Build the Rust release first")
class PhotoTests(unittest.TestCase):
    request = classmethod(test_rust_server.ServerTests.request.__func__)

    @classmethod
    def setUpClass(cls):
        home = tempfile.TemporaryDirectory()
        cls.addClassCleanup(home.cleanup)
        cls.data = Path(home.name) / "cloud-in-buzunar-data"
        cls.port = port()
        env = dict(os.environ, HOME=home.name, CLOUD_DATA_DIR=str(cls.data), CLOUD_RUST_PORT=str(cls.port),
                   CLOUD_RUST_STANDALONE="true", CLOUD_RUST_AGENT="false", CLOUD_HONEYPOT="false")
        subprocess.run([sys.executable, "-c",
                        "from app.main import app; from app.database import create_user; "
                        "create_user('test-admin','test-password-123','admin')"], cwd=ROOT, env=env, check=True)
        now = datetime.now(timezone.utc).isoformat()
        with sqlite3.connect(cls.data / "cloud-in-buzunar.sqlite3") as db:
            cls.user = db.execute("SELECT id FROM users WHERE username='test-admin'").fetchone()[0]
            for name in ("phone", "revoked"):
                db.execute("INSERT INTO monitor_devices(user_id,device_name,token_hash,created_at,last_seen_at,revoked_at) VALUES(?,?,?,?,?,?)",
                           (cls.user, name, hashlib.sha256(f"token-{name}".encode()).hexdigest(), now, now, now if name == "revoked" else None))
        cls.library = cls.data / "media" / str(cls.user)
        cls.temporary = cls.data / "media/.uploads" / str(cls.user)
        cls.temporary.mkdir(parents=True)
        (cls.temporary / "phone-0011.tmp").write_bytes(b"left by a restart")
        (cls.data / "caddy").mkdir(exist_ok=True)
        (cls.data / "caddy/proxy.conf").write_text("HTTPS_HOST=192.0.2.10\nHTTPS_ADDITIONAL_HOSTS=100.64.0.9\\ 127.0.0.1\nHTTPS_PORT=8443\n")
        cls.rust = subprocess.Popen([str(BINARY)], cwd=ROOT, env=env)
        cls.addClassCleanup(stop, cls.rust)
        for _ in range(80):
            try:
                if cls.request("GET", "/api/health")[0] == 200:
                    return
            except OSError:
                time.sleep(.15)
        raise RuntimeError("Server startup failed")

    def send(self, name, content, token="token-phone", **extra):
        headers = {"X-Photo-Name": name, "X-Photo-Taken": str(TAKEN), "Content-Type": "application/octet-stream", **extra}
        if token:
            headers["Authorization"] = f"Bearer {token}"
        code, body, _ = self.request("POST", "/api/system/photos", content, headers)
        return code, body

    def test_only_paired_phones(self):
        for token in (None, "wrong", "token-revoked"):
            self.assertEqual(self.send("a.jpg", b"x", token)[0], 401)
            headers = {"Authorization": f"Bearer {token}"} if token else {}
            self.assertEqual(self.request("GET", "/api/system/photos", headers=headers)[0], 401)
        code, body, _ = self.request("GET", "/api/system/photos", headers={"Authorization": "Bearer token-phone"})
        self.assertEqual((code, body["enabled"]), (200, True))
        self.assertEqual(body["addresses"], ["https://192.0.2.10:8443", "https://100.64.0.9:8443"])

    def test_photos_reach_the_library_once(self):
        first, second = os.urandom(3 * 1024 * 1024), os.urandom(3 * 1024 * 1024)
        self.assertEqual(self.send("20261223_%C8%99.jpg", first), (201, {"saved": True, "name": "20261223_ș.jpg"}))
        self.assertEqual(self.send("20261223_%C8%99.jpg", first), (200, {"saved": False}))
        self.assertEqual(self.send("20261223_%C8%99.jpg", second), (201, {"saved": True, "name": "20261223_ș (2).jpg"}))
        self.assertEqual(self.send("20261223_%C8%99.jpg", second), (200, {"saved": False}))
        stored = self.library / "20261223_ș.jpg"
        self.assertEqual(stored.read_bytes(), first)
        self.assertEqual(int(stored.stat().st_mtime * 1000), TAKEN)
        code, body, headers = self.request("POST", "/api/auth/login", {"username": "test-admin", "password": "test-password-123"})
        self.assertEqual(code, 200)
        listed = self.request("GET", "/api/media", headers={"Cookie": headers["Set-Cookie"].split(";")[0]})[1]
        self.assertEqual({f["name"] for f in listed["files"] if f["media_type"] == "image"}, {"20261223_ș.jpg", "20261223_ș (2).jpg"})

    def test_bad_requests_leave_nothing_behind(self):
        before = set(self.library.iterdir()) if self.library.is_dir() else set()
        for name, content, expected in (("..%2F..%2Fx.jpg", b"x", 400), ("", b"x", 400), ("a.svg", b"<svg/>", 415),
                                        ("a.mp4", b"x", 415), ("a.jpg", b"", 400)):
            self.assertEqual(self.send(name, content)[0], expected, name)
        # The connection breaks in the middle of a photo.
        with socket.create_connection(("127.0.0.1", self.port)) as raw:
            raw.sendall(b"POST /api/system/photos HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer token-phone\r\n"
                        b"X-Photo-Name: half.jpg\r\nContent-Length: 1000000\r\n\r\n" + b"y" * 5000)
            time.sleep(.5)
        until = time.time() + 10
        while time.time() < until and list(self.temporary.iterdir()):
            time.sleep(.1)
        self.assertEqual(list(self.temporary.iterdir()), [], "nothing from now or from before the restart")
        after = set(self.library.iterdir()) if self.library.is_dir() else set()
        self.assertFalse(any("half" in p.name or p.name.startswith("a.") for p in after - before))
        connection = http.client.HTTPConnection("127.0.0.1", self.port, timeout=10)
        connection.putrequest("POST", "/api/system/photos")
        for key, value in (("Authorization", "Bearer token-phone"), ("X-Photo-Name", "big.jpg"), ("Content-Length", str(300 * 1024 * 1024))):
            connection.putheader(key, value)
        connection.endheaders()
        self.assertEqual(connection.getresponse().status, 413)
        connection.close()


if __name__ == "__main__":
    unittest.main()
