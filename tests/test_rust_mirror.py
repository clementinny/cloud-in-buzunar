"""The phone's screen in the browser, on the real Rust server, with a stand-in for `su`."""
from datetime import datetime, timezone
import hashlib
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

from tests import test_rust_server
from tests.test_rust_server import BINARY, ROOT, port, stop

WHOLE = b"\0\0\0\1\x67\x42\x80\x2a\0\0\0\1\x68\xce\0\0\0\1\x65\x88\x11\x22"
NEXT = b"\0\0\0\1\x41\x9a\x33"

# Sends one whole picture and a small one for each command, and writes down what it was told.
SU = f"""#!{sys.executable}
import os, sys
log = open(os.environ["FAKE_SU_LOG"], "ab", buffering=0)
log.write(("start " + sys.argv[2] + "\\n").encode())
os.write(1, {WHOLE!r})
for line in sys.stdin.buffer:
    log.write(line)
    os.write(1, {NEXT!r})
log.write(b"end\\n")
"""


@unittest.skipUnless(BINARY.is_file(), "Build the Rust release first")
@unittest.skipIf(os.name == "nt", "The stand-in for su is a script")
class MirrorTests(unittest.TestCase):
    request = classmethod(test_rust_server.ServerTests.request.__func__)

    @classmethod
    def setUpClass(cls):
        home = tempfile.TemporaryDirectory()
        cls.addClassCleanup(home.cleanup)
        cls.data = Path(home.name) / "cloud-in-buzunar-data"
        cls.log = Path(home.name) / "su.log"
        su = Path(home.name) / "bin/su"
        su.parent.mkdir()
        su.write_text(SU)
        su.chmod(0o755)
        cls.port = port()
        env = dict(os.environ, HOME=home.name, CLOUD_DATA_DIR=str(cls.data), CLOUD_RUST_PORT=str(cls.port),
                   CLOUD_RUST_STANDALONE="true", CLOUD_RUST_AGENT="false", CLOUD_HONEYPOT="false")
        subprocess.run([sys.executable, "-c",
                        "from app.main import app; from app.database import create_user; "
                        "create_user('test-admin','test-password-123','admin'); "
                        "create_user('second-admin','test-password-123','admin'); "
                        "create_user('test-member','test-password-123','user')"], cwd=ROOT, env=env, check=True)
        now = datetime.now(timezone.utc).isoformat()
        with sqlite3.connect(cls.data / "cloud-in-buzunar.sqlite3") as db:
            db.execute("INSERT INTO monitor_devices(user_id,device_name,token_hash,created_at,last_seen_at) VALUES(1,'phone',?,?,?)",
                       (hashlib.sha256(b"token-phone").hexdigest(), now, now))
        env.update(PATH=f"{su.parent}{os.pathsep}{env['PATH']}", FAKE_SU_LOG=str(cls.log))
        cls.rust = subprocess.Popen([str(BINARY)], cwd=ROOT, env=env)
        cls.addClassCleanup(stop, cls.rust)
        for _ in range(80):
            try:
                if cls.request("GET", "/api/health")[0] == 200:
                    return
            except OSError:
                time.sleep(.15)
        raise RuntimeError("Server startup failed")

    def cookie(self, name="test-admin"):
        code, _, headers = self.request("POST", "/api/auth/login", {"username": name, "password": "test-password-123"})
        self.assertEqual(code, 200)
        return {"Cookie": headers["Set-Cookie"].split(";")[0]}

    def open(self, cookie):
        code, body, _ = self.request("POST", "/api/mirror/start", {"password": "test-password-123"}, cookie)
        self.assertEqual(code, 200, body)
        return {**cookie, "X-Mirror-Token": body["token"]}

    def watch(self, headers):
        connection = http.client.HTTPConnection("127.0.0.1", self.port, timeout=8)
        self.addCleanup(connection.close)
        connection.request("GET", "/api/mirror/stream", headers=headers)
        response = connection.getresponse()
        self.assertEqual(response.status, 200)
        return connection, response

    def frame(self, response):
        head = response.read(5)
        if len(head) < 5:
            return None
        return head[0], response.read(int.from_bytes(head[1:], "big"))

    def told(self, wanted):
        until = time.time() + 8
        while time.time() < until:
            lines = self.log.read_text().splitlines() if self.log.exists() else []
            if wanted(lines):
                return lines
            time.sleep(.05)
        self.fail(f"not told: {lines}")

    def test_only_administrators_with_their_password(self):
        self.assertIn(b"<title>Sign in</title>", self.request("GET", "/mirror")[1])
        self.assertIn(b"mirror-screen", self.request("GET", "/mirror", headers=self.cookie())[1])
        right = {"password": "test-password-123"}
        self.assertEqual(self.request("POST", "/api/mirror/start", right)[0], 401)
        self.assertEqual(self.request("POST", "/api/mirror/start", right, self.cookie("test-member"))[0], 403)
        second = self.cookie("second-admin")
        for path in ("stream", "input"):
            method = "GET" if path == "stream" else "POST"
            for extra in ({}, {"X-Mirror-Token": "0" * 64}):
                body = None if path == "stream" else {"commands": [["key", "home"]]}
                self.assertEqual(self.request(method, f"/api/mirror/{path}", body, {**second, **extra})[0], 403)
        self.assertEqual(self.request("POST", "/api/mirror/start", {}, second)[0], 400)
        for _ in range(5):
            self.assertEqual(self.request("POST", "/api/mirror/start", {"password": "wrong"}, second)[0], 403)
        self.assertEqual(self.request("POST", "/api/mirror/start", right, second)[0], 429)

    def test_picture_commands_and_end(self):
        cookie = self.cookie()
        headers = self.open(cookie)
        started = len(self.told(lambda _: True)) if self.log.exists() else 0
        send = lambda *commands: self.request("POST", "/api/mirror/input", {"commands": list(commands)}, headers)
        self.assertEqual(send(["key", "home"])[0], 409, "nobody is watching yet")

        connection, response = self.watch(headers)
        self.assertEqual(self.frame(response), (3, WHOLE))
        self.assertEqual(send(["touch", "down", 0, 10, 20], ["touch", "up", 0, 10, 20])[1], {"sent": 2})
        self.assertEqual(send(["text", "Bună"], ["key", "enter"])[0], 200)
        got = b""
        while len(got) < 4 * len(NEXT):
            kind, data = self.frame(response)
            self.assertIn(kind, (0, 1))
            got += data
        self.assertEqual(got, NEXT * 4)
        for bad in (["key", "reboot"], ["shell", "id"], ["touch", "down", 0, 0, 99999]):
            self.assertEqual(send(["key", "home"], bad)[0], 400, bad)
        lines = self.told(lambda lines: "key enter" in lines)[started:]
        self.assertTrue(lines[0].startswith("start exec '") and lines[0].endswith("' mirror-root 720 4000000"), lines[0])
        self.assertEqual(lines[1:], ["touch down 0 10 20", "touch up 0 10 20", "text Buna", "key enter"])
        # A still screen: the connection is kept alive.
        self.assertEqual(self.frame(response), (0, b""))

        # The screen was lit by the administrator: no alert and no picture.
        phone = {"Authorization": "Bearer token-phone"}
        self.assertEqual(self.request("POST", "/api/system/alerts/screen", {}, phone)[:2], (200, {"id": None}))

        # Someone else's session does not open it, and a new session ends this one.
        self.assertEqual(self.request("POST", "/api/mirror/input", {"commands": [["key", "home"]]},
                                      {**self.cookie("test-member"), "X-Mirror-Token": headers["X-Mirror-Token"]})[0], 403)
        newer = self.open(cookie)
        while self.frame(response) is not None:
            pass
        self.told(lambda lines: lines[-1] == "end")
        self.assertEqual(send(["key", "home"])[0], 403)

        # A closed tab stops the phone within seconds; "stop" does it at once.
        connection, response = self.watch(newer)
        self.assertEqual(self.frame(response)[0], 3)
        ends = self.log.read_text().splitlines().count("end")
        response.close()
        connection.close()
        self.told(lambda lines: lines.count("end") == ends + 1)
        _, response = self.watch(newer)
        self.assertEqual(self.frame(response)[0], 3)
        self.assertEqual(self.request("POST", "/api/mirror/stop", {}, newer)[1], {"stopped": True})
        self.told(lambda lines: lines.count("end") == ends + 2)
        self.assertEqual(self.request("GET", "/api/mirror/stream", headers=newer)[0], 403)


if __name__ == "__main__":
    unittest.main()
