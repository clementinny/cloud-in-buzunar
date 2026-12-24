"""The network drive (WebDAV) of the real Rust server, spoken to the way Windows does."""
import base64
import http.client
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import time
import unittest
import xml.etree.ElementTree as ElementTree

from tests.test_rust_server import BINARY, ROOT, port, stop

LOCK = ('<?xml version="1.0" encoding="utf-8" ?><D:lockinfo xmlns:D="DAV:"><D:lockscope><D:exclusive/></D:lockscope>'
        '<D:locktype><D:write/></D:locktype><D:owner><D:href>PC\\user</D:href></D:owner></D:lockinfo>')


@unittest.skipUnless(BINARY.is_file(), "Build the Rust release first")
class DriveTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        home = tempfile.TemporaryDirectory()
        cls.addClassCleanup(home.cleanup)
        cls.data = Path(home.name) / "cloud-in-buzunar-data"
        cls.port = port()
        env = dict(os.environ, HOME=home.name, CLOUD_DATA_DIR=str(cls.data), CLOUD_RUST_PORT=str(cls.port),
                   CLOUD_RUST_STANDALONE="true", CLOUD_RUST_AGENT="false", CLOUD_HONEYPOT="false", CLOUD_EARTHQUAKES="false")
        subprocess.run([sys.executable, "-c",
                        "from app.main import app; from app.database import create_user; "
                        "create_user('drive-admin','test-password-123','admin'); "
                        "create_user('drive-member','test-password-123','user')"], cwd=ROOT, env=env, check=True)
        server = subprocess.Popen([BINARY], cwd=ROOT, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        cls.addClassCleanup(stop, server)
        for _ in range(100):
            try:
                if cls.call("GET", "/api/live")[0] == 200:
                    break
            except OSError:
                time.sleep(0.1)
        cls.cookies = {name: cls.login(name) for name in ("drive-admin", "drive-member")}
        cls.member, cls.key, cls.key_id = cls.make_key("drive-member")
        cls.admin = cls.make_key("drive-admin")[0]
        cls.files = cls.data / "uploads" / "2"
        cls.media = cls.data / "media" / "2"

    @classmethod
    def call(cls, method, path, body=None, headers=None):
        connection = http.client.HTTPConnection("127.0.0.1", cls.port, timeout=30)
        try:
            connection.request(method, path, body, headers or {})
            response = connection.getresponse()
            return response.status, response.read(), response.headers
        finally:
            connection.close()

    @classmethod
    def login(cls, name):
        _, _, headers = cls.call("POST", "/api/auth/login", json.dumps({"username": name, "password": "test-password-123"}),
                                 {"Content-Type": "application/json"})
        return headers["Set-Cookie"].split(";")[0]

    @staticmethod
    def basic(name, key):
        return {"Authorization": "Basic " + base64.b64encode(f"{name}:{key}".encode()).decode()}

    @classmethod
    def make_key(cls, name, label="Test PC"):
        status, body, _ = cls.call("POST", "/api/drive/keys", json.dumps({"name": label}),
                                   {"Cookie": cls.cookies[name], "Content-Type": "application/json"})
        assert status == 201, body
        made = json.loads(body)
        return cls.basic(name, made["key"]), made["key"], made["id"]

    def dav(self, method, path, body=None, **headers):
        extra = {name.replace("_", "-"): value for name, value in headers.items()}
        return self.call(method, "/dav" + path, body, {**self.member, **extra})

    def names(self, path):
        status, body, _ = self.dav("PROPFIND", path, Depth="1")
        self.assertEqual(status, 207)
        return [e.text for e in ElementTree.fromstring(body).iter("{DAV:}href")]

    def test_only_a_drive_key_signs_in(self):
        status, _, headers = self.call("PROPFIND", "/dav/", headers={"Depth": "0"})
        self.assertEqual(status, 401)
        self.assertTrue(headers["WWW-Authenticate"].startswith("Basic "))
        for refused in (self.basic("drive-member", "test-password-123"), self.basic("drive-admin", self.key),
                        self.basic("drive-member", self.key[:-1] + "2" * 3), {"Cookie": self.cookies["drive-member"]},
                        {"Authorization": "Basic !!!"}, {"Authorization": "Bearer " + self.key}):
            self.assertEqual(self.call("PROPFIND", "/dav/", headers={**refused, "Depth": "0"})[0], 401, refused)
        for accepted in ("PC\\drive-member", "Drive-Member"):
            self.assertEqual(self.call("PROPFIND", "/dav/", headers={**self.basic(accepted, self.key), "Depth": "0"})[0], 207)

    def test_keys_belong_to_their_user_and_can_be_removed(self):
        cookie = {"Cookie": self.cookies["drive-member"]}
        header, key, identity = self.make_key("drive-member", "Old laptop")
        self.assertEqual(self.call("OPTIONS", "/dav/", headers=header)[0], 200)
        shown = json.loads(self.call("GET", "/api/drive/keys", headers=cookie)[1])
        self.assertIn("Old laptop", [k["name"] for k in shown["keys"]])
        self.assertNotIn(key, json.dumps(shown))
        self.assertNotIn(key.replace("-", ""), (self.data / "cloud-in-buzunar.sqlite3").read_bytes().decode("latin-1"))
        path = f"/api/drive/keys/{identity}"
        self.assertEqual(self.call("DELETE", path, headers={"Cookie": self.cookies["drive-admin"]})[0], 404)
        self.assertEqual(self.call("DELETE", path, headers=cookie)[0], 200)
        self.assertEqual(self.call("OPTIONS", "/dav/", headers=header)[0], 401)
        self.assertEqual(self.call("GET", "/api/drive/keys")[0], 401)
        self.assertEqual(self.call("POST", "/api/drive/keys", "name=x", cookie)[0], 400)

    def test_listing(self):
        self.assertEqual(self.names("/"), ["/dav/", "/dav/Files/", "/dav/Media/"])
        folder = self.files / "Vacanță & co"
        folder.mkdir(parents=True)
        (folder / "poză 1#.txt").write_bytes(b"12345")
        (folder / "link").symlink_to("/etc")
        self.assertEqual(self.names("/Files/Vacan%C8%9B%C4%83%20%26%20co"),
                         ["/dav/Files/Vacan%C8%9B%C4%83%20%26%20co/", "/dav/Files/Vacan%C8%9B%C4%83%20%26%20co/poz%C4%83%201%23.txt"])
        status, body, _ = self.dav("PROPFIND", "/Files/Vacan%C8%9B%C4%83%20%26%20co/poz%C4%83%201%23.txt", Depth="0")
        root = ElementTree.fromstring(body)
        self.assertEqual(root.find(".//{DAV:}getcontentlength").text, "5")
        self.assertEqual(root.find(".//{DAV:}displayname").text, "poză 1#.txt")
        self.assertEqual(self.dav("PROPFIND", "/Files/Vacan%C8%9B%C4%83%20%26%20co/link/passwd", Depth="0")[0], 404)
        self.assertEqual(self.dav("PROPFIND", "/Files/missing", Depth="0")[0], 404)
        self.assertEqual(self.dav("PROPFIND", "/", Depth="infinity")[0], 403)

    def test_nothing_outside_the_folders(self):
        for path in ("/Files/../../flask-secret-key", "/Files/%2e%2e/1/x", "/../flask-secret-key", "/Files/a%2f..%2f..%2fx", "/Other/x"):
            self.assertIn(self.dav("GET", path)[0], (400, 404), path)
            self.assertIn(self.dav("PUT", path, b"x")[0], (400, 404), path)
        self.files.mkdir(parents=True, exist_ok=True)
        outside = Path(tempfile.mkdtemp(dir=self.data.parent))
        (self.files / "escape").symlink_to(outside)
        self.assertEqual(self.dav("PUT", "/Files/escape/x.txt", b"x")[0], 404)
        self.assertEqual(self.dav("DELETE", "/Files/escape")[0], 404)
        self.assertEqual(list(outside.iterdir()), [])
        self.assertEqual(self.call("GET", "/dav/Files/note.txt", headers=self.admin)[0], 404)

    def test_copying_a_file_like_windows(self):
        path = "/Files/raport.txt"
        self.assertEqual(self.dav("PROPFIND", path, Depth="0")[0], 404)
        self.assertEqual(self.dav("PUT", path, b"")[0], 201)
        status, body, headers = self.dav("LOCK", path, LOCK, Depth="0", Timeout="Second-3600")
        self.assertEqual(status, 200)
        token = headers["Lock-Token"]
        self.assertIn(token.strip("<>").encode(), body)
        self.assertIn(b"PC\\user", body)
        self.assertEqual(self.dav("PUT", path, b"other program")[0], 423)
        self.assertEqual(self.dav("DELETE", path)[0], 423)
        content = os.urandom(3_000_000)
        self.assertEqual(self.dav("PUT", path, content, If=f"({token})")[0], 204)
        patch = ('<?xml version="1.0"?><D:propertyupdate xmlns:D="DAV:" xmlns:Z="urn:schemas-microsoft-com:"><D:set><D:prop>'
                 '<Z:Win32LastModifiedTime>Tue, 01 Dec 2026 10:00:00 GMT</Z:Win32LastModifiedTime>'
                 '<Z:Win32FileAttributes>00000020</Z:Win32FileAttributes></D:prop></D:set></D:propertyupdate>')
        status, body, _ = self.dav("PROPPATCH", path, patch, If=f"({token})")
        self.assertEqual((status, body.count(b"200 OK")), (207, 1))
        self.assertEqual(self.dav("LOCK", path, None, If=f"({token})", Timeout="Second-60")[0], 200)
        self.assertEqual(self.dav("UNLOCK", path, None, Lock_Token=token)[0], 204)
        self.assertEqual(self.dav("UNLOCK", path, None, Lock_Token=token)[0], 409)
        self.assertEqual((self.files / "raport.txt").read_bytes(), content)
        self.assertEqual((self.files / "raport.txt").stat().st_mtime, 1796119200)
        status, body, headers = self.dav("GET", path, Range="bytes=10-19")
        self.assertEqual((status, body), (206, content[10:20]))
        self.assertTrue(headers["Content-Disposition"].startswith("attachment"))
        shown = re.search(rb"<D:getetag>(.*?)</D:getetag>", self.dav("PROPFIND", path, Depth="0")[1])[1].decode().replace("&quot;", '"')
        self.assertEqual(headers["ETag"], shown)
        self.assertEqual(self.dav("GET", path, If_None_Match=shown)[0], 304)
        self.assertEqual(self.dav("PUT", path, b"x", If_Match='"old"')[0], 412)
        self.assertEqual(self.dav("PUT", path, b"x", If_None_Match="*")[0], 412)

    def test_folders_moves_and_copies(self):
        self.assertEqual(self.dav("MKCOL", "/Files/work")[0], 201)
        self.assertEqual(self.dav("MKCOL", "/Files/work")[0], 405)
        self.assertEqual(self.dav("MKCOL", "/Files/none/inner")[0], 409)
        self.assertEqual(self.dav("PUT", "/Files/none/a.txt", b"a")[0], 409)
        self.assertEqual(self.dav("PUT", "/Files/work/a.txt", b"a")[0], 201)
        self.assertEqual(self.dav("PUT", "/Files/work/b.txt", b"b")[0], 201)
        full = f"http://127.0.0.1:{self.port}/dav"
        self.assertEqual(self.dav("MOVE", "/Files/work/a.txt", Destination=full + "/Files/work/b.txt", Overwrite="F")[0], 412)
        self.assertEqual(self.dav("MOVE", "/Files/work/a.txt", Destination="http://example.com/dav/Files/c.txt")[0], 502)
        self.assertEqual(self.dav("MOVE", "/Files/work/a.txt", Destination=full + "/Files/work/b.txt", Overwrite="T")[0], 204)
        self.assertEqual((self.files / "work/b.txt").read_bytes(), b"a")
        self.assertEqual(self.dav("COPY", "/Files/work", Destination=full + "/Files/work/inside")[0], 403)
        self.assertEqual(self.dav("COPY", "/Files/work", Destination=full + "/Files/copy")[0], 201)
        self.assertEqual((self.files / "copy/b.txt").read_bytes(), b"a")
        self.assertEqual(self.dav("MOVE", "/Files/copy", Destination=full + "/Files/work")[0], 403)
        self.assertEqual(self.dav("MOVE", "/Files/copy", Destination=full + "/Files/Redenumit%20%C8%99")[0], 201)
        self.assertTrue((self.files / "Redenumit ș/b.txt").is_file())
        self.assertEqual(self.dav("DELETE", "/Files/Redenumit%20%C8%99")[0], 204)
        self.assertFalse((self.files / "Redenumit ș").exists())
        for kept in ("/", "/Files", "/Media/"):
            self.assertEqual(self.dav("DELETE", kept)[0], 403, kept)

    def test_media_is_one_level_and_vault_files_are_limited(self):
        self.assertEqual(self.dav("PUT", "/Media/song.mp3", b"ID3")[0], 201)
        listed = json.loads(self.call("GET", "/api/media", headers={"Cookie": self.cookies["drive-member"]})[1])
        self.assertIn("song.mp3", [f["name"] for f in listed["files"]])
        self.assertEqual(self.dav("MKCOL", "/Media/album")[0], 403)
        # Refused from the announced size, before anything is sent.
        connection = http.client.HTTPConnection("127.0.0.1", self.port, timeout=10)
        self.addCleanup(connection.close)
        connection.putrequest("PUT", "/dav/Files/movie.mkv")
        for name, value in {**self.member, "Content-Length": str(600 * 1024 * 1024)}.items():
            connection.putheader(name, value)
        connection.endheaders()
        self.assertEqual(connection.getresponse().status, 507)
        self.assertFalse((self.files / "movie.mkv").exists())

    def test_an_interrupted_copy_changes_nothing(self):
        self.assertEqual(self.dav("PUT", "/Files/keep.txt", b"first version")[0], 201)
        connection = http.client.HTTPConnection("127.0.0.1", self.port, timeout=10)
        connection.putrequest("PUT", "/dav/Files/keep.txt")
        for name, value in {**self.member, "Content-Length": "1000000"}.items():
            connection.putheader(name, value)
        connection.endheaders()
        connection.send(b"x" * 1000)
        time.sleep(0.3)
        connection.close()
        work = self.data / "media" / ".uploads" / "2"
        for _ in range(50):
            if not list(work.glob("drive-*")):
                break
            time.sleep(0.1)
        self.assertEqual(list(work.glob("drive-*")), [])
        self.assertEqual((self.files / "keep.txt").read_bytes(), b"first version")


if __name__ == "__main__":
    unittest.main()
