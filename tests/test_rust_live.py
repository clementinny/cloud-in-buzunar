"""The live stream of the Status page, media thumbnails and the alert feed of a new phone."""
from datetime import datetime, timedelta, timezone
import http.client
import json
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time
import unittest

from tests import test_rust_server
from tests.test_rust_server import BINARY, ROOT, port, stop


@unittest.skipUnless(BINARY.is_file(), "Build the Rust release first")
class LiveTests(unittest.TestCase):
    request = classmethod(test_rust_server.ServerTests.request.__func__)

    @classmethod
    def setUpClass(cls):
        home = tempfile.TemporaryDirectory()
        cls.addClassCleanup(home.cleanup)
        cls.data = Path(home.name) / "cloud-in-buzunar-data"
        cls.port = port()
        env = dict(os.environ, HOME=home.name, CLOUD_DATA_DIR=str(cls.data), CLOUD_RUST_PORT=str(cls.port),
                   CLOUD_RUST_STANDALONE="true", CLOUD_RUST_AGENT="false", CLOUD_HONEYPOT="false",
                   CLOUD_EARTHQUAKES="false")
        subprocess.run([sys.executable, "-c",
                        "from app.main import app; from app.database import create_user; "
                        "create_user('test-admin','test-password-123','admin'); "
                        "create_user('test-member','test-password-123','user')"], cwd=ROOT, env=env, check=True)
        cls.server = subprocess.Popen([BINARY], cwd=ROOT, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        cls.addClassCleanup(lambda: stop(cls.server))
        for _ in range(100):
            try:
                if cls.call("GET", "/api/live")[0] == 200:
                    break
            except OSError:
                time.sleep(0.1)
        cls.admin, cls.member = (cls.login(name) for name in ("test-admin", "test-member"))

    @classmethod
    def call(cls, method, path, body=None, headers=None):
        connection = http.client.HTTPConnection("127.0.0.1", cls.port, timeout=40)
        try:
            connection.request(method, path, body, headers or {})
            response = connection.getresponse()
            return response.status, response.read(), response.headers
        finally:
            connection.close()

    @classmethod
    def login(cls, name):
        status, _, headers = cls.call("POST", "/api/auth/login",
                                      json.dumps({"username": name, "password": "test-password-123"}),
                                      {"Content-Type": "application/json"})
        assert status == 200, status
        return {"Cookie": headers["Set-Cookie"].split(";")[0]}

    def stream(self, headers=None):
        connection = http.client.HTTPConnection("127.0.0.1", self.port, timeout=20)
        connection.request("GET", "/api/system/live", headers=headers or self.admin)
        response = connection.getresponse()
        self.addCleanup(connection.close)
        return response

    @staticmethod
    def until(response, name, seconds=30):
        end, kind = time.time() + seconds, None
        while time.time() < end:
            line = response.readline().decode().rstrip("\n")
            if line.startswith("event: "):
                kind = line[7:]
            elif line.startswith("data: ") and kind == name:
                return json.loads(line[6:])
        raise AssertionError(f"no {name} event")

    def database(self):
        db = sqlite3.connect(self.data / "cloud-in-buzunar.sqlite3", timeout=10)
        self.addCleanup(db.close)
        return db

    def alert(self, key, at):
        with self.database() as db:
            return db.execute("INSERT INTO system_alert_events(alert_key,category,severity,title,message,event_type,created_at)"
                              " VALUES(?,'device','warning','Test','Test','triggered',?)", (key, at.isoformat())).lastrowid

    def test_only_administrators_see_the_stream(self):
        self.assertEqual(self.call("GET", "/api/system/live")[0], 401)
        self.assertEqual(self.call("GET", "/api/system/live", headers=self.member)[0], 403)

    def test_stream_sends_readings_services_and_new_alerts(self):
        first = self.stream()
        self.assertEqual(first.status, 200)
        self.assertTrue(first.headers["Content-Type"].startswith("text/event-stream"))
        self.assertIn("no-transform", first.headers["Cache-Control"])
        self.assertIsInstance(self.until(first, "history"), list)
        reading = self.until(first, "vitals")
        self.assertGreater(reading["ram"]["total"], reading["ram"]["used"])
        self.assertTrue({"cpu", "cores", "net", "heat", "battery", "disk", "uptime", "at"} <= reading.keys())
        self.assertIn("services", self.until(first, "status"))
        # The second page shares the sampler and starts with what is already known.
        second = self.stream()
        self.assertGreaterEqual(len(self.until(second, "history")), 1)
        self.assertIn("overall", self.until(second, "status", 5))
        identity = self.alert("test:live", datetime.now(timezone.utc))
        self.assertEqual(self.until(first, "alert", 10)["id"], identity)
        self.assertEqual(self.until(second, "alert", 10)["id"], identity)

    def test_messages_work_on_a_new_installation(self):
        status, body, _ = self.call("GET", "/api/messages/contacts", headers=self.member)
        self.assertEqual(status, 200, body)

    def test_a_new_phone_does_not_receive_old_alerts(self):
        now = datetime.now(timezone.utc)
        old = self.alert("test:old", now - timedelta(days=2))
        status, body, _ = self.call("POST", "/api/monitor/devices/pairing-code", headers=self.admin)
        self.assertEqual(status, 201, body)
        status, body, _ = self.call("POST", "/api/monitor/devices/pair",
                                    json.dumps({"code": json.loads(body)["code"], "device_name": "Test phone"}),
                                    {"Content-Type": "application/json"})
        self.assertEqual(status, 201, body)
        phone = {"Authorization": "Bearer " + json.loads(body)["token"]}
        fresh = self.alert("test:fresh", datetime.now(timezone.utc))
        seen = [a["id"] for a in json.loads(self.call("GET", "/api/system/alerts/feed?limit=100", headers=phone)[1])["alerts"]]
        self.assertIn(fresh, seen)
        self.assertNotIn(old, seen)

    @unittest.skipUnless(shutil.which("ffmpeg"), "ffmpeg is missing")
    def test_thumbnails(self):
        with self.database() as db:
            owner, = db.execute("SELECT id FROM users WHERE username='test-member'").fetchone()
        library = self.data / "media" / str(owner)
        library.mkdir(parents=True, exist_ok=True)

        def make(name, *arguments):
            subprocess.run(["ffmpeg", "-v", "error", "-y", "-f", "lavfi", "-i", *arguments, str(library / name)], check=True)

        make("photo.jpg", "testsrc2=s=4000x3000:d=1", "-frames:v", "1", "-q:v", "2")
        photo = (library / "photo.jpg").read_bytes()
        (library / "photo.jpg").rename(library / "large %d.jpg")
        # The way phones store a portrait photo: turned, with a note that says so (EXIF orientation 6).
        exif = b"Exif\0\0MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0"
        (library / "turned.jpg").write_bytes(photo[:2] + b"\xff\xe1" + (len(exif) + 2).to_bytes(2, "big") + exif + photo[2:])
        make("small.png", "testsrc2=s=120x90:d=1", "-frames:v", "1")
        make("clip.mp4", "testsrc2=s=640x360:d=0.5:r=10", "-pix_fmt", "yuv420p")
        (library / "broken.jpg").write_bytes(b"not a picture")
        (library / "list.jpg").write_text(f"#EXTM3U\n#EXTINF:1,\nfile://{library}/clip.mp4\n#EXT-X-ENDLIST\n")
        path = "/api/media-thumbnails/"

        def size(content):
            (library.parent / "check.jpg").write_bytes(content)
            return subprocess.run(["ffprobe", "-v", "error", "-show_entries", "stream=width,height", "-of", "csv=p=0",
                                   str(library.parent / "check.jpg")], capture_output=True, text=True, check=True).stdout.strip()

        for name, expected in (("large%20%25d.jpg", "640,480"), ("turned.jpg", "480,640"), ("small.png", "120,90"), ("clip.mp4", "640,360")):
            status, content, headers = self.call("GET", path + name, headers=self.member)
            self.assertEqual((status, headers["Content-Type"]), (200, "image/jpeg"), name)
            self.assertEqual(size(content), expected, name)
            self.assertIn("private", headers["Cache-Control"])
            again = self.call("GET", path + name, headers=self.member)
            self.assertEqual(again[1], content)
        for name in ("broken.jpg", "list.jpg", "missing.jpg", "..%2F..%2Fsecret_key"):
            self.assertIn(self.call("GET", path + name, headers=self.member)[0], (400, 404), name)
        self.assertEqual(self.call("GET", path + "small.png")[0], 401)
        self.assertEqual(self.call("GET", path + f"small.png?owner_id={owner}", headers=self.admin)[0], 200)
        self.assertEqual(self.call("GET", path + "small.png?owner_id=1", headers=self.member)[0], 403)
        cache = self.data / "cache" / "thumbnails"
        before = len(list(cache.iterdir()))
        self.assertEqual(self.call("DELETE", "/api/media/small.png", headers=self.member)[0], 200)
        self.assertEqual(len(list(cache.iterdir())), before - 1)

    def test_zz_an_open_page_does_not_delay_stopping(self):
        self.until(self.stream(), "history")
        # A film paused in the browser: the rest of the answer is never read.
        film = self.data / "media" / "2" / "paused.mp4"
        film.parent.mkdir(parents=True, exist_ok=True)
        with film.open("wb") as file:
            file.truncate(80_000_000)
        paused = http.client.HTTPConnection("127.0.0.1", self.port, timeout=20)
        self.addCleanup(paused.close)
        paused.request("GET", "/api/media/paused.mp4", headers=self.member)
        response = paused.getresponse()
        self.assertEqual((response.status, len(response.read(1000))), (200, 1000))
        started = time.time()
        self.server.terminate()
        self.server.wait(timeout=15)
        self.assertLess(time.time() - started, 4)


if __name__ == "__main__":
    unittest.main()
