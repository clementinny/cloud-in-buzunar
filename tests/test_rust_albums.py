"""The Photos page, albums and their public links, on the real Rust server."""
import io
import json
import os
from pathlib import Path
import shutil
import sqlite3
import struct
import subprocess
import sys
import tempfile
import time
import unittest
import zipfile

from tests import test_rust_server
from tests.test_rust_server import BINARY, ROOT, port, stop


def camera(date, extra=b""):
    """The start of a camera's JPEG: an Exif date, a place, and a size of 4000 x 3000."""
    tiff = b"II*\0" + struct.pack("<I", 8)
    tiff += struct.pack("<HHHIII", 1, 0x8769, 4, 1, 26, 0) + struct.pack("<HHHIII", 1, 0x9003, 2, 20, 44, 0)
    tiff += date.encode() + b"\0" + b"SECRET-PLACE"
    return (b"\xff\xd8\xff\xe1" + struct.pack(">H", len(tiff) + 8) + b"Exif\0\0" + tiff
            + b"\xff\xc0\0\x0b\x08\x0b\xb8\x0f\xa0\x01\0\0\0" + extra)


@unittest.skipUnless(BINARY.is_file(), "Build the Rust release first")
class AlbumTests(unittest.TestCase):
    request = classmethod(test_rust_server.ServerTests.request.__func__)

    @classmethod
    def setUpClass(cls):
        home = tempfile.TemporaryDirectory()
        cls.addClassCleanup(home.cleanup)
        cls.data = Path(home.name) / "cloud-in-buzunar-data"
        cls.port = port()
        env = dict(os.environ, HOME=home.name, CLOUD_DATA_DIR=str(cls.data), CLOUD_RUST_PORT=str(cls.port),
                   CLOUD_RUST_STANDALONE="true", CLOUD_RUST_AGENT="false", CLOUD_HONEYPOT="false")
        subprocess.run([sys.executable, "-c",
                        "from app.main import app; from app.database import create_user; "
                        "create_user('test-admin','test-password-123','admin'); "
                        "create_user('test-member','test-password-123','user')"], cwd=ROOT, env=env, check=True)
        cls.library = cls.data / "media/1"
        cls.library.mkdir(parents=True)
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
        cls.owner, cls.other = cls.cookie("test-admin"), cls.cookie("test-member")

    @classmethod
    def cookie(cls, name):
        _, _, headers = cls.request("POST", "/api/auth/login", {"username": name, "password": "test-password-123"})
        return {"Cookie": headers["Set-Cookie"].split(";")[0]}

    def setUp(self):
        for file in self.library.iterdir():
            file.unlink()

    def put(self, name, content=b"x", modified=1_790_000_000):
        file = self.library / name
        file.write_bytes(content)
        os.utime(file, (modified, modified))
        return file

    def ask(self, method, path, body=None, code=200, who=None):
        got, answer, _ = self.request(method, path, body, who or self.owner)
        self.assertEqual(got, code, answer)
        return answer

    def paths(self, album):
        return sorted(p["path"] for p in self.ask("GET", f"/api/albums/{album}")["photos"])

    def test_photos_by_the_day_they_were_taken(self):
        self.assertEqual(self.request("GET", "/api/photos")[0], 401)
        self.assertIn(b"<title>Sign in</title>", self.request("GET", "/photos")[1])
        self.assertIn(b"photo-viewer.js", self.request("GET", "/photos", headers=self.owner)[1])
        self.put("a.jpg", camera("2026:03:08 09:10:11"))
        self.put("20260704_101112.mp4")
        self.put("IMG-20260301-WA0003.jpg")
        self.put("plain.png")
        self.put("song.mp3")
        self.put("notes.txt")
        (self.library / "link.jpg").symlink_to("/etc/hosts")
        found = {p["path"]: (p["media_type"], p["taken"], p["modified_at"]) for p in self.ask("GET", "/api/photos")["photos"]}
        self.assertEqual(found, {
            "a.jpg": ("image", "2026-03-08T09:10:11", 1_790_000_000),
            "20260704_101112.mp4": ("video", "2026-07-04T10:11:12", 1_790_000_000),
            "IMG-20260301-WA0003.jpg": ("image", "2026-03-01", 1_790_000_000),
            "plain.png": ("image", None, 1_790_000_000)})
        self.assertNotIn("a.jpg", str(self.ask("GET", "/api/photos", who=self.other)))

    def test_albums(self):
        for name in ("one.jpg", "two.jpg", "three.jpg", "song.mp3"):
            self.put(name)
        theirs = self.data / "media/2/theirs.jpg"
        theirs.parent.mkdir(exist_ok=True)
        theirs.write_bytes(b"x")
        for bad in ({}, {"name": " "}, {"name": "x" * 81}, {"name": "a", "photos": ["missing.jpg"]},
                    {"name": "a", "photos": ["song.mp3"]}, {"name": "a", "photos": ["../2/theirs.jpg"]},
                    {"name": "a", "photos": [str(theirs)]}, {"name": "a", "photos": "one.jpg"}):
            self.ask("POST", "/api/albums", bad, 400)
        album = self.ask("POST", "/api/albums", {"name": " Vară ", "photos": ["one.jpg", "two.jpg"]})["id"]
        self.ask("POST", f"/api/albums/{album}/photos", {"add": ["three.jpg", "two.jpg"], "remove": ["one.jpg"]})
        self.assertEqual(self.paths(album), ["three.jpg", "two.jpg"])
        self.ask("PATCH", f"/api/albums/{album}", {"cover": "one.jpg"}, 400)
        changed = self.ask("PATCH", f"/api/albums/{album}", {"cover": "two.jpg", "name": "Summer"})
        self.assertEqual((changed["name"], changed["cover"]["path"], changed["count"]), ("Summer", "two.jpg", 2))
        self.assertIn(album, [a["id"] for a in self.ask("GET", "/api/albums")["albums"]])

        # Nobody else, an administrator's own album included.
        self.assertEqual(self.ask("GET", "/api/albums", who=self.other), {"albums": []})
        for method, path in (("GET", ""), ("PATCH", ""), ("DELETE", ""), ("POST", "/photos"), ("POST", "/share"), ("GET", "/zip")):
            self.ask(method, f"/api/albums/{album}{path}", {"name": "x"} if method in ("POST", "PATCH") else None, 404, self.other)

        # Another file that takes the name of a deleted one is not in the album.
        self.ask("DELETE", "/api/media/two.jpg")
        self.put("two.jpg", b"something else", 1_790_000_500)
        self.put("three.jpg", b"changed")
        self.assertEqual(self.paths(album), [])
        self.ask("POST", f"/api/albums/{album}/photos", {"add": ["two.jpg"]})
        self.assertEqual(self.paths(album), ["two.jpg"])
        self.ask("DELETE", f"/api/albums/{album}")
        self.ask("GET", f"/api/albums/{album}", code=404)
        self.assertTrue((self.library / "two.jpg").exists())

    def test_zip(self):
        content = {"ș one.jpg": camera("2026:03:08 09:10:12", os.urandom(700_000)), "two.mp4": os.urandom(300_001)}
        for name, data in content.items():
            self.put(name, data)
        album = self.ask("POST", "/api/albums", {"name": 'Trip: "one"', "photos": list(content)})["id"]
        code, data, headers = self.request("GET", f"/api/albums/{album}/zip", headers=self.owner)
        self.assertEqual((code, headers["Content-Type"], int(headers["Content-Length"])), (200, "application/zip", len(data)))
        with zipfile.ZipFile(io.BytesIO(data)) as archive:
            self.assertIsNone(archive.testzip())
            self.assertEqual({n: archive.read(n) for n in archive.namelist()}, content)
            self.assertEqual(archive.getinfo("ș one.jpg").date_time, (2026, 3, 8, 9, 10, 12))
        empty = self.ask("POST", "/api/albums", {"name": "Empty"})["id"]
        self.ask("GET", f"/api/albums/{empty}/zip", code=404)

    def test_the_link_shows_this_album_only(self):
        self.put("in.jpg", camera("2026:03:08 09:10:12"))
        self.put("film.mp4", b"0123456789")
        self.put("private.jpg", b"private")
        album = self.ask("POST", "/api/albums", {"name": "Shared", "photos": ["in.jpg", "film.mp4"]})["id"]
        hidden = self.ask("POST", "/api/albums", {"name": "Hidden", "photos": ["private.jpg"]})["id"]
        with sqlite3.connect(self.data / "cloud-in-buzunar.sqlite3") as db:
            private = db.execute("SELECT id FROM media_album_items WHERE album_id=?", (hidden,)).fetchone()[0]
        for bad in ({}, {"expiry_hours": 5, "allow_download": True}, {"expiry_hours": 24, "allow_download": 1}):
            self.ask("POST", f"/api/albums/{album}/share", bad, 400)
        link = self.ask("POST", f"/api/albums/{album}/share", {"expiry_hours": 24, "allow_download": False})["url"]

        code, page, headers = self.request("GET", link)
        self.assertEqual(code, 200)
        self.assertIn(b"PhotoViewer.open", page)
        self.assertIn(b".pv-strip", page)
        self.assertNotIn(b"CloudInBuzunar", page)
        self.assertNotIn(b"/static/", page)
        self.assertEqual(headers["Referrer-Policy"], "no-referrer")
        self.assertIn("default-src 'none'", headers["Content-Security-Policy"])
        _, shown, _ = self.request("GET", f"{link}/photos")
        numbers = {p["media_type"]: p["id"] for p in shown["photos"]}
        self.assertEqual((shown["name"], shown["allow_download"], len(shown["photos"])), ("Shared", False, 2))
        self.assertEqual({p["name"] for p in shown["photos"]}, {None})
        # A film has to be played; the original photo and the archive are not given.
        code, part, headers = self.request("GET", f"{link}/f/{numbers['video']}", headers={"Range": "bytes=2-4"})
        self.assertEqual((code, part), (206, b"234"))
        self.assertIn("sandbox", headers["Content-Security-Policy"])
        self.assertNotIn("film.mp4", headers["Content-Disposition"])
        for refused in (f"/f/{numbers['image']}", "/zip", f"/f/{private}", f"/s/{private}", f"/l/{private}", "/f/x", "/f/../../private.jpg", "/x"):
            self.assertEqual(self.request("GET", link + refused)[0], 404, refused)

        # A new link ends the old one, and gives the originals if asked to.
        newer = self.ask("POST", f"/api/albums/{album}/share", {"expiry_hours": 168, "allow_download": True})["url"]
        self.assertEqual(self.request("GET", link)[0], 404)
        self.assertEqual(self.request("GET", f"{newer}/f/{numbers['image']}?download=1")[1], (self.library / "in.jpg").read_bytes())
        self.assertEqual(self.request("GET", f"{newer}/zip")[0], 200)
        self.request("GET", f"{newer}/photos")
        self.assertEqual(self.ask("GET", f"/api/albums/{album}")["share"]["views"], 1)

        # Removed from the album, expired, withdrawn: gone.
        self.ask("POST", f"/api/albums/{album}/photos", {"remove": ["film.mp4"]})
        self.assertEqual(self.request("GET", f"{newer}/f/{numbers['video']}")[0], 404)
        with sqlite3.connect(self.data / "cloud-in-buzunar.sqlite3", timeout=10) as db:
            db.execute("UPDATE media_album_shares SET expires_at='2026-01-01T00:00:00+00:00'")
        self.assertEqual(self.request("GET", f"{newer}/photos")[0], 404)
        self.assertIsNone(self.ask("GET", f"/api/albums/{album}")["share"])
        last = self.ask("POST", f"/api/albums/{album}/share", {"expiry_hours": 24, "allow_download": True})["url"]
        self.ask("DELETE", f"/api/albums/{album}/share")
        code, page, _ = self.request("GET", last)
        self.assertEqual((code, b"expired" in page), (404, True))
        for other in ("/a/", "/a/x", "/a/" + "A" * 43):
            self.assertEqual(self.request("GET", other)[0], 404)

    @unittest.skipUnless(shutil.which("ffmpeg"), "ffmpeg is not installed")
    def test_large_pictures_are_upright_and_without_metadata(self):
        file = self.library / "wide.jpg"
        subprocess.run(["ffmpeg", "-loglevel", "error", "-f", "lavfi", "-i", "color=red:s=4000x3000", "-frames:v", "1", "-y", str(file)], check=True)
        # Exif: turned 90 degrees, and a place that must not reach the visitor.
        tiff = b"II*\0" + struct.pack("<I", 8) + struct.pack("<HHHIII", 1, 0x0112, 3, 1, 6, 0) + b"SECRET-PLACE"
        raw = file.read_bytes()
        file.write_bytes(raw[:2] + b"\xff\xe1" + struct.pack(">H", len(tiff) + 8) + b"Exif\0\0" + tiff + raw[2:])
        album = self.ask("POST", "/api/albums", {"name": "Wide", "photos": ["wide.jpg"]})["id"]
        link = self.ask("POST", f"/api/albums/{album}/share", {"expiry_hours": 24, "allow_download": False})["url"]
        number = self.request("GET", f"{link}/photos")[1]["photos"][0]["id"]
        for kind, longest in (("s", 640), ("l", 1920)):
            code, picture, headers = self.request("GET", f"{link}/{kind}/{number}")
            self.assertEqual((code, headers["Content-Type"]), (200, "image/jpeg"))
            self.assertNotIn(b"SECRET", picture)
            at = next(i for i in range(len(picture)) if picture[i] == 0xff and picture[i + 1] in (0xc0, 0xc2))
            height, width = struct.unpack(">HH", picture[at + 5:at + 9])
            self.assertEqual((width, height), (longest * 3 // 4, longest), kind)
        code, same, _ = self.request("GET", "/api/media-thumbnails/wide.jpg?v=1&size=large", headers=self.owner)
        self.assertEqual((code, same), (200, picture))


if __name__ == "__main__":
    unittest.main()
