"""Verifică mesajele reale pe o COPIE a datelor: Rust trebuie să decripteze exact ca Python.

Afișează doar numere (câte mesaje, câte identice), niciodată conținutul.
Folosire: python tests/verify_messages_copy.py <cale către cloud-server>
"""

import hashlib
import http.client
import json
import os
import shutil
import socket
import subprocess
import sys
import tempfile
import time
from pathlib import Path

REAL_DATA = Path.home() / "cloud-in-buzunar-data"
BINARY = Path(sys.argv[1]).resolve()


def free_port():
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


def digest(value):
    return hashlib.sha256(json.dumps(value, ensure_ascii=False, sort_keys=True).encode()).hexdigest()


def main():
    with tempfile.TemporaryDirectory() as home:
        data = Path(home) / "cloud-in-buzunar-data"
        data.mkdir()
        source = __import__("sqlite3").connect(REAL_DATA / "cloud-in-buzunar.sqlite3")
        target = __import__("sqlite3").connect(data / "cloud-in-buzunar.sqlite3")
        source.backup(target)
        source.close()
        target.close()
        for name in ("message-encryption-key", "flask-secret-key"):
            shutil.copy2(REAL_DATA / name, data / name)
        os.environ["HOME"] = home
        sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
        import sqlite3

        from flask import Flask

        from app.message_crypto import decrypt_message_content

        app = Flask("verificare")
        app.secret_key = (data / "flask-secret-key").read_text().strip()
        signer = app.session_interface.get_signing_serializer(app)
        port = free_port()
        rust = subprocess.Popen(
            [str(BINARY)], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
            env={**os.environ, "CLOUD_DATA_DIR": str(data), "CLOUD_RUST_PORT": str(port),
                 "CLOUD_API_PORT": str(free_port()), "CLOUD_RUST_AGENT": "false"},
        )
        try:
            for _ in range(100):
                try:
                    socket.create_connection(("127.0.0.1", port), timeout=1).close()
                    break
                except OSError:
                    time.sleep(0.2)
            db = sqlite3.connect(data / "cloud-in-buzunar.sqlite3")
            users = [row[0] for row in db.execute("SELECT id FROM users WHERE is_active = 1")]
            rows = db.execute("SELECT id, sender_id, recipient_id, content FROM private_messages").fetchall()
            expected = {}
            for message_id, sender, recipient, content in rows:
                expected[message_id] = decrypt_message_content(content)
            checked = same = 0
            pairs = {(s, r) for _, s, r, _ in rows if s in users and r in users}
            for user, contact in sorted(pairs):
                cookie = "cloud_in_buzunar_session=" + signer.dumps({"_permanent": True, "user_id": user})
                connection = http.client.HTTPConnection("127.0.0.1", port, timeout=30)
                connection.request("GET", f"/api/messages/conversations/{contact}", headers={"Cookie": cookie})
                reply = connection.getresponse()
                body = json.loads(reply.read())
                if reply.status != 200:
                    print(f"conversația {user}->{contact}: cod {reply.status}")
                    continue
                for message in body["messages"]:
                    checked += 1
                    same += digest(message["content"]) == digest(expected[message["id"]])
            encrypted = sum(1 for row in rows if row[3].startswith("aes256ctr-hmacsha256:v1:"))
            print(f"mesaje în bază: {len(rows)} (criptate: {encrypted}); verificate prin Rust: {checked}; identice: {same}")
            if checked != same:
                sys.exit(1)
        finally:
            rust.terminate()
            rust.wait(timeout=10)


if __name__ == "__main__":
    main()
