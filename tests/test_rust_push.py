"""Push notifications and phone pictures on the real Rust server, with a stand-in for Google."""
import base64
import ctypes
from datetime import datetime, timedelta, timezone
import hashlib
import http.client
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from urllib.parse import parse_qs

from tests.test_rust_server import BINARY, ROOT, port, stop

JPEG = b"\xff\xd8\xff\xe0test picture\xff\xd9"


def load_crypto():
    for name in ("libcrypto.so.3", "libcrypto.so.4", "libcrypto.so"):
        try:
            library = ctypes.CDLL(name)
            library.EVP_PKEY_Q_keygen.restype = ctypes.c_void_p
            return library
        except (OSError, AttributeError):
            continue
    return None


CRYPTO = load_crypto()


def new_key():
    pointer = ctypes.c_void_p
    CRYPTO.BIO_s_mem.restype = CRYPTO.BIO_new.restype = pointer
    key = pointer(CRYPTO.EVP_PKEY_Q_keygen(None, None, b"RSA", ctypes.c_size_t(2048)))
    bio = pointer(CRYPTO.BIO_new(pointer(CRYPTO.BIO_s_mem())))
    assert CRYPTO.PEM_write_bio_PrivateKey(bio, key, None, None, 0, None, None) == 1
    data = ctypes.create_string_buffer(8192)
    length = CRYPTO.BIO_read(bio, data, 8192)
    return data.raw[:length].decode()


def unseal(key, packet):
    """What the phone does: AES-256-GCM, nonce first, tag last."""
    pointer = ctypes.c_void_p
    CRYPTO.EVP_CIPHER_CTX_new.restype = CRYPTO.EVP_aes_256_gcm.restype = pointer
    nonce, text, tag = packet[:12], packet[12:-16], packet[-16:]
    context, length = pointer(CRYPTO.EVP_CIPHER_CTX_new()), ctypes.c_int()
    output = ctypes.create_string_buffer(len(text) + 16)
    assert CRYPTO.EVP_DecryptInit_ex(context, pointer(CRYPTO.EVP_aes_256_gcm()), None, key, nonce) == 1
    assert CRYPTO.EVP_DecryptUpdate(context, None, ctypes.byref(length), b"cloud-push-1", 12) == 1
    assert CRYPTO.EVP_DecryptUpdate(context, output, ctypes.byref(length), text, len(text)) == 1
    assert CRYPTO.EVP_CIPHER_CTX_ctrl(context, 0x11, 16, tag) == 1
    assert CRYPTO.EVP_DecryptFinal_ex(context, ctypes.create_string_buffer(16), ctypes.byref(length)) == 1
    return json.loads(output.raw[:len(text)])


def decode(text):
    return base64.urlsafe_b64decode(text + "=" * (-len(text) % 4))


class Google(BaseHTTPRequestHandler):
    sign_ins, messages, gone = [], [], set()

    def do_POST(self):
        body = self.rfile.read(int(self.headers["Content-Length"])).decode()
        status, reply = 200, {}
        if self.path == "/token":
            self.sign_ins.append(parse_qs(body))
            reply = {"access_token": "test-access", "expires_in": 3600}
        else:
            message = json.loads(body)["message"]
            self.messages.append((self.path, self.headers["Authorization"], message))
            status = 404 if message["token"] in self.gone else 200
        data = json.dumps(reply).encode()
        self.send_response(status)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def log_message(self, *_):
        pass


@unittest.skipUnless(BINARY.is_file(), "Build the Rust release first")
@unittest.skipUnless(CRYPTO, "libcrypto 3 is required")
class PushTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        google = ThreadingHTTPServer(("127.0.0.1", 0), Google)
        threading.Thread(target=google.serve_forever, daemon=True).start()
        cls.addClassCleanup(google.shutdown)
        home = tempfile.TemporaryDirectory()
        cls.addClassCleanup(home.cleanup)
        cls.data = Path(home.name) / "cloud-in-buzunar-data"
        cls.port = port()
        cls.env = dict(os.environ, HOME=home.name, CLOUD_DATA_DIR=str(cls.data), CLOUD_RUST_PORT=str(cls.port),
                       CLOUD_RUST_STANDALONE="true", CLOUD_RUST_AGENT="false",
                       CLOUD_PUSH_TEST_ENDPOINT=f"http://127.0.0.1:{google.server_port}")
        cls.env.pop("CLOUD_HONEYPOT_PORTS", None)
        subprocess.run([sys.executable, "-c",
                        "from app.main import app; from app.database import create_user; "
                        "create_user('test-admin','test-password-123','admin'); "
                        "create_user('test-member','test-password-123','user')"], cwd=ROOT, env=cls.env, check=True)
        now = datetime.now(timezone.utc).isoformat()
        with sqlite3.connect(cls.data / "cloud-in-buzunar.sqlite3") as db:
            for name in ("phone", "camera", "revoked", "old"):
                db.execute("INSERT INTO monitor_devices(user_id,device_name,token_hash,created_at,last_seen_at,revoked_at) "
                           "SELECT id,?,?,?,?,? FROM users WHERE username='test-admin'",
                           (name, hashlib.sha256(f"token-{name}".encode()).hexdigest(), now, now,
                            now if name == "revoked" else None))
        (cls.data / "push").mkdir()
        (cls.data / "runtime").mkdir(exist_ok=True)
        (cls.data / "push/service-account.json").write_text(json.dumps(
            {"type": "service_account", "project_id": "demo", "client_email": "push@demo.test", "private_key": new_key()}))
        (cls.data / "push/google-services.json").write_text(json.dumps(
            {"project_info": {"project_id": "demo", "project_number": "123"},
             "client": [{"client_info": {"mobilesdk_app_id": "1:123:android:abc", "android_client_info":
                                         {"package_name": "ro.cloudinbuzunar.monitor"}},
                         "api_key": [{"current_key": "public-app-id"}]}]}))
        (cls.data / "runtime/network-ipv6.json").write_text(json.dumps({"last_stable_global": "2001:db8:12:3400::5"}))
        cls.rust = subprocess.Popen([str(BINARY)], cwd=ROOT, env=cls.env)
        cls.addClassCleanup(stop, cls.rust)
        for _ in range(80):
            try:
                if cls.request("GET", "/api/health")[0] == 200:
                    time.sleep(4)  # the first pass only remembers where the history ends
                    return
            except OSError:
                time.sleep(.15)
        raise RuntimeError("Server startup failed")

    @classmethod
    def request(cls, method, path, body=None, headers=None):
        con = http.client.HTTPConnection("127.0.0.1", cls.port, timeout=10)
        try:
            con.request(method, path, body, headers or {})
            res = con.getresponse()
            data = res.read()
            return res.status, json.loads(data) if res.headers.get_content_type() == "application/json" else data, res.headers
        finally:
            con.close()

    def phone(self, name, method, path, body=None, kind="application/json"):
        data = json.dumps(body).encode() if isinstance(body, dict) else body
        return self.request(method, path, data, {"Authorization": f"Bearer token-{name}", "Content-Type": kind})

    def register(self, name, token):
        return self.phone(name, "POST", "/api/system/push/register", {"token": token})

    def event(self, key, category="charger", kind="triggered", minutes=0):
        at = (datetime.now(timezone.utc) - timedelta(minutes=minutes)).isoformat()
        with sqlite3.connect(self.data / "cloud-in-buzunar.sqlite3") as db:
            db.execute("INSERT INTO system_alert_events(alert_key,category,severity,title,message,event_type,created_at) "
                       "VALUES(?,?,'warning','Charger disconnected','Secret text',?,?)", (key, category, kind, at))

    def received(self, token, count, seconds=12):
        deadline = time.time() + seconds
        while time.time() < deadline:
            found = [m for m in Google.messages if m[2]["token"] == token]
            if len(found) >= count:
                return found
            time.sleep(.2)
        return found

    def test_only_paired_phones_can_register(self):
        self.assertEqual(self.request("POST", "/api/system/push/register", b"{}")[0], 401)
        self.assertEqual(self.register("revoked", "x")[0], 401)
        self.assertEqual(self.phone("phone", "POST", "/api/system/push/register", {"token": "a b"})[0], 400)
        self.assertEqual(self.phone("phone", "POST", "/api/system/push/register", b"[]")[0], 400)

    def test_alert_arrives_sealed(self):
        status, settings, headers = self.register("phone", "address-1")
        self.assertEqual((status, settings["enabled"], settings["home"]), (200, True, "2001:db8:12:3400"))
        self.assertEqual(headers["Cache-Control"], "no-store")
        other = self.register("camera", None)[1]
        self.assertNotEqual(settings["key"], other["key"], "each phone has its own key")
        self.event("history", minutes=90)
        self.event("page", category="watcher")
        self.event("over", kind="resolved")
        self.event("charger:unplugged")
        path, authorization, message = self.received("address-1", 1)[0]
        self.assertEqual((path, authorization), ("/v1/projects/demo/messages:send", "Bearer test-access"))
        self.assertEqual(message["android"]["priority"], "HIGH")
        self.assertNotIn("Secret", json.dumps(message))
        text = unseal(decode(settings["key"]), decode(message["data"]["p"]))
        self.assertEqual((text["key"], text["message"], text["home"]),
                         ("charger:unplugged", "Secret text", "2001:db8:12:3400"))
        self.assertEqual(len(self.received("address-1", 2, 4)), 1, "history, resolved and page changes stay quiet")
        claims = json.loads(decode(Google.sign_ins[0]["assertion"][0].split(".")[1]))
        self.assertEqual((claims["iss"], claims["aud"]), ("push@demo.test", "https://oauth2.googleapis.com/token"))
        self.assertEqual((self.data / "push/state.json").stat().st_mode & 0o777, 0o600)
        # An empty address stops the notifications.
        self.assertEqual(self.register("phone", "")[0], 200)
        self.event("later")
        self.assertEqual(len(self.received("address-1", 2, 5)), 1)

    def test_uninstalled_app_is_forgotten(self):
        Google.gone.add("address-old")
        self.register("old", "address-old")
        self.event("first")
        self.assertEqual(len(self.received("address-old", 1)), 1)
        time.sleep(1)
        self.assertNotIn("address-old", (self.data / "push/state.json").read_text())

    def test_screen_and_movement_pictures(self):
        self.assertEqual(self.request("POST", "/api/system/alerts/screen", b"")[0], 401)
        status, screen, _ = self.phone("camera", "POST", "/api/system/alerts/screen", b"")
        self.assertEqual(status, 201)
        self.assertIsNone(self.phone("camera", "POST", "/api/system/alerts/screen", b"")[1]["id"], "not twice in a row")
        moved = self.phone("camera", "POST", "/api/system/alerts/device-event", {"type": "movement", "score": 3.5})[1]
        for event in (screen["id"], moved["id"]):
            path = f"/api/system/alerts/{event}/photo"
            self.assertEqual(self.phone("phone", "POST", path, JPEG, "image/jpeg")[0], 404, "another phone's alert")
            self.assertEqual(self.phone("camera", "POST", path, b"<html>", "image/jpeg")[0], 400)
            self.assertEqual(self.phone("camera", "POST", path, JPEG, "image/jpeg")[0], 201)
            self.assertEqual(self.phone("camera", "POST", path, JPEG, "image/jpeg")[0], 409)
            self.assertEqual(self.request("GET", path)[0], 401)
            for name, expected in (("test-member", 403), ("test-admin", 200)):
                login = self.request("POST", "/api/auth/login",
                                     json.dumps({"username": name, "password": "test-password-123"}),
                                     {"Content-Type": "application/json"})
                cookie = {"Cookie": login[2]["Set-Cookie"].split(";")[0]}
                status, body, headers = self.request("GET", path, headers=cookie)
                self.assertEqual(status, expected)
            self.assertEqual((body, headers["Content-Type"], headers["Cache-Control"]), (JPEG, "image/jpeg", "no-store"))
            self.assertEqual((self.data / f"screen-photos/{event}.jpg").stat().st_mode & 0o777, 0o600)
        self.assertEqual(self.request("GET", "/api/system/alerts/999999/photo", headers=cookie)[0], 404)


if __name__ == "__main__":
    unittest.main()
