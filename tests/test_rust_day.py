"""Everything that happened in one day, on the real Rust server."""
from datetime import datetime, timedelta, timezone
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import time
import unittest

from tests import test_rust_server
from tests.test_rust_server import BINARY, ROOT, port, stop

MIDNIGHT = datetime(2026, 12, 23, 22, tzinfo=timezone.utc)  # 24 December in Romania
FROM = int(MIDNIGHT.timestamp())
TO = FROM + 86400


def at(hours):
    return (MIDNIGHT + timedelta(hours=hours)).isoformat()


@unittest.skipUnless(BINARY.is_file(), "Build the Rust release first")
class DayTests(unittest.TestCase):
    request = classmethod(test_rust_server.ServerTests.request.__func__)

    @classmethod
    def setUpClass(cls):
        home = tempfile.TemporaryDirectory()
        cls.addClassCleanup(home.cleanup)
        cls.data = Path(home.name) / "cloud-in-buzunar-data"
        cls.port = port()
        env = dict(os.environ, HOME=home.name, TZ="UTC", CLOUD_DATA_DIR=str(cls.data), CLOUD_RUST_PORT=str(cls.port),
                   CLOUD_RUST_STANDALONE="true", CLOUD_RUST_AGENT="false", CLOUD_HONEYPOT="false")
        subprocess.run([sys.executable, "-c",
                        "from app.main import app; from app.database import create_user; "
                        "create_user('test-admin','test-password-123','admin'); "
                        "create_user('test-member','test-password-123','user')"], cwd=ROOT, env=env, check=True)
        library = cls.data / "media/1"
        library.mkdir(parents=True)
        for name, modified in (("plain.png", FROM + 3600), ("other day.png", FROM - 3600), ("song.mp3", FROM + 3600), ("IMG-20261224-WA0001.jpg", FROM + 3600)):
            (library / name).write_bytes(b"x")
            os.utime(library / name, (modified, modified))
        cls.rust = subprocess.Popen([str(BINARY)], cwd=ROOT, env=env)
        cls.addClassCleanup(stop, cls.rust)
        for _ in range(80):
            try:
                if cls.request("GET", "/api/health")[0] == 200:
                    break
            except OSError:
                time.sleep(.15)
        else:
            raise RuntimeError("Server startup failed")

    def cookie(self, name="test-admin"):
        _, _, headers = self.request("POST", "/api/auth/login", {"username": name, "password": "test-password-123"})
        return {"Cookie": headers["Set-Cookie"].split(";")[0]}

    def database(self):
        return sqlite3.connect(self.data / "cloud-in-buzunar.sqlite3", timeout=10)

    def test_who_may_ask_and_for_what(self):
        path = f"/api/day?from={FROM}&to={TO}"
        self.assertEqual(self.request("GET", path)[0], 401)
        self.assertEqual(self.request("GET", path, headers=self.cookie("test-member"))[0], 403)
        self.assertIn(b"<title>Sign in</title>", self.request("GET", "/day")[1])
        cookie = self.cookie()
        self.assertIn(b"day-track", self.request("GET", "/day", headers=cookie)[1])
        for bad in ("", f"?from={FROM}", f"?from={TO}&to={FROM}", f"?from={FROM}&to={FROM + 200_000}", "?from=a&to=b", "?from=-5&to=5"):
            self.assertEqual(self.request("GET", "/api/day" + bad, headers=cookie)[0], 400, bad)

    def test_the_day(self):
        cookie = self.cookie()
        ask = lambda: self.request("GET", f"/api/day?from={FROM}&to={TO}", headers=cookie)[1]
        # Without the speech tools there is no table of transcripts.
        with self.database() as db:
            db.execute("DROP TABLE IF EXISTS monitor_transcripts")
            for number, mode, start, end in ((1, "video", -.1, .05), (2, "audio", 14, 14.1), (3, "video", -2, -1), (4, "video", 24, 25)):
                db.execute("INSERT INTO monitor_recordings(id,user_id,mode,camera_facing,file_name,started_at,ended_at,size_bytes,created_at)"
                           " VALUES(?,1,?,?,?,?,?,5,'x')", (number, mode, "user" if mode == "video" else None, f"{number}.mp4", at(start), at(end)))
        day = ask()
        self.assertEqual([(r["id"], r["mode"], r["start"], r["voices"]) for r in day["recordings"]],
                         [(1, "video", FROM - 360, []), (2, "audio", FROM + 14 * 3600, [])])
        self.assertEqual(day["first"], FROM - 7200)

        with self.database() as db:
            db.execute("CREATE TABLE monitor_transcripts (recording_id INTEGER PRIMARY KEY, status TEXT, voices_json TEXT, updated_at TEXT)")
            db.execute("INSERT INTO monitor_transcripts VALUES(2,'complete',?,'x')", (json.dumps([{"start": 1.5, "end": 3, "text": "Salut"}, {"start": 9, "end": 10}]),))
            for number, (key, category, kind, hour) in enumerate((
                    ("device:7:screen", "device", "triggered", 10), ("device:7:movement", "device", "triggered", 11), ("charger:unplugged", "charger", "resolved", 12),
                    ("monitor:voice", "voice", "triggered", 13), ("test", "server", "test", 13), ("earthquake:x", "earthquake", "triggered", 30)), 101):
                db.execute("INSERT INTO system_alert_events(id,alert_key,category,severity,title,message,event_type,created_at) VALUES(?,?,?,'info','T','M',?,?)",
                           (number, key, category, kind, at(hour)))
        pictures = self.data / "screen-photos"
        pictures.mkdir(exist_ok=True)
        (pictures / "101.jpg").write_bytes(b"\xff\xd8\xff")
        day = ask()
        self.assertEqual(day["recordings"][1]["voices"], [{"start": 1.5, "end": 3.0, "text": "Salut"}, {"start": 9.0, "end": 10.0, "text": None}])
        self.assertEqual([(a["id"], a["type"], a["touched"], a["photo"], a["at"]) for a in day["alerts"]],
                         [(101, "triggered", True, True, FROM + 36000), (102, "triggered", True, False, FROM + 39600), (103, "resolved", False, False, FROM + 43200)])
        # A photo known only by its day has no place on the bar; another day's is not here.
        self.assertEqual([(p["path"], p["at"], p["film"]) for p in day["photos"]], [("plain.png", FROM + 3600, False)])
        empty = self.request("GET", f"/api/day?from={FROM - 900_000}&to={FROM - 850_000}", headers=cookie)[1]
        self.assertEqual((empty["recordings"], empty["alerts"], empty["photos"]), ([], [], []))


if __name__ == "__main__":
    unittest.main()
