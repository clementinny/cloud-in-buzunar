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
            for table in ("room_minutes", "room_events", "room_settings", "room_field", "room_wave_parts", "room_shakes", "room_quakes"):
                db.execute(f"DELETE FROM {table}")
            db.execute("DELETE FROM system_alert_events")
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
        self.assertEqual(room["points"][0], [minute, 25.0, 45.0, 1001.2, 50000.0, 100.0, 80.0, None, None])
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

    def alerts(self):
        with sqlite3.connect(self.data / "cloud-in-buzunar.sqlite3", timeout=10) as db:
            return [row[0] for row in db.execute("SELECT alert_key FROM system_alert_events ORDER BY id")]

    def test_events_are_kept_confirmed_and_announced(self):
        now = int(time.time() * 1000)
        light = lambda number, before, after: struct.pack("<BBHIIHH8x", 1, 2, 0xABCD, number, 20, before, after).hex()
        moved = lambda number: struct.pack("<BBHII12x", 1, 1, 0xABCD, number, 0).hex()
        send = lambda *packets: self.send([{"c": 3, "at": now, "d": packet} for packet in packets])
        answer = send(light(1, 5, 300), moved(2))[1]
        self.assertEqual(answer, {"saved": 2, "write": {"c": 4, "d": "cdab02000000"}})
        send(light(1, 5, 300), light(3, 300, 5), light(4, 5, 310))
        self.assertEqual(self.alerts(), ["room:light", "room:moved"])
        events = self.room()[1]["events"]
        self.assertEqual([e["kind"] for e in events], ["moved", "light_on", "light_off", "light_on"])
        self.assertEqual(events[1]["data"], {"before": 5, "after": 310})
        # The phone gets them from the same feed as all the other alerts.
        feed = self.request("GET", "/api/system/alerts/feed?limit=10", headers=self.phone)[1]["alerts"]
        self.assertEqual([(a["alert_key"], a["title"]) for a in feed],
                         [("room:light", "The light was turned on"), ("room:moved", "The room sensor was moved")])

    def test_how_loud_it_is(self):
        now = int(time.time() * 1000)
        data = struct.pack("<BB", 3, 0xFF) + bytes.fromhex(packet())[2:] + struct.pack("<6h2H", 0, 0, 0, 0, 0, 1000, 385, 721)
        loud = struct.pack("<BBHIIHHH6x", 1, 6, 0xABCD, 1, 5, 957, 457, 16)
        self.assertEqual(self.send([{"c": 2, "at": now, "d": data.hex()}, {"c": 3, "at": now, "d": loud.hex()}])[1]["saved"], 2)
        room = self.room()[1]
        self.assertEqual((room["points"][0][7:], room["last"]["sound"], room["last"]["loudest"]), ([27.8, 61.4], 27.8, 61.4))
        self.assertEqual([(e["kind"], e["data"]) for e in room["events"]], [("loud", {"strongest": 85.0, "usual": 35.0, "seconds": 1.6})])
        self.assertEqual(self.alerts(), ["room:loud"])

    def test_which_alerts_are_wanted(self):
        change = lambda body, headers=None: self.request("POST", "/api/room/alerts", body, headers=headers or self.admin)
        self.assertEqual(change({"light": False}, self.cookie("test-member"))[0], 403)
        for bad in ({}, {"light": 1}, {"door": True}):
            self.assertEqual(change(bad)[0], 400, bad)
        self.assertEqual(change({"moved": False})[1]["alerts"], {"light": True, "moved": False, "drawer": True, "airing": True, "offline": True, "battery": True, "earthquake": True, "loud": True, "smoke": True, "glass": True})
        self.send([{"c": 3, "at": int(time.time() * 1000), "d": struct.pack("<BBHII12x", 1, 1, 7, 1, 0).hex()}])
        self.assertEqual((self.alerts(), self.room()[1]["alerts"]["moved"], len(self.room()[1]["events"])), ([], False, 1))

    def test_the_drawer(self):
        second = [int(time.time()) - 30]

        def feel(field):
            second[0] += 1
            data = struct.pack("<BB", 2, 0x7F) + bytes.fromhex(packet())[2:] + struct.pack("<6h", *field, 0, 0, 1000)
            self.assertEqual(self.send([{"c": 2, "at": second[0] * 1000, "d": data.hex()}])[1], {"saved": 1})

        teach = lambda body: self.request("POST", "/api/room/drawer", body, headers=self.admin)
        self.assertEqual(teach({"learn": "closed"})[0], 409)
        for bad in ({}, {"learn": "ajar"}, {"forget": False}, {"learn": "open", "forget": True}):
            self.assertEqual(teach(bad)[0], 400, bad)
        feel((-200, 100, 900))
        for bad in ("", "  ", "x" * 41, "a\nb", 7):
            self.assertEqual(teach({"learn": "closed", "name": bad})[0], 400, bad)
        self.assertEqual(teach({"learn": "closed", "name": " Căști "})[0], 200)
        self.assertEqual(teach({"learn": "open"})[0], 409)
        feel((-200, 100, 400))
        self.assertEqual(teach({"learn": "open"})[1], {"learned": "open", "difference": 50.0})
        feel((-195, 100, 890))
        self.assertEqual(self.alerts(), [])
        feel((-200, 105, 420))
        self.assertEqual(self.alerts(), ["room:drawer"])
        with sqlite3.connect(self.data / "cloud-in-buzunar.sqlite3", timeout=10) as db:
            self.assertEqual(db.execute("SELECT title FROM system_alert_events").fetchone()[0], "Căști: no longer in place")
        room = self.room()[1]
        self.assertEqual((room["drawer"], [(e["kind"], e["data"]) for e in room["events"]]),
                         ({"closed": True, "open": True, "state": "open", "lost": False, "name": "Căști"},
                          [("drawer_open", {"name": "Căști"}), ("drawer_closed", {"name": "Căști"})]))
        self.assertEqual(teach({"forget": True})[0], 200)
        self.assertEqual(self.room()[1]["drawer"], {"closed": False, "open": False, "state": None, "lost": False, "name": None})

    def test_an_earthquake_felt_by_both(self):
        now = int(time.time() * 1000)
        began = lambda number, age: {"c": 3, "at": now, "d": struct.pack("<BBHIIH10x", 1, 4, 0xABCD, number, age, 43).hex()}
        ended = {"c": 3, "at": now, "d": struct.pack("<BBHIIHHHIH", 1, 5, 0xABCD, 2, 0, 310, 90, 62, 1, 9).hex()}
        self.send([began(1, 70)])
        self.assertEqual(self.alerts(), [])
        self.send([{"c": 104, "at": now - 8500, "d": struct.pack("<H", 20).hex()}, {"c": 105, "at": now - 8500, "d": struct.pack("<3H", 125, 40, 81).hex()},
                   {"c": 106, "at": now - 8500, "d": struct.pack("<6h", 1, -2, 10_000, 3, -4, 10_001).hex()}])
        self.assertEqual(self.alerts(), ["room:earthquake"])
        # The wave of the node comes in parts of seven samples.
        wave = [(n, -n, 9_990) for n in range(9)]
        parts = [struct.pack("<HIHH", 0xABCD, 2, part, 2) + b"".join(struct.pack("<3h", *s) for s in wave[part * 7:part * 7 + 7]) for part in (0, 1)]
        self.assertEqual(self.send([ended, *({"c": 5, "at": now, "d": part.hex()} for part in parts)])[1]["saved"], 3)
        room = self.room()[1]
        self.assertEqual([(q["at_ms"], q["state"], q["emsc"]) for q in room["quakes"]], [(now - 8500, "waiting", None)])
        shakes = {s["source"]: s for s in room["shakes"]}
        self.assertEqual({(s["duration_ms"], s["horizontal"], s["vertical"], s["wave"], s["quake"]) for s in shakes.values()},
                         {(6200, 31.0, 9.0, True, room["quakes"][0]["id"]), (8100, 12.5, 4.0, True, room["quakes"][0]["id"])})
        read = lambda shake, headers=None: self.request("GET", f"/api/room/wave?id={shake}", headers=headers or self.admin)
        self.assertEqual(read(shakes["node"]["id"])[1]["tenths_mg"], [[s[axis] for s in wave] for axis in range(3)])
        self.assertEqual(read(shakes["phone"]["id"])[1]["tenths_mg"], [[1, 3], [-2, -4], [10_000, 10_001]])
        self.assertEqual((read(9999)[0], read("x")[0], read(1, self.cookie("test-member"))[0]), (404, 404, 403))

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
