"""One search over files, photos, messages, conversations and transcripts, on the real Rust server."""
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


@unittest.skipUnless(BINARY.is_file(), "Build the Rust release first")
class SearchTests(unittest.TestCase):
    request = classmethod(test_rust_server.ServerTests.request.__func__)

    @classmethod
    def setUpClass(cls):
        home = tempfile.TemporaryDirectory()
        cls.addClassCleanup(home.cleanup)
        cls.data = Path(home.name) / "cloud-in-buzunar-data"
        cls.log = Path(home.name) / "server.log"
        cls.port = port()
        env = dict(os.environ, HOME=home.name, CLOUD_DATA_DIR=str(cls.data), CLOUD_RUST_PORT=str(cls.port),
                   CLOUD_RUST_STANDALONE="true", CLOUD_RUST_AGENT="false", CLOUD_HONEYPOT="false")
        subprocess.run([sys.executable, "-c",
                        "from app.main import app; from app.database import create_user; "
                        "create_user('test-admin','test-password-123','admin'); "
                        "create_user('test-member','test-password-123','user'); "
                        "create_user('test-third','test-password-123','user')"], cwd=ROOT, env=env, check=True)
        for user, name in ((1, "Documente/Mașina/asigurare 2026.pdf"), (1, "Documente/note.txt"), (1, "masina.txt"), (2, "Mașina altuia.txt")):
            file = cls.data / "uploads" / str(user) / name
            file.parent.mkdir(parents=True, exist_ok=True)
            file.write_bytes(b"x")
        (cls.data / "uploads/1/link").symlink_to(cls.data / "uploads/2")
        library = cls.data / "media/1"
        library.mkdir(parents=True)
        for name in ("20260704_193011.jpg", "20261224_120000.mp4", "Mașina mea.mp3", "mașina de scris.png"):
            (library / name).write_bytes(b"x")
        # Everything is from March 2025; of two equally good names, the newer one comes first.
        for path in [*(cls.data / "uploads/1").rglob("*"), *library.iterdir()]:
            os.utime(path, (1_741_000_000, 1_741_000_000), follow_symlinks=False)
        os.utime(cls.data / "uploads/1/masina.txt", (1_741_000_100, 1_741_000_100))
        log = open(cls.log, "wb")
        cls.addClassCleanup(log.close)
        cls.rust = subprocess.Popen([str(BINARY)], cwd=ROOT, env=env, stdout=log, stderr=log)
        cls.addClassCleanup(stop, cls.rust)
        for _ in range(80):
            try:
                if cls.request("GET", "/api/health")[0] == 200:
                    break
            except OSError:
                time.sleep(.15)
        else:
            raise RuntimeError("Server startup failed")
        cls.cookies = {name: cls.cookie(name) for name in ("test-admin", "test-member", "test-third")}

    @classmethod
    def cookie(cls, name):
        _, _, headers = cls.request("POST", "/api/auth/login", {"username": name, "password": "test-password-123"})
        return {"Cookie": headers["Set-Cookie"].split(";")[0]}

    def find(self, query, who="test-admin"):
        code, answer, _ = self.request("POST", "/api/search", {"query": query}, self.cookies[who])
        self.assertEqual(code, 200, answer)
        return {group["kind"]: group for group in answer["groups"]}

    def titles(self, query, kind, who="test-admin"):
        return [item["title"] for item in self.find(query, who).get(kind, {"items": []})["items"]]

    def test_who_and_what_may_ask(self):
        self.assertEqual(self.request("POST", "/api/search", {"query": "masina"})[0], 401)
        for bad in ({}, {"query": 5}, {"query": " a "}, {"query": "x" * 101}, {"query": ""}):
            self.assertEqual(self.request("POST", "/api/search", bad, self.cookies["test-admin"])[0], 400, bad)
        self.assertEqual(self.find("%_*"), {})

    def test_files(self):
        found = self.find("MASINA")["files"]
        self.assertEqual([(i["title"], i["detail"], i["folder"], i["link"]) for i in found["items"]],
                         [("masina.txt", "", False, "/#file=masina.txt"), ("Mașina", "Documente", True, "/#file=Documente%2FMa%C8%99ina")])
        # Words may come from the folders above, but the name itself has to answer too.
        self.assertEqual(self.titles("masina asigurare", "files"), ["asigurare 2026.pdf"])
        self.assertEqual(self.titles("documente", "files"), ["Documente"])
        self.assertEqual(self.titles("altuia", "files"), [])
        self.assertEqual(self.titles("altuia", "files", "test-member"), ["Mașina altuia.txt"])

    def test_photos_music_and_albums(self):
        self.assertEqual(self.titles("4 iulie", "photos"), ["20260704_193011.jpg"])
        self.assertEqual(self.titles("dec 2026", "photos"), ["20261224_120000.mp4"])
        found = self.find("masina")
        self.assertEqual([i["title"] for i in found["photos"]["items"]], ["mașina de scris.png"])
        self.assertEqual([(i["title"], i["link"]) for i in found["music"]["items"]], [("Mașina mea.mp3", "/api/media/Ma%C8%99ina%20mea.mp3")])
        self.request("POST", "/api/albums", {"name": "Vară la mare"}, self.cookies["test-admin"])
        self.assertEqual(self.titles("vara", "albums"), ["Vară la mare"])
        self.assertEqual(self.find("vara", "test-member"), {})

    def test_messages_stay_between_the_two(self):
        secret = "Cheia de rezervă e sub ghiveciul portocaliu"
        code, sent, _ = self.request("POST", "/api/messages/conversations/2", {"content": f"{'bla ' * 80}{secret}"}, self.cookies["test-admin"])
        self.assertEqual(code, 201, sent)
        with sqlite3.connect(self.data / "cloud-in-buzunar.sqlite3") as db:
            stored, message = db.execute("SELECT content, id FROM private_messages").fetchone()
        self.assertNotIn("ghiveci", stored)
        for who, other, number, mine in (("test-admin", "test-member", 2, True), ("test-member", "test-admin", 1, False)):
            item, = self.find("rezerva ghiveciul", who)["messages"]["items"]
            self.assertEqual((item["title"], item["mine"], item["link"]), (other, mine, f"/messages#contact-{number}-message-{message}"))
            self.assertTrue(item["text"].startswith("… bla") and item["text"].endswith(secret), item["text"])
        self.assertEqual(self.find("ghiveciul", "test-third"), {})
        with sqlite3.connect(self.data / "cloud-in-buzunar.sqlite3") as db:
            self.assertIsNone(db.execute("SELECT read_at FROM private_messages").fetchone()[0], "searching is not reading")
        self.assertNotIn("ghiveci", self.log.read_text(errors="replace"))

    def test_transcripts_and_conversations(self):
        with sqlite3.connect(self.data / "cloud-in-buzunar.sqlite3", timeout=10) as db:
            db.execute("""CREATE TABLE IF NOT EXISTS monitor_transcripts (recording_id INTEGER PRIMARY KEY, status TEXT, voices_json TEXT, updated_at TEXT)""")
            db.execute("INSERT INTO monitor_recordings(id,user_id,mode,camera_facing,file_name,started_at,ended_at,size_bytes,created_at,speech_status)"
                       " VALUES(41,1,'video','environment','a.mp4','2026-12-24T10:00:00+00:00','2026-12-24T10:10:00+00:00',5,'x','complete')")
            voices = [{"start": 3.0, "end": 5.0}, {"start": 65.4, "end": 70.1, "text": "Am udat florile din balcon."}]
            db.execute("INSERT INTO monitor_transcripts VALUES(41,'complete',?,'x')", (json.dumps(voices),))
            for user, role, text in ((1, "user", "Cum ud florile?"), (1, "assistant", "Florile se udă dimineața."), (2, "user", "florile mele")):
                db.execute("INSERT INTO ai_messages(user_id,role,content,created_at) VALUES(?,?,?,'2026-12-24T09:00:00+00:00')", (user, role, text))
        found = self.find("florile")
        voice, = found["voices"]["items"]
        self.assertEqual((voice["when"][:19], voice["link"], voice["text"]),
                         ("2026-12-24T10:01:05", "/monitor#recording-41-65", "Am udat florile din balcon."))
        self.assertEqual({i["title"] for i in found["ai"]["items"]}, {"You", "Local AI"})
        self.assertEqual(found["ai"]["total"], 2)
        # What the monitor heard is for administrators only.
        self.assertEqual(set(self.find("florile", "test-member")), {"ai"})


if __name__ == "__main__":
    unittest.main()
