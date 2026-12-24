"""Questions about the server: exact lines at once, then the words of a stand-in for llama-server."""
from datetime import datetime, timedelta, timezone
import http.client
import json
import os
from pathlib import Path
import signal
import sqlite3
import subprocess
import sys
import tempfile
import time
import unittest

from tests import test_rust_server
from tests.test_rust_server import BINARY, ROOT, port, stop

# Streams the way llama.cpp does, and writes down what it was asked.
MODEL = f"""#!{sys.executable}
import json, os, sys, time
from http.server import BaseHTTPRequestHandler, HTTPServer
class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def do_GET(self):
        self.answer(b'{{"status":"ok"}}')
    def answer(self, body):
        self.send_response(200); self.send_header("Content-Length", str(len(body))); self.end_headers(); self.wfile.write(body)
    def do_POST(self):
        asked = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        with open(os.environ["FAKE_LLAMA_LOG"], "a") as log:
            log.write(json.dumps(asked) + "\\n")
        self.send_response(200); self.send_header("Transfer-Encoding", "chunked"); self.end_headers()
        events = [{{"choices": [{{"delta": {{"role": "assistant", "content": None}}}}]}}] + [{{"choices": [{{"delta": {{"content": w}}}}]}} for w in ("Azi ", "s-a v", "orbit \\u0219i r\\u00e2s.")]
        text = b"".join(b"data: " + json.dumps(e, ensure_ascii=False).encode() + b"\\n\\n" for e in events) + b"data: [DONE]\\n\\n"
        for at in range(0, len(text), 37):  # Cut anywhere, also inside a letter.
            piece = text[at:at + 37]
            self.wfile.write(b"%x\\r\\n" % len(piece) + piece + b"\\r\\n"); self.wfile.flush()
            time.sleep(.02 if "slow" not in asked["messages"][1]["content"] else .3)
        self.wfile.write(b"0\\r\\n\\r\\n")
    def log_message(self, *_): pass
HTTPServer(("127.0.0.1", int(sys.argv[sys.argv.index("--port") + 1])), Handler).serve_forever()
"""


@unittest.skipUnless(BINARY.is_file(), "Build the Rust release first")
class AskTests(unittest.TestCase):
    request = classmethod(test_rust_server.ServerTests.request.__func__)

    @classmethod
    def setUpClass(cls):
        home = tempfile.TemporaryDirectory()
        cls.addClassCleanup(home.cleanup)
        cls.data = Path(home.name) / "cloud-in-buzunar-data"
        cls.log = Path(home.name) / "asked.log"
        model = Path(home.name) / "llama-server"
        model.write_text(MODEL)
        model.chmod(0o755)
        cls.port, cls.llama = port(), port()
        env = dict(os.environ, HOME=home.name, TZ="UTC", CLOUD_DATA_DIR=str(cls.data), CLOUD_RUST_PORT=str(cls.port),
                   CLOUD_RUST_STANDALONE="true", CLOUD_RUST_AGENT="false", CLOUD_HONEYPOT="false",
                   CLOUD_RUST_LLAMA_PORT=str(cls.llama), CLOUD_RUST_LLAMA_SERVER=str(model), FAKE_LLAMA_LOG=str(cls.log))
        subprocess.run([sys.executable, "-c",
                        "from app.main import app; from app.database import create_user; "
                        "create_user('test-admin','test-password-123','admin'); "
                        "create_user('test-member','test-password-123','user')"], cwd=ROOT, env=env, check=True)
        (cls.data / "models").mkdir()
        (cls.data / "models/qwen2.5-1.5b-instruct-q4_k_m.gguf").write_bytes(b"x")
        noon = datetime.now(timezone.utc).replace(hour=0, minute=0, second=0, microsecond=0) - timedelta(hours=12)
        at = lambda minutes: (noon + timedelta(minutes=minutes)).isoformat()
        cls.yesterday = noon.strftime("%Y-%m-%d")
        with sqlite3.connect(cls.data / "cloud-in-buzunar.sqlite3") as db:
            db.execute("CREATE TABLE IF NOT EXISTS monitor_transcripts (recording_id INTEGER PRIMARY KEY, status TEXT, voices_json TEXT, updated_at TEXT)")
            db.execute("INSERT INTO monitor_recordings(id,user_id,mode,file_name,started_at,ended_at,size_bytes,created_at) VALUES(1,1,'audio','a.m4a',?,?,5,'x')", (at(0), at(90)))
            voices = [{"start": 60, "end": 65, "text": "Bună ziua."}, {"start": 90, "end": 95}, {"start": 3600, "end": 3605, "text": "Pachetul ajunge mâine la zece."}]
            db.execute("INSERT INTO monitor_transcripts VALUES(1,'complete',?,'x')", (json.dumps(voices),))
            for key, category, title, kind, minute in (
                    ("device:1:screen", "device", "S", "triggered", 65), ("device:1:movement", "device", "M", "triggered", 66), ("device:1:movement", "device", "M", "triggered", 70),
                    ("charger:unplugged", "charger", "C", "resolved", 80), ("service:aria2", "service", "A", "triggered", 81), ("earthquake:x", "earthquake", "Earthquake M 4.3: Romania", "triggered", 82)):
                db.execute("INSERT INTO system_alert_events(alert_key,category,severity,title,message,event_type,created_at) VALUES(?,?,'info',?,'',?,?)", (key, category, title, kind, at(minute)))
        cls.rust = subprocess.Popen([str(BINARY)], cwd=ROOT, env=env)
        cls.addClassCleanup(cls.stop_model)
        cls.addClassCleanup(stop, cls.rust)
        for _ in range(80):
            try:
                if cls.request("GET", "/api/health")[0] == 200:
                    break
            except OSError:
                time.sleep(.15)
        else:
            raise RuntimeError("Server startup failed")

    @classmethod
    def stop_model(cls):
        pid = cls.data / "ai/llama-server.pid"
        if pid.exists():
            try:
                os.kill(int(pid.read_text()), signal.SIGKILL)
            except ProcessLookupError:
                pass

    def cookie(self, name="test-admin"):
        _, _, headers = self.request("POST", "/api/auth/login", {"username": name, "password": "test-password-123"})
        return {"Cookie": headers["Set-Cookie"].split(";")[0]}

    def facts(self, message):
        code, answer, _ = self.request("POST", "/api/ai/facts", {"message": message}, self.cookie())
        self.assertEqual(code, 200, answer)
        return answer, [line["text"] for line in answer["lines"]]

    def test_who_may_ask(self):
        for path in ("/api/ai/facts", "/api/ai/ask"):
            self.assertEqual(self.request("POST", path, {"message": "azi"})[0], 401)
            self.assertEqual(self.request("POST", path, {"message": "azi"}, self.cookie("test-member"))[0], 403)
            for bad in ({}, {"message": " "}, {"message": 5}, {"message": "x" * 301}):
                self.assertEqual(self.request("POST", path, bad, self.cookie())[0], 400, bad)

    def test_facts(self):
        answer, lines = self.facts("Ce s-a întâmplat ieri?")
        self.assertEqual(answer["language"], "ro")
        self.assertEqual(lines, ["Înregistrat: 1,5 h.", "Voci: 2 conversații, între 12:01 și 13:00.", "12:01: „Bună ziua.”", "13:00: „Pachetul ajunge mâine la zece.”",
                                 "13:05: cineva a aprins ecranul telefonului", "13:06: telefonul a fost mișcat (×2)", "13:20: telefonul a fost pus la încărcat",
                                 "13:21: serviciul aria2 nu a răspuns", "13:22: Cutremur M 4.3: Romania"])
        self.assertEqual(answer["lines"][3]["link"], f"/day#{self.yesterday}T13:00")
        answer, lines = self.facts("Did anyone touch the phone yesterday?")
        self.assertEqual((answer["language"], lines[0], len(lines)), ("en", "13:05: someone turned on the phone screen", 3))
        self.assertEqual(self.facts("Ce s-a vorbit ieri dimineață?")[1], ["Nu s-a auzit nicio voce."])
        # Without a day, a word is looked for in everything that was said.
        answer, lines = self.facts("Când ajunge pachetul?")
        self.assertEqual((answer["title"], len(lines)), ("Spus pe înregistrări", 1))
        self.assertIn("Pachetul ajunge mâine la zece.", lines[0])
        answer, lines = self.facts("E totul ok cu serverul?")
        self.assertEqual(answer["title"], "Acum")
        self.assertTrue(lines[0].startswith("Serverul "), lines)
        self.assertTrue(any(line.startswith("Stocare ocupată") for line in lines), lines)

    def test_words(self):
        cookie = self.cookie()
        code, body, headers = self.request("POST", "/api/ai/ask", {"message": "Ce s-a întâmplat ieri?"}, cookie)
        self.assertEqual((code, body.decode(), headers["Content-Type"]), (200, "Azi s-a vorbit și râs.", "text/plain; charset=utf-8"))
        asked = json.loads(self.log.read_text().splitlines()[-1])
        system, question = asked["messages"]
        self.assertEqual((question["content"], asked["stream"]), ("Ce s-a întâmplat ieri?", True))
        self.assertIn("- 13:00: „Pachetul ajunge mâine la zece.”", system["content"])
        self.assertLess(len(system["content"]), 1300)
        with sqlite3.connect(self.data / "cloud-in-buzunar.sqlite3") as db:
            self.assertEqual(db.execute("SELECT count(*) FROM ai_messages").fetchone()[0], 0, "questions are not kept")

        # One at a time; a closed page frees the model.
        connection = http.client.HTTPConnection("127.0.0.1", self.port, timeout=8)
        connection.request("POST", "/api/ai/ask", json.dumps({"message": "slow, ieri"}), {**cookie, "Content-Type": "application/json"})
        response = connection.getresponse()
        self.assertEqual(response.status, 200)
        self.assertEqual(self.request("POST", "/api/ai/ask", {"message": "ieri"}, cookie)[0], 429)
        response.close()
        connection.close()
        until = time.time() + 8
        while time.time() < until and self.request("POST", "/api/ai/ask", {"message": "ieri"}, cookie)[0] == 429:
            time.sleep(.2)
        self.assertEqual(self.request("POST", "/api/ai/ask", {"message": "ieri"}, cookie)[0], 200)


if __name__ == "__main__":
    unittest.main()
