"""The sensor node in the room: receiving, history and calibration, on the real Rust server."""
import json
import os
from pathlib import Path
import sqlite3
import struct
import subprocess
import sys
import tempfile
import time
import unittest

from tests import test_rust_server
from tests.test_rust_server import BINARY, ROOT, port, stop


def packet(number=1, celsius=24.5, green=120, flags=0x1f, gas=50_000):
    return struct.pack("<BBIIhHIIHHHHHB", 1, flags, number, 600, round(celsius * 100), 4500, 100_120, gas, 5, green, 7, 1, 4000, 80).hex()


@unittest.skipUnless(BINARY.is_file(), "Build the Rust release first")
class RoomTests(unittest.TestCase):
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
        cls.admin = cls.cookie()
        code = cls.request("POST", "/api/monitor/devices/pairing-code", {}, headers=cls.admin)[1]["code"]
        cls.phone = {"Authorization": "Bearer " + cls.request("POST", "/api/monitor/devices/pair", {"code": code, "device_name": "Test phone"})[1]["token"]}

    @classmethod
    def cookie(cls, name="test-admin"):
        _, _, headers = cls.request("POST", "/api/auth/login", {"username": name, "password": "test-password-123"})
        return {"Cookie": headers["Set-Cookie"].split(";")[0]}

    def setUp(self):
        with sqlite3.connect(self.data / "cloud-in-buzunar.sqlite3", timeout=10) as db:
            db.execute("DELETE FROM room_minutes")
            db.execute("DELETE FROM room_state")
            db.execute("INSERT INTO room_state (id) VALUES (1)")

    def send(self, items, **more):
        return self.request("POST", "/api/monitor/node", {"items": items, **more}, headers=self.phone)

    def room(self, seconds=3600):
        now = int(time.time())
        return self.request("GET", f"/api/room?from={now - seconds}&to={now + 60}", headers=self.admin)

    def test_who_may_send_and_who_may_look(self):
        item = [{"c": 2, "at": int(time.time() * 1000), "d": packet()}]
        self.assertEqual(self.request("POST", "/api/monitor/node", {"items": item})[0], 401)
        self.assertEqual(self.request("POST", "/api/monitor/node", {"items": item}, headers={"Authorization": "Bearer wrong"})[0], 401)
        self.assertEqual(self.request("POST", "/api/monitor/node", {"items": item}, headers=self.admin)[0], 401)
        now = int(time.time())
        path = f"/api/room?from={now - 60}&to={now}"
        self.assertEqual(self.request("GET", path)[0], 401)
        member = self.cookie("test-member")
        self.assertEqual(self.request("GET", path, headers=member)[0], 403)
        self.assertEqual(self.request("POST", "/api/room/calibration", {"celsius": 20}, headers=member)[0], 403)
        self.assertIn(b"<title>Sign in</title>", self.request("GET", "/room")[1])
        self.assertIn(b"room-charts", self.request("GET", "/room", headers=self.admin)[1])
        for bad in ("", f"?from={now}", f"?from={now}&to={now - 5}", "?from=a&to=b", f"?from=1&to={now}"):
            self.assertEqual(self.request("GET", "/api/room" + bad, headers=self.admin)[0], 400, bad)

    def test_readings_become_a_history(self):
        empty = self.room()[1]
        self.assertEqual((empty["points"], empty["last"], empty["online"], empty["first"]), ([], None, False, None))
        now = int(time.time())
        minute = now // 60 * 60 - 60
        items = [{"c": 2, "at": (minute + s) * 1000, "d": packet(n, 24 + n, 100 * n)} for n, s in enumerate((0, 10, 20))]
        items.append({"c": 2, "at": now * 1000, "d": packet(3, 25, flags=0x18)})
        self.assertEqual(self.send(items, rssi=-61)[1], {"saved": 4})
        self.assertEqual(self.send(items)[1], {"saved": 0})  # the answer was lost, the phone tries again
        status, room, headers = self.room()
        self.assertEqual((status, headers["Cache-Control"]), (200, "no-store"))
        self.assertEqual(room["points"][0], [minute, 25.0, 45.0, 1001.2, 50000.0, 100.0, 80.0])
        # Air that was not measured is missing, not zero.
        self.assertEqual(room["points"][1][1:5], [None, None, None, None])
        self.assertEqual((room["online"], room["rssi"], room["last"]["usb"], room["last"]["light"], room["last"]["battery"]), (True, -61, False, [5, 120, 7, 1], 80.0))
        self.assertEqual(room["air"]["state"], "learning")

    def test_damaged_packets_change_nothing(self):
        now = int(time.time() * 1000)
        for data in ("", "zz", packet()[:-2], "02" + packet()[2:], packet(celsius=200)[:-2]):
            self.assertEqual(self.send([{"c": 2, "at": now, "d": data}])[1], {"saved": 0}, data)
        for body in ({}, {"items": "x"}, {"items": [{"c": 2}]}, {"items": [{"c": 2, "at": now, "d": packet()}] * 501}):
            self.assertEqual(self.request("POST", "/api/monitor/node", body, headers=self.phone)[0], 400)
        self.assertEqual(self.room()[1]["points"], [])

    def test_calibration(self):
        calibrate = lambda value: self.request("POST", "/api/room/calibration", value, headers=self.admin)
        self.assertEqual(calibrate({"celsius": 21})[0], 409)
        self.send([{"c": 2, "at": int(time.time() * 1000), "d": packet(celsius=24.5)}])
        for bad in ({}, {"celsius": "21"}, {"celsius": 99}, []):
            self.assertEqual(calibrate(bad)[0], 400, bad)
        self.assertEqual(calibrate({"celsius": 5})[0], 409)
        self.assertEqual(calibrate({"celsius": 21})[1], {"offset": 3.5, "usb": True})
        room = self.room()[1]
        self.assertEqual((room["last"]["temperature"], room["points"][0][1]), (21.0, 21.0))
        self.assertGreater(room["last"]["humidity"], 50)  # the same water in cooler air
        self.assertEqual(room["calibrated"], {"usb": True, "battery": False})


if __name__ == "__main__":
    unittest.main()
