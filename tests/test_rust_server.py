"""Exercise the actual Rust server and the compatibility API in a disposable HOME."""
from contextlib import closing
from datetime import datetime, timedelta, timezone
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

ROOT = Path(__file__).resolve().parents[1]
BINARY = Path(os.environ.get("CLOUD_TEST_RUST", ROOT / "server/target/release/cloud-server"))


def port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def stop(process):
    if process.poll() is None:
        process.terminate()
        try:
            process.wait(6)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()


@unittest.skipUnless(BINARY.is_file(), "Build the Rust release first")
class ServerTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        home = tempfile.TemporaryDirectory()
        cls.addClassCleanup(home.cleanup)
        cls.data = Path(home.name) / "cloud-in-buzunar-data"
        cls.port = port()
        api = port()
        while api == cls.port:
            api = port()
        env = dict(os.environ, HOME=home.name, USERPROFILE=home.name,
                   CLOUD_DATA_DIR=str(cls.data), CLOUD_RUST_PORT=str(cls.port),
                   CLOUD_API_PORT=str(api))
        subprocess.run([sys.executable, "-c",
                        "from app.main import app; from app.database import create_user; "
                        "create_user('test-admin','test-password-123','admin')"],
                       cwd=ROOT, env=env, check=True)
        cls.api = subprocess.Popen([sys.executable, "-m", "gunicorn", "-b",
                                    f"127.0.0.1:{api}", "app.main:app"], cwd=ROOT, env=env)
        cls.addClassCleanup(stop, cls.api)
        cls.rust = subprocess.Popen([str(BINARY)], cwd=ROOT, env=env)
        cls.addClassCleanup(stop, cls.rust)
        for _ in range(80):
            try:
                if cls.request("GET", "/api/health")[0] == 200:
                    return
            except OSError:
                pass
            time.sleep(.15)
        raise RuntimeError("Server startup failed")

    @classmethod
    def request(cls, method, path, body=None, headers=None):
        con = http.client.HTTPConnection("127.0.0.1", cls.port, timeout=8)
        try:
            headers = dict(headers or {})
            if isinstance(body, dict):
                headers["Content-Type"] = "application/json"
                body = json.dumps(body).encode()
            con.request(method, path, body, headers)
            res = con.getresponse()
            raw = res.read()
            if "application/json" in res.getheader("Content-Type", ""):
                raw = json.loads(raw)
            return res.status, raw, res.headers
        finally:
            con.close()

    def login(self):
        code, _, headers = self.request("POST", "/api/auth/login",
                                        {"username": "test-admin", "password": "test-password-123"})
        self.assertEqual(code, 200)
        return {"Cookie": headers["Set-Cookie"].split(";")[0]}

    def pair(self):
        result = self.request("POST", "/api/monitor/devices/pairing-code", {}, self.login())
        self.assertEqual(result[0], 201)
        code, body, _ = self.request("POST", "/api/monitor/devices/pair",
                                     {"code": result[1]["code"], "device_name": "simulator"})
        self.assertEqual(code, 201)
        return {"Authorization": "Bearer " + body["token"]}, body["device"]["id"]

    def test_pages_and_health(self):
        self.assertEqual(self.request("GET", "/api/health")[1]["runtime"], "rust")
        cookie = self.login()
        for path in ["/", "/monitor", "/monitor/source", "/media", "/downloads", "/ai", "/watchers", "/status", "/messages"]:
            # Fără sesiune: doar formularul neutru de login, fără fișiere statice.
            status, html, _ = self.request("GET", path)
            self.assertEqual(status, 200)
            self.assertIn(b"<title>Sign in</title>", html)
            self.assertNotIn(b"/static/", html)
        for path in ["/", "/monitor", "/monitor/source", "/media", "/downloads", "/ai", "/watchers"]:
            status, html, _ = self.request("GET", path, headers=cookie)
            self.assertEqual(status, 200)
            self.assertNotIn(b"{{", html)
            self.assertIn(b"/static/", html)
        self.assertEqual(self.request("GET", "/static/js/monitor.js?v=14")[0], 404)
        self.assertEqual(self.request("GET", "/static/js/monitor.js?v=14", headers=cookie)[0], 200)
        self.assertNotEqual(self.request("GET", "/static/%2e%2e/database.py", headers=cookie)[0], 200)
        self.assertEqual(self.request("GET", "/api/auth/me")[0], 401)

    def test_session_and_stream(self):
        cookie = self.login()
        self.assertEqual(self.request("GET", "/api/auth/me", headers=cookie)[0], 200)
        root = self.data / "uploads/1"
        root.mkdir(parents=True, exist_ok=True)
        (root / "long file.txt").write_bytes(b"0123456789" * 32768)
        path = "/api/files/long%20file.txt"
        self.assertEqual(self.request("GET", path)[0], 401)
        code, content, headers = self.request("GET", path, headers={**cookie,"Range": "bytes=17-23"})
        self.assertEqual((code, content), (206, b"7890123"))
        self.assertEqual(headers["Content-Range"], "bytes 17-23/327680")
        self.assertEqual(len(self.request("GET", path, headers=cookie)[1]), 327680)
        payload = [b'--part\r\nContent-Disposition: form-data; name="file"; filename="new.txt"\r\n',
                   b'Content-Type: text/plain\r\n\r\n', b'z' * 65536, b'\r\n--part--\r\n']
        code, res, _ = self.request("POST", "/api/files", iter(payload),
                                    {**cookie, "Content-Type":"multipart/form-data; boundary=part"})
        self.assertEqual(code, 201, res)
        self.assertEqual((root / "new.txt").read_bytes(), b'z' * 65536)

    def test_device_contract(self):
        headers, device = self.pair()
        source = "native-test-1234567890"
        payload = {"source_id":source, "camera_facing":"user", "speaker_supported":True}
        url = "/api/monitor/source/"
        self.assertEqual(self.request("POST", url+"arm", payload, {"Authorization":"Bearer invalid"})[0],401)
        self.assertEqual(self.request("POST", url+"arm", payload, headers)[0],201)
        poll = {"source_id":source, "actual_state":"armed","recording_mode":"off"}
        self.assertEqual(self.request("POST",url+"poll",poll,headers)[1]["desired_state"],"armed")
        self.assertEqual(self.request("POST",url+"poll",{**poll,"actual_state":"invalid"},headers)[0],400)
        session = {"session_id":"test-session-1234567890"}
        base = "/api/monitor/"
        self.assertEqual(self.request("POST",base+"offer",{**session,"offer":{"type":"offer","sdp":"test"}},headers)[0],201)
        self.assertTrue(self.request("POST",base+"heartbeat",session,headers)[1]["active"])
        self.assertTrue(self.request("GET",base+"answer?session_id="+session["session_id"],headers=headers)[1]["active"])
        self.assertTrue(self.request("DELETE",base+"session/"+session["session_id"],headers=headers)[1]["stopped"])
        self.assertTrue(self.request("DELETE",url+source,headers=headers)[1]["disarmed"])
        self.assertEqual(self.request("POST",url+"poll",poll,headers)[0],404)
        with sqlite3.connect(self.data/"cloud-in-buzunar.sqlite3") as db:
            db.execute("UPDATE monitor_devices SET revoked_at='revoked' WHERE id=?",(device,))
        self.assertEqual(self.request("POST",url+"arm",payload,headers)[0],401)

    def test_unwatched_live_returns_to_recording(self):
        device, admin = self.pair()[0], self.login()

        def send(method, path, body, headers):
            status, reply, _ = self.request(method, path, body, headers)
            self.assertIn(status, (200, 201), reply)
            return reply

        source = "unwatched-live-test-source"
        session = "unwatched-live-test-session"
        offer = {"session_id": session, "offer": {"type": "offer", "sdp": "v=0\r\n"}}
        poll = {"source_id": source, "actual_state": "live"}
        old = (datetime.now(timezone.utc) - timedelta(seconds=31)).isoformat()

        def age_session():
            with closing(sqlite3.connect(self.data / "cloud-in-buzunar.sqlite3")) as db, db:
                db.execute("UPDATE monitor_sessions SET created_at = ?", (old,))

        send("POST", "/api/monitor/source/arm", {"source_id": source, "camera_facing": "user"}, device)
        send("POST", "/api/monitor/recordings/control",
             {"mode": "video", "camera_facing": "user", "retention_hours": 24}, admin)
        send("POST", "/api/monitor/control", {"state": "live"}, admin)
        send("POST", "/api/monitor/offer", offer, device)
        self.assertEqual(send("POST", "/api/monitor/source/poll", poll, device)["desired_state"], "live")

        # Un browser conectat ține transmisia pornită oricât de veche ar fi.
        send("POST", "/api/monitor/answer",
             {"session_id": session, "answer": {"type": "answer", "sdp": "v=0\r\n"}}, admin)
        age_session()
        self.assertEqual(send("POST", "/api/monitor/source/poll", poll, device)["desired_state"], "live")

        # Fără browser, telefonul primește înapoi comanda de înregistrare.
        send("POST", "/api/monitor/offer", offer, device)
        age_session()
        reply = send("POST", "/api/monitor/source/poll", poll, device)
        self.assertEqual((reply["desired_state"], reply["recording_mode"]), ("armed", "video"))
        self.assertFalse(send("POST", "/api/monitor/heartbeat", {"session_id": session}, device)["active"])

    def test_alert_isolation(self):
        first, _ = self.pair()
        second, _ = self.pair()
        url = "/api/system/alerts/"
        event = self.request("POST",url+"device-event",{"type":"movement","score":1},first)[1]["id"]
        self.assertEqual(self.request("GET",url+"feed?limit=101",headers=first)[0],400)
        for ids, code in [([event, False],400), ([event,event],200)]:
            status, payload, _ = self.request("POST",url+"feed/ack",{"event_ids":ids},first)
            self.assertEqual(status,code)
            if code == 200:
                self.assertEqual(payload["acknowledged"],1)
        self.assertEqual(self.request("GET",url+"feed",headers=first)[1]["alerts"],[])
        self.assertEqual(self.request("GET",url+"feed",headers=second)[1]["next_after_id"],event)

    def test_z_compatibility_failure(self):
        stop(self.api)
        self.assertEqual(self.request("GET","/api/health")[0],503)
        self.assertEqual(self.request("GET","/api/live")[0],200)
        self.assertEqual(self.request("GET","/monitor")[0],200)
