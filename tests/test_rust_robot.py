"""The robot at home: its key, its connection and the page that drives it, on the real Rust server."""
import base64
import hashlib
import json
import os
from pathlib import Path
import socket
import sqlite3
import struct
import subprocess
import sys
import tempfile
import time
import unittest

from tests import test_rust_server
from tests.test_rust_server import BINARY, ROOT, port, stop

STATUS = {"t": 5000, "s": 1, "r": 0, "k": 0, "b": 78, "mv": 3900, "c": 0, "d": 0, "x": 0, "a": 1, "v": 0, "vm": 15, "tc": 231, "h": 41, "l": None}
PICTURE = b"\xff\xd8\xff" + bytes(range(256)) * 300


class Socket:
    """A WebSocket client: only what the robot and a browser do."""

    def __init__(self, number, path, headers):
        self.raw = socket.create_connection(("127.0.0.1", number), timeout=8)
        key = base64.b64encode(os.urandom(16)).decode()
        lines = [f"GET {path} HTTP/1.1", f"Host: 127.0.0.1:{number}", "Upgrade: websocket", "Connection: keep-alive, Upgrade", "Sec-WebSocket-Version: 13",
                 f"Sec-WebSocket-Key: {key}", *(f"{name}: {value}" for name, value in headers.items())]
        self.raw.sendall("\r\n".join([*lines, "", ""]).encode())
        head = b""
        while not head.endswith(b"\r\n\r\n"):
            byte = self.raw.recv(1)
            if not byte:
                break
            head += byte
        self.code = int(head.split()[1])
        if self.code == 101:
            wanted = base64.b64encode(hashlib.sha1((key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").encode()).digest())
            assert wanted in head, head

    def exactly(self, count):
        data = b""
        while len(data) < count:
            more = self.raw.recv(count - len(data))
            if not more:
                raise EOFError
            data += more
        return data

    def send(self, data, kind=None):
        kind = kind or (1 if isinstance(data, str) else 2)
        data = data.encode() if isinstance(data, str) else data
        size = bytes([0x80 | len(data)]) if len(data) < 126 else b"\xfe" + struct.pack(">H", len(data)) if len(data) < 65536 else b"\xff" + struct.pack(">Q", len(data))
        mask = os.urandom(4)
        self.raw.sendall(bytes([0x80 | kind]) + size + mask + bytes(b ^ mask[i % 4] for i, b in enumerate(data)))

    def frame(self):
        kind, size = self.exactly(2)
        size = struct.unpack(">H", self.exactly(2))[0] if size == 126 else struct.unpack(">Q", self.exactly(8))[0] if size == 127 else size
        return kind & 15, self.exactly(size)

    def next(self, kind=None):
        """The next message; pings are answered on the way, as the robot and browsers do."""
        while True:
            got, data = self.frame()
            if got == 9:
                self.send(data, 10)
            elif got == 8:
                raise EOFError(struct.unpack(">H", data)[0])
            elif kind in (None, got):
                return data.decode() if got == 1 else data

    def quiet(self, seconds=.4):
        self.raw.settimeout(seconds)
        try:
            return self.next()
        except TimeoutError:
            return None
        finally:
            self.raw.settimeout(8)

    def close(self):
        self.raw.close()


@unittest.skipUnless(BINARY.is_file(), "Build the Rust release first")
class RobotTests(unittest.TestCase):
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
        cls.admin, cls.member = cls.cookie("test-admin"), cls.cookie("test-member")
        cls.caddy = cls.data / "caddy"
        cls.root = cls.caddy / "data/caddy/pki/authorities/local/root.crt"

    @classmethod
    def cookie(cls, name):
        _, _, headers = cls.request("POST", "/api/auth/login", {"username": name, "password": "test-password-123"})
        return {"Cookie": headers["Set-Cookie"].split(";")[0]}

    def pair(self):
        self.root.parent.mkdir(parents=True, exist_ok=True)
        self.root.write_text("-----BEGIN CERTIFICATE-----\n" + ("Ab+/" * 16 + "\n") * 6 + "-----END CERTIFICATE-----\n")
        (self.caddy / "proxy.conf").write_text("HTTPS_HOST=cloud.home\nHTTPS_ADDITIONAL_HOSTS=192.168.77.5\\ 127.0.0.1\nHTTPS_PORT=8443\n")
        code, body, _ = self.request("POST", "/api/robot/pair", {}, self.admin)
        self.assertEqual(code, 200, body)
        return body["code"]

    def connect(self, path, headers, code=101):
        found = Socket(self.port, path, headers)
        self.addCleanup(found.close)
        self.assertEqual(found.code, code)
        return found

    def robot(self, key):
        return self.connect("/api/robot/link", {"Authorization": "Bearer " + key})

    def page(self):
        return self.connect("/api/robot/drive", {**self.admin, "Origin": f"http://127.0.0.1:{self.port}"})

    def online(self, wanted):
        until = time.time() + 5
        while time.time() < until:
            data = self.request("GET", "/api/robot", headers=self.admin)[1]
            if data["online"] == wanted:
                return data
            time.sleep(.05)
        self.fail(f"online is not {wanted}")

    def test_who_may(self):
        self.assertIn(b"<title>Sign in</title>", self.request("GET", "/robot")[1])
        self.assertIn(b"robot-stick", self.request("GET", "/robot", headers=self.admin)[1])
        for method, path in (("GET", ""), ("GET", "/drive"), ("POST", "/pair"), ("POST", "/forget")):
            body = {} if method == "POST" else None
            self.assertEqual(self.request(method, "/api/robot" + path, body)[0], 401, path)
            self.assertEqual(self.request(method, "/api/robot" + path, body, self.member)[0], 403, path)
        self.assertEqual(self.request("POST", "/api/robot/pair", b"{}", {**self.admin, "Content-Type": "text/plain"})[0], 400)
        for origin in ({}, {"Origin": "https://example.com"}, {"Origin": "null"}):
            self.connect("/api/robot/drive", {**self.admin, **origin}, 403)
        key = self.pair().split()[3]
        for headers in ({}, self.admin, {"Authorization": "Bearer " + "0" * 64}, {"Authorization": "Bearer " + key[:-1]}):
            self.connect("/api/robot/link", headers, 401)
        self.assertEqual(self.request("GET", "/api/robot/link", headers={"Authorization": "Bearer " + key})[0], 400)

    def test_pairing(self):
        code = self.pair()
        name, host, number, key, root = code.split(" ")
        self.assertEqual((name, host, number, len(key), root), ("rover1", "192.168.77.5", "8443", 64, "Ab+/" * 96))
        with sqlite3.connect(self.data / "cloud-in-buzunar.sqlite3") as db:
            self.assertEqual(db.execute("SELECT key_hash FROM robot").fetchall(), [(hashlib.sha256(key.encode()).hexdigest(),)])
        old = self.robot(key)
        self.online(True)
        new = self.pair().split()[3]
        with self.assertRaises((EOFError, ConnectionError)):
            old.next()
        self.connect("/api/robot/link", {"Authorization": "Bearer " + key}, 401)
        robot = self.robot(new)
        self.assertEqual(self.request("POST", "/api/robot/forget", {}, self.admin)[1], {"forgotten": True})
        with self.assertRaises((EOFError, ConnectionError)):
            robot.next()
        self.assertFalse(self.online(False)["paired"])
        self.root.unlink()
        self.assertEqual(self.request("POST", "/api/robot/pair", {}, self.admin)[0], 409)

    def test_driving(self):
        robot = self.robot(self.pair().split()[3])
        self.assertIsNone(robot.quiet(), "nobody is watching")
        page = self.page()
        self.assertEqual(page.next(1), "null")
        self.assertEqual(robot.next(), "privit 1")
        robot.send(json.dumps(STATUS))
        self.assertEqual(json.loads(page.next(1)), STATUS)
        for text in ("M 60 -300 5000", "S", "cadru", "G salut", "E bucuros", "N 20", "D"):
            page.send(text)
            self.assertEqual(robot.next(), text)
        robot.send(PICTURE)
        self.assertEqual(page.next(2), PICTURE)
        robot.send(b"not a picture")
        robot.send('{"t": "<script>"}')
        self.assertIsNone(page.quiet())

        # The second page takes over; the first one is told why.
        second = self.page()
        with self.assertRaises(EOFError) as ended:
            page.next()
        self.assertEqual(ended.exception.args, (4001,))
        self.assertEqual(robot.next(), "privit 1")
        self.assertEqual(json.loads(second.next(1)), STATUS)
        self.assertIsNone(second.quiet(), "an old picture is not shown")

        # Anything that is not on the list ends the connection and never reaches the robot.
        second.send("V 1")
        with self.assertRaises((EOFError, ConnectionError)):
            second.next()
        self.assertEqual(robot.next(), "privit 0")

        data = self.online(True)
        self.assertEqual((data["paired"], data["status"], [point[1:] for point in data["battery"]]), (True, STATUS, [[78, 0]]))
        third = self.page()
        self.assertEqual(json.loads(third.next(1)), STATUS)
        robot.close()
        self.assertEqual(third.next(1), "null")
        self.assertIsNone(self.online(False)["status"])

    def test_a_silent_or_loud_robot_is_let_go(self):
        robot = self.robot(self.pair().split()[3])
        self.online(True)
        robot.send("x" * 700)
        with self.assertRaises((EOFError, ConnectionError)):
            robot.next()
        self.online(False)
        robot = self.robot(self.pair().split()[3])
        started = time.time()
        with self.assertRaises((EOFError, ConnectionError)):
            robot.raw.settimeout(30)
            while True:
                self.assertIn(robot.frame()[0], (8, 9))
                self.assertLess(time.time() - started, 25)
        self.assertGreater(time.time() - started, 12)


if __name__ == "__main__":
    unittest.main()
