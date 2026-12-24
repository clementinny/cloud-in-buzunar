"""Accounts from the terminal, and the installer run from start to end in an empty home."""
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import tempfile
import time
import unittest

from tests import test_rust_server
from tests.test_rust_server import BINARY, ROOT, port, stop

BASH = shutil.which("bash") or "bash"
PASSWORD = "a long enough password"


@unittest.skipUnless(BINARY.is_file(), "Build the Rust release first")
class UserTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.data = Path(folder.name) / "data"

    def user(self, *arguments, password=None, code=0):
        done = subprocess.run([str(BINARY), "user", *arguments, *(["--stdin"] if password is not None else [])], input=password,
                              env=dict(os.environ, CLOUD_DATA_DIR=str(self.data)), capture_output=True, text=True, timeout=60)
        self.assertEqual(done.returncode, code, done.stdout + done.stderr)
        return done.stdout + done.stderr

    def test_accounts(self):
        self.assertIn("no accounts", self.user("list"))
        self.user("create", "maria", "--role", "admin", password="short", code=1)
        self.user("create", "a b", password=PASSWORD, code=1)
        self.user("create", "maria", "--role", "owner", password=PASSWORD, code=1)
        self.user("create", "maria", "--role", "admin", password=PASSWORD + "\n")
        self.assertIn("already", self.user("create", "MARIA", password=PASSWORD, code=1))
        self.user("create", "alex", password=PASSWORD)
        with sqlite3.connect(self.data / "cloud-in-buzunar.sqlite3") as db:
            stored, = db.execute("SELECT password_hash FROM users WHERE username='maria'").fetchone()
        from werkzeug.security import check_password_hash
        self.assertTrue(check_password_hash(stored, PASSWORD))
        # The last administrator cannot lock everyone out.
        self.assertIn("only administrator", self.user("deactivate", "maria", code=1))
        self.assertIn("only administrator", self.user("set-role", "maria", "user", code=1))
        self.user("set-role", "alex", "admin")
        self.user("deactivate", "maria")
        self.assertRegex(self.user("list"), r"alex +admin +active .*\n.*maria +admin +inactive")
        self.user("activate", "Maria")
        self.user("set-password", "maria", password="another long password")
        with sqlite3.connect(self.data / "cloud-in-buzunar.sqlite3") as db:
            stored, = db.execute("SELECT password_hash FROM users WHERE username='maria'").fetchone()
        self.assertTrue(check_password_hash(stored, "another long password"))
        self.assertIn("no account", self.user("activate", "nobody", code=1))
        self.assertIn("Usage", self.user("remove", "maria", code=1))


@unittest.skipUnless(BINARY.is_file(), "Build the Rust release first")
@unittest.skipIf(os.name == "nt", "The installer is a Termux script")
class InstallerTests(unittest.TestCase):
    request = classmethod(test_rust_server.ServerTests.request.__func__)

    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.home = Path(folder.name) / "home"
        self.data = self.home / "cloud-in-buzunar-data"
        self.project = self.home / "cloud-in-buzunar"
        self.log = Path(folder.name) / "calls.log"
        for name in ("scripts", "app"):
            shutil.copytree(ROOT / name, self.project / name, ignore=shutil.ignore_patterns("__pycache__", "*.py"))
        (self.project / "server").mkdir()
        (self.project / "server/Cargo.lock").write_text("")
        programs = Path(folder.name) / "bin"
        programs.mkdir()
        stand_ins = {
            "uname": "echo aarch64", "pkg": 'echo "pkg $*" >> "$CALLS"', "caddy": 'echo "caddy $*" >> "$CALLS"', "termux-wake-lock": ":",
            "python": 'echo "python $*" >> "$CALLS"; exit 1', "python3": 'echo "python $*" >> "$CALLS"; exit 1',
            "cargo": 'echo "cargo $*" >> "$CALLS"; mkdir -p "$PROJECT/server/target/release"; cp "$BINARY" "$PROJECT/server/target/release/cloud-server"',
        }
        for name, body in stand_ins.items():
            (programs / name).write_text(f"#!{BASH}\n{body}\n")
            (programs / name).chmod(0o755)
        self.env = dict(os.environ, HOME=str(self.home), PREFIX="/data/data/com.termux/files/usr", CALLS=str(self.log), BINARY=str(BINARY),
                        PROJECT=str(self.project), PATH=f"{programs}{os.pathsep}{os.environ['PATH']}")
        self.env.pop("CLOUD_DATA_DIR", None)

    def install(self, *arguments, code=0, password=""):
        done = subprocess.run([BASH, str(self.project / "scripts/install-cloud-in-buzunar.sh"), *arguments], env=self.env, input=password,
                              capture_output=True, text=True, timeout=120)
        self.assertEqual(done.returncode, code, done.stdout[-3000:] + done.stderr[-3000:])
        return done.stdout + done.stderr

    def test_nothing_happens_in_a_dry_run(self):
        shown = self.install("--dry-run", "--admin", "maria", "--host", "192.0.2.10", "--with-ai")
        self.assertFalse(self.data.exists() or self.log.exists())
        for expected in ("pkg install", "llama-cpp", "cargo build --release --locked", "user create maria --role admin", "--rust-only --host 192.0.2.10"):
            self.assertIn(expected, shown)
        self.assertNotIn("python", shown.lower().replace("python_api=false", ""))

    def test_wrong_options(self):
        for arguments in (("--admin", "a b"), ("--host", "bad host;"), ("--import", "missing.tar.gz"), ("--admin",), ("--other",)):
            self.install(*arguments, code=1)
        self.assertFalse(self.data.exists())

    def test_a_new_phone_without_python(self):
        options = ("--admin", "maria", "--password-stdin", "--host", "192.0.2.10", "--host", "phone.lan", "--skip-autostart")
        self.install(*options, password=PASSWORD + "\n")
        calls = self.log.read_text()
        self.assertNotIn("python", calls)
        self.assertIn("pkg install", calls)
        self.assertRegex((self.data / "autostart.conf").read_text(), "(?s)START_WEB=true.*PYTHON_API=false.*START_HTTPS=true")
        proxy = (self.data / "caddy/Caddyfile").read_text()
        self.assertIn("https://192.0.2.10:8443, https://phone.lan:8443", proxy)
        self.assertIn("reverse_proxy http://127.0.0.1:8082 {", proxy)
        self.assertGreaterEqual(len((self.data / "aria2/rpc-secret").read_text()), 40)
        self.assertEqual((self.data / "aria2/rpc-secret").stat().st_mode & 0o077, 0)

        # Again: nothing is replaced, and the password is not asked.
        before = {name: (self.data / name).read_bytes() for name in ("aria2/rpc-secret", "flask-secret-key", "caddy/Caddyfile")}
        self.assertIn("already exists", self.install(*options))
        self.assertEqual(before, {name: (self.data / name).read_bytes() for name in before})

        type(self).port = port()
        server = subprocess.Popen([str(self.project / "server/target/release/cloud-server")], cwd=self.project,
                                  env=dict(self.env, CLOUD_RUST_PORT=str(self.port), CLOUD_RUST_STANDALONE="true", CLOUD_RUST_AGENT="false", CLOUD_HONEYPOT="false"))
        self.addCleanup(stop, server)
        for _ in range(80):
            try:
                if self.request("GET", "/api/health")[0] == 200:
                    break
            except OSError:
                time.sleep(.15)
        code, body, headers = self.request("POST", "/api/auth/login", {"username": "maria", "password": PASSWORD})
        self.assertEqual((code, body["user"]["role"]), (200, "admin"))
        cookie = {"Cookie": headers["Set-Cookie"].split(";")[0]}
        for path in ("/", "/photos", "/day", "/monitor", "/status", "/api/files", "/api/photos", "/api/system/status"):
            self.assertEqual(self.request("GET", path, headers=cookie)[0], 200, path)


if __name__ == "__main__":
    unittest.main()
