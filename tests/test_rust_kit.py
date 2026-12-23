"""The encrypted move kit: one file that rebuilds the whole server on another phone."""
import json
import os
from pathlib import Path
import shutil
import sqlite3
import stat
import subprocess
import tempfile
import unittest

from tests.test_rust_server import BINARY, ROOT

PASSPHRASE = "correct horse battery staple"
SECRET = b"vault-secret-that-must-not-be-readable"


def database(path, value):
    path.parent.mkdir(parents=True, exist_ok=True)
    db = sqlite3.connect(path)
    db.execute("PRAGMA journal_mode=WAL")
    db.execute("CREATE TABLE kept (value TEXT)")
    db.execute("INSERT INTO kept VALUES (?)", (value,))
    db.commit()
    return db


def write(path, content):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(content)


@unittest.skipUnless(BINARY.is_file(), "the Rust server is not built")
class KitTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.folder = tempfile.TemporaryDirectory()
        cls.root = Path(cls.folder.name)
        cls.old = cls.root / "old"
        cls.data = cls.old / "cloud-in-buzunar-data"
        cls.data.mkdir(parents=True)
        cls.environment = {
            **os.environ,
            "HOME": str(cls.old),
            "CLOUD_DATA_DIR": str(cls.data),
            "CLOUD_PROJECT_DIR": str(cls.root / "project"),
            "PREFIX": str(cls.root / "usr"),
        }
        subprocess.run([BINARY, "init-database"], env=cls.environment, check=True, cwd=ROOT)
        # Both stay open, so the newest rows are still in the WAL files while the kit is made.
        cls.vault = database(cls.data / "vaultwarden/data/db.sqlite3", SECRET.decode())
        write(cls.data / "vaultwarden/data/rsa_key.pem", b"key " + SECRET)
        write(cls.data / "vaultwarden/vaultwarden.env", b"VAULTWARDEN_DOMAIN=https://100.64.0.9:9443\n")
        write(cls.data / "vaultwarden/bundle/rootfs/usr/lib/libx.so.1", b"library")
        os.symlink("libx.so.1", cls.data / "vaultwarden/bundle/rootfs/usr/lib/libx.so")
        os.symlink("/usr/lib", cls.data / "vaultwarden/bundle/rootfs/lib")
        write(cls.data / "caddy/data/caddy/pki/authorities/local/root.key", SECRET)
        write(cls.data / "caddy/proxy.conf", b"HTTPS_HOST=192.0.2.10\nHTTPS_ADDITIONAL_HOSTS=100.64.0.9\\ 127.0.0.1\n"
              b"HTTPS_PORT=8443\nHTTPS_MODE=internal\nRUST_SERVER=true\nRUST_ONLY=true\n")
        write(cls.data / "caddy/sites/vaultwarden.caddy", b"https://100.64.0.9:9443 {\n\ttls internal\n\treverse_proxy 127.0.0.1:8222\n}\n")
        write(cls.data / "uploads/1/notes.tmp", b"a person's file")
        write(cls.data / "uploads/1/large.bin", os.urandom(9 * 1024 * 1024))
        write(cls.data / "autostart.conf", b"START_WEB=true\nSTART_AI=false\n")
        for left_out in ("models/ai.gguf", "monitor-recordings/a.mp4", "logs/server.log",
                         "adguardhome/work/data/querylog.json", "runtime/x.pid"):
            write(cls.data / left_out, b"not in the kit")
        project = cls.root / "project"
        (project / "scripts").mkdir(parents=True)
        for script in (ROOT / "scripts").glob("*.sh"):
            write(project / "scripts" / script.name, script.read_bytes().replace(b"\r\n", b"\n"))
        write(project / ".git/HEAD", b"ref: refs/heads/main\n")
        write(project / ".venv/bin/python", b"old")
        write(cls.root / "usr/etc/ssh/ssh_host_ed25519_key", SECRET)
        write(cls.old / ".ssh/authorized_keys", b"ssh-ed25519 AAAA pc\n")

        no_passphrase = cls.kit("create")
        assert no_passphrase.returncode == 1 and "passphrase" in no_passphrase.stderr
        chosen = cls.kit("passphrase", "--stdin", typed=PASSPHRASE)
        assert chosen.returncode == 0, chosen.stderr
        made = cls.kit("create")
        assert made.returncode == 0, made.stderr
        cls.file = next((cls.data / "backups/kit").glob("cloud-kit-*.run"))

    @classmethod
    def tearDownClass(cls):
        cls.vault.close()
        cls.folder.cleanup()

    @classmethod
    def kit(cls, *arguments, typed="", **environment):
        return subprocess.run(
            [BINARY, "kit", *arguments], input=typed + "\n", text=True, capture_output=True,
            env={**cls.environment, **environment}, cwd=ROOT, timeout=120,
        )

    def test_nothing_secret_is_readable(self):
        content = self.file.read_bytes()
        self.assertNotIn(SECRET, content)
        self.assertNotIn(PASSPHRASE.encode(), content)
        for path in (self.file, self.data / "kit/key.json"):
            self.assertEqual(stat.S_IMODE(path.stat().st_mode), 0o600)
        self.assertNotIn(PASSPHRASE, (self.data / "kit/key.json").read_text())
        checksum = subprocess.run(["sha256sum", "-c", f"{self.file.name}.sha256"], cwd=self.file.parent, capture_output=True)
        self.assertEqual(checksum.returncode, 0)

    def test_unpacked_kit_is_complete(self):
        target = self.root / "unpacked"
        result = self.kit("unpack", str(self.file), "--to", str(target), "--stdin", typed=PASSPHRASE)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(json.loads((target / "kit.json").read_text())["left_out"], ["AI models", "camera recordings"])
        with sqlite3.connect(target / "data/vaultwarden/data/db.sqlite3") as db:
            self.assertEqual(db.execute("SELECT value FROM kept").fetchone()[0], SECRET.decode())
        with sqlite3.connect(target / "data/cloud-in-buzunar.sqlite3") as db:
            self.assertEqual(db.execute("PRAGMA integrity_check").fetchone()[0], "ok")
        for same in ("uploads/1/notes.tmp", "uploads/1/large.bin", "vaultwarden/data/rsa_key.pem",
                     "caddy/data/caddy/pki/authorities/local/root.key", "kit/key.json", "flask-secret-key"):
            self.assertEqual((target / "data" / same).read_bytes(), (self.data / same).read_bytes(), same)
        self.assertEqual(os.readlink(target / "data/vaultwarden/bundle/rootfs/lib"), "/usr/lib")
        for absent in ("data/models", "data/monitor-recordings", "data/logs", "data/backups",
                       "data/adguardhome/work/data/querylog.json", "project/.venv"):
            self.assertFalse((target / absent).exists(), absent)
        self.assertEqual((target / "project/server/target/release/cloud-server").read_bytes(), BINARY.read_bytes())
        self.assertTrue((target / "ssh/ssh_host_ed25519_key").is_file())
        again = self.kit("unpack", str(self.file), "--to", str(target), "--stdin", typed=PASSPHRASE)
        self.assertIn("not empty", again.stderr)

    def test_wrong_passphrase_and_damage_are_refused(self):
        target = self.root / "refused"
        wrong = self.kit("unpack", str(self.file), "--to", str(target), "--stdin", typed="another long passphrase")
        self.assertEqual(wrong.returncode, 1)
        self.assertFalse(target.exists())
        broken = self.root / "broken.run"
        content = bytearray(self.file.read_bytes())
        content[-2_000_000] ^= 1
        broken.write_bytes(content)
        self.assertEqual(self.kit("verify", str(broken)).returncode, 1)
        broken.write_bytes(self.file.read_bytes()[:-1000])
        self.assertEqual(self.kit("verify", str(broken)).returncode, 1)
        self.assertEqual(self.kit("verify", str(self.file)).returncode, 0)

    def test_weak_passphrases_change_nothing(self):
        before = (self.data / "kit/key.json").read_bytes()
        for weak in ("short", "parolă cu diacritice"):
            self.assertEqual(self.kit("passphrase", "--stdin", typed=weak).returncode, 1)
        self.assertEqual((self.data / "kit/key.json").read_bytes(), before)

    @unittest.skipUnless(shutil.which("bash"), "bash is needed")
    def test_one_command_rebuilds_the_server(self):
        phone = self.root / "new-phone"
        phone.mkdir()
        environment = {
            "PATH": os.environ["PATH"], "HOME": str(phone), "PREFIX": str(self.root / "usr"),
            "CLOUD_KIT_SSH_DIR": str(phone / "etc-ssh"),
        }
        if "LD_LIBRARY_PATH" in os.environ:
            environment["LD_LIBRARY_PATH"] = os.environ["LD_LIBRARY_PATH"]
        # `--stdin` is not needed: without a terminal the passphrase is read from the input.
        command = ["bash", str(self.file), "--rehearsal", "--host", "198.51.100.7", "--host", "100.64.0.77"]
        result = subprocess.run(command, input=PASSPHRASE + "\n", text=True, capture_output=True,
                                env=environment, timeout=180)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        data = phone / "cloud-in-buzunar-data"
        self.assertFalse((data / ".kit-install-pending").exists())
        self.assertIn("PYTHON_API=false", (data / "autostart.conf").read_text())
        self.assertEqual((phone / ".ssh/authorized_keys").read_text(), "ssh-ed25519 AAAA pc\n")
        self.assertEqual((phone / "etc-ssh/ssh_host_ed25519_key").read_bytes(), SECRET)
        self.assertTrue(os.access(phone / "projects/cloud-in-buzunar/server/target/release/cloud-server", os.X_OK))
        if shutil.which("caddy"):
            main = (data / "caddy/Caddyfile").read_text()
            site = (data / "caddy/sites/vaultwarden.caddy").read_text()
            for host in ("198.51.100.7", "100.64.0.77", "192.0.2.10", "100.64.0.9"):
                self.assertIn(f"https://{host}:8443", main)
                self.assertIn(f"https://{host}:9443", site)
            self.assertIn("https://100.64.0.77:9443", (data / "vaultwarden/vaultwarden.env").read_text())
        second = subprocess.run(command, input=PASSPHRASE + "\n", text=True, capture_output=True,
                                env=environment, timeout=180)
        self.assertNotEqual(second.returncode, 0)
        self.assertIn("Nu suprascriu", second.stderr)


if __name__ == "__main__":
    unittest.main()
