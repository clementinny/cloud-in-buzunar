"""Voices and their text on the real Rust server, with stand-ins for whisper.cpp and FFmpeg."""
from datetime import datetime, timedelta, timezone
import http.client
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import time
import unittest

from tests.test_rust_server import BINARY, ROOT, port, stop

# The sound is silent; the stand-ins answer from the recording's own content, copied by "FFmpeg".
FFMPEG = r"""#!/usr/bin/env python3
import sys, struct
source, target = sys.argv[sys.argv.index("-i") + 1], sys.argv[-1]
kind = open(source, "rb").read()
if kind == b"broken":
    sys.exit(1)
size = 16000 * 2 * 30
with open(target, "wb") as out:
    out.write(b"RIFF" + struct.pack("<I", 36 + size) + b"WAVEfmt " + struct.pack("<IHHIIHH", 16, 1, 1, 16000, 32000, 2, 16)
              + b"data" + struct.pack("<I", size) + kind.ljust(size, b"\0"))
"""
VAD = r"""#!/usr/bin/env python3
import sys
kind = open(sys.argv[sys.argv.index("-f") + 1], "rb").read()[44:60].rstrip(b"\0")
if kind == b"noise":
    print("Speech segment 0: start = 800.00, end = 848.00")
elif kind == b"voices":
    print("Speech segment 0: start = 200.00, end = 450.00")
    print("Speech segment 1: start = 480.00, end = 600.00")
    print("Speech segment 2: start = 1500.00, end = 1800.00")
    print("Speech segment 3: start = 2500.00, end = 2650.00")
"""
WHISPER = r"""#!/usr/bin/env python3
import json, os, sys
arguments = sys.argv[1:]
language = arguments[arguments.index("-l") + 1]
answers = {"ro": {"0": ("Bună ziua!", .9), "1": ("ceva stricat", .2), "2": ("mormăit", .1)},
           "en": {"1": ("Did you lock the door?", .8), "2": ("mumble", .1)}}
for clip in [v for f, v in zip(arguments, arguments[1:]) if f == "-f"]:
    text, sure = answers[language][os.path.basename(clip)[:-4]]
    with open(clip + ".json", "w") as out:
        json.dump({"transcription": [{"text": " " + text, "tokens": [{"text": "[_BEG_]", "p": 1}, {"text": text, "p": sure}]}]}, out)
"""


@unittest.skipUnless(BINARY.is_file(), "Build the Rust release first")
class SpeechTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        home = tempfile.TemporaryDirectory()
        cls.addClassCleanup(home.cleanup)
        cls.data = Path(home.name) / "cloud-in-buzunar-data"
        cls.port = port()
        programs, tools = Path(home.name) / "bin", cls.data / "models/speech"
        cls.env = dict(os.environ, HOME=home.name, CLOUD_DATA_DIR=str(cls.data), CLOUD_RUST_PORT=str(cls.port),
                       CLOUD_RUST_STANDALONE="true", CLOUD_RUST_AGENT="false", CLOUD_HONEYPOT="false", CLOUD_TEST_IGNORE_HEAT="1",
                       CLOUD_RUST_LLAMA_PORT=str(port()), PATH=f"{programs}{os.pathsep}{os.environ['PATH']}")
        subprocess.run([sys.executable, "-c",
                        "from app.main import app; from app.database import create_user; "
                        "create_user('test-admin','test-password-123','admin'); "
                        "create_user('test-member','test-password-123','user')"], cwd=ROOT, env=cls.env, check=True)
        for path, text in ((programs / "ffmpeg", FFMPEG), (tools / "whisper-vad", VAD), (tools / "whisper-cli", WHISPER),
                           (tools / "vad.bin", ""), (tools / "small.bin", "")):
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text.replace("/usr/bin/env python3", sys.executable))
            path.chmod(0o755)
        folder = cls.data / "monitor-recordings"
        folder.mkdir(exist_ok=True)
        now = datetime.now(timezone.utc)
        cls.start = {"voices": now - timedelta(minutes=6), "second": now - timedelta(minutes=5), "noise": now - timedelta(minutes=4),
                     "broken": now - timedelta(minutes=3), "early": now - timedelta(hours=5)}
        with cls.database() as db:
            for name, start in cls.start.items():
                (folder / f"{name}.mp4").write_bytes({"second": b"voices", "early": b"voices"}.get(name, name.encode()))
                db.execute("INSERT INTO monitor_recordings (user_id,mode,camera_facing,file_name,started_at,ended_at,size_bytes,container,created_at) "
                           "SELECT id,'video','environment',?,?,?,6,'mp4',? FROM users WHERE username='test-admin'",
                           (f"{name}.mp4", start.isoformat(), (start + timedelta(seconds=30)).isoformat(), start.isoformat()))
        cls.rust = subprocess.Popen([str(BINARY)], cwd=ROOT, env=cls.env)
        cls.addClassCleanup(stop, cls.rust)
        for _ in range(100):
            try:
                cls.admin = cls.sign_in("test-admin")
                break
            except OSError:
                time.sleep(0.1)
        cls.member = cls.sign_in("test-member")

    @classmethod
    def database(cls):
        return sqlite3.connect(cls.data / "cloud-in-buzunar.sqlite3", timeout=10)

    @classmethod
    def request(cls, method, path, cookie="", body=None):
        connection = http.client.HTTPConnection("127.0.0.1", cls.port, timeout=30)
        headers = {"Content-Type": "application/json", **({"Cookie": cookie} if cookie else {})}
        connection.request(method, path, None if body is None else json.dumps(body), headers)
        reply = connection.getresponse()
        text = reply.read()
        connection.close()
        return reply, text

    @classmethod
    def sign_in(cls, name):
        reply, text = cls.request("POST", "/api/auth/login", body={"username": name, "password": "test-password-123"})
        assert reply.status == 200, text
        return reply.headers["Set-Cookie"].split(";")[0]

    def recordings(self):
        reply, text = self.request("GET", "/api/monitor/recordings", self.admin)
        self.assertEqual(reply.status, 200, text)
        by_start = {r["started_at"][:19]: r for r in json.loads(text)["recordings"]}
        return {name: by_start[start.isoformat()[:19]] for name, start in self.start.items()}

    def wait(self, ready):
        until = time.time() + 90
        while time.time() < until:
            found = self.recordings()
            if ready(found):
                return found
            time.sleep(0.5)
        self.fail(json.dumps(found, indent=1))

    def test_voices_text_and_alert(self):
        found = self.wait(lambda r: r["broken"]["speech_status"] == "failed"
                          and all(r[n].get("transcript_status") == "complete" for n in ("voices", "second", "early", "noise")))
        self.assertEqual(found["noise"]["voices"], [], "one short sound is not a voice")
        self.assertEqual(found["noise"]["speech_events"], [])
        self.assertNotIn("voices", found["broken"])
        expected = [{"start": 2.0, "end": 6.0, "text": "Bună ziua!"},
                    {"start": 15.0, "end": 18.0, "text": "Did you lock the door?"},
                    {"start": 25.0, "end": 26.5, "unclear": True}]
        for name in ("voices", "second", "early"):
            self.assertEqual(found[name]["voices"], expected)
            self.assertEqual(found[name]["speech_events"], [2, 4, 15, 25])

        with self.database() as db:
            alerts = db.execute("SELECT category, severity, title, message FROM system_alert_events "
                                "WHERE alert_key = 'monitor:voice'").fetchall()
        self.assertEqual(len(alerts), 1, "at most one an hour, none for old recordings")
        category, severity, title, message = alerts[0]
        self.assertEqual((category, severity), ("voice", "info"))
        self.assertRegex(title, r"^⟁ GRID PULSE // \d\d:\d\d$")
        self.assertEqual(message, "NODE A70 · 3× ECHO · Δ8s")

        self.assertEqual(self.request("GET", "/api/monitor/recordings", self.member)[0].status, 403)
        self.assertEqual(self.request("GET", "/api/monitor/recordings")[0].status, 401)
        self.assertEqual(list((self.data / "runtime").glob("speech-*")), [], "no sound is left behind")

        # A deleted recording takes its text with it.
        reply, text = self.request("DELETE", f"/api/monitor/recordings/{found['second']['id']}", self.admin)
        self.assertLess(reply.status, 300, text)
        reply, text = self.request("POST", f"/api/monitor/recordings/{found['voices']['id']}/speech/reanalyze", self.admin)
        self.assertLess(reply.status, 300, text)
        until = time.time() + 60
        while time.time() < until:
            with self.database() as db:
                left = dict(db.execute("SELECT recording_id, status FROM monitor_transcripts").fetchall())
            if found["second"]["id"] not in left and left.get(found["voices"]["id"]) == "complete":
                break
            time.sleep(0.5)
        self.assertNotIn(found["second"]["id"], left)
        self.assertEqual(left[found["voices"]["id"]], "complete")
        with self.database() as db:
            self.assertEqual(db.execute("SELECT COUNT(*) FROM system_alert_events WHERE alert_key = 'monitor:voice'").fetchone(), (1,))


if __name__ == "__main__":
    unittest.main()
