"""Compară backup-ul și migrarea Rust (`cloud-server backup|migrate`) cu app/backup.py și
scripts/cloud-migrate.py, în directoare HOME temporare (niciodată datele reale).

Pentru fiecare caz pornește de la aceeași copie a unei instalări de test, rulează comanda în
Python și în Rust și compară ieșirea și starea rezultată (baza, fișierele, cheia), plus
compatibilitatea arhivelor între ele (backup creat de unul, verificat și restaurat de celălalt).
Folosire: python tests/compare_backup.py BINAR"""
import hashlib
import io
import json
import os
import re
import shutil
import sqlite3
import subprocess
import sys
import tarfile
import tempfile
from pathlib import Path

PROJECT = Path(__file__).resolve().parents[1]
PYTHON = sys.executable
failures = []


def run(kind, home, *args, stdin=None):
    env = {**os.environ, "HOME": str(home), "CLOUD_DATA_DIR": str(home / "cloud-in-buzunar-data")}
    if kind == "py":
        tool, rest = args[0], list(args[1:])
        command = [PYTHON, "-m", "app.backup", *rest] if tool == "backup" else [PYTHON, "scripts/cloud-migrate.py", *rest]
    else:
        command = [BINARY, *args]
    result = subprocess.run(command, cwd=PROJECT, env=env, capture_output=True, text=True, input=stdin, timeout=600)
    return result.returncode, result.stdout, result.stderr


def normalize(text, home):
    text = text.replace(str(home), "HOME")
    text = re.sub(r"\d{8}T\d{6,12}Z", "STAMP", text)
    text = re.sub(r"\b[0-9a-f]{64}\b", "SHA", text)
    text = re.sub(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(\.\d+)?\+00:00", "TIME", text)
    return text


def state(home):
    data = home / "cloud-in-buzunar-data"
    connection = sqlite3.connect(data / "cloud-in-buzunar.sqlite3")
    dump = [line for line in connection.iterdump()]
    connection.close()
    tree = {}
    for folder in ("uploads", "media", "models", "monitor-recordings"):
        root = data / folder
        tree[folder] = sorted(
            (p.relative_to(root).as_posix(), p.read_bytes() if p.is_file() else None, oct(p.stat().st_mode & 0o777))
            for p in root.rglob("*")) if root.exists() else None
    config = {name: (data / name).read_bytes() if (data / name).is_file() else None
              for name in ("message-encryption-key", "flask-secret-key", "autostart.conf", "aria2/rpc-secret")}
    backups = sorted(p.name for p in (data / "backups").glob("cloud-in-buzunar-*.tar.gz")) if (data / "backups").exists() else []
    migrations = sorted(p.name for p in (home / "cloud-in-buzunar-migrations").glob("*.tar.gz")) \
        if (home / "cloud-in-buzunar-migrations").exists() else []
    return {"db": dump, "tree": tree, "config": config, "backups": len(backups),
            "migrations": [re.sub(r"\d{8}T\d{6}Z", "STAMP", m) for m in migrations]}


def check(label, py, rs):
    problems = []
    if py != rs:
        problems.append(f"{py!r}\n            != {rs!r}")
    print(f"{'identic' if not problems else 'DIFERIT':8} {label}")
    for problem in problems:
        print("         ", problem[:1500])
        failures.append(label)


def archive_shape(path):
    with tarfile.open(path, "r:gz") as archive:
        return [(m.name, m.type, m.size if m.name not in ("cloud-in-buzunar.sqlite3", "manifest.json") else None)
                for m in archive.getmembers()]


def make_template(root):
    home = root / "template"
    data = home / "cloud-in-buzunar-data"
    data.mkdir(parents=True)
    script = (
        "from app.database import initialize_database; initialize_database()\n"
        "import sqlite3; from app.database import DATABASE_PATH\n"
        "from app.message_crypto import encrypt_message_content\n"
        "c = sqlite3.connect(DATABASE_PATH)\n"
        "c.execute(\"INSERT INTO users (username, password_hash, role, created_at) VALUES ('ana', 'x', 'admin', '2026-01-01')\")\n"
        "c.execute(\"INSERT INTO users (username, password_hash, role, created_at) VALUES ('ion', 'y', 'user', '2026-01-01')\")\n"
        "c.execute(\"INSERT INTO private_messages (sender_id, recipient_id, content, created_at) VALUES (1, 2, ?, '2026-01-02')\","
        " (encrypt_message_content('Salut, Ion!'),))\n"
        "c.commit()\n")
    subprocess.run([PYTHON, "-c", script], cwd=PROJECT, env={**os.environ, "HOME": str(home)}, check=True)
    for relative, content in (("uploads/1/Documente/raport final.pdf", b"%PDF-1.4 raport"),
                              ("uploads/1/Ședință/notițe.txt", "notițe ș ț".encode()),
                              ("uploads/2/gol.bin", b""),
                              ("media/filme/film.mp4", b"\x00\x00\x00\x18ftyp" + b"m" * 5000),
                              ("models/qwen.gguf", b"GGUF" + b"q" * 3000),
                              ("monitor-recordings/rec.m4a", b"audio"),
                              ("autostart.conf", b"START_AI=false\n"),
                              ("flask-secret-key", b"secret-test-key\n"),
                              ("aria2/rpc-secret", b"rpc-test\n")):
        path = data / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(content)
    (data / "uploads" / "1" / "Documente").chmod(0o750)
    return home


def fresh(root, template, name):
    homes = []
    for kind in ("py", "rs"):
        home = root / f"{name}-{kind}"
        shutil.copytree(template, home, symlinks=True)
        homes.append(home)
    return homes


def install_archive(home, archive, name=None, checksum=True):
    target = home / "cloud-in-buzunar-data" / "backups"
    target.mkdir(parents=True, exist_ok=True)
    name = name or archive.name
    shutil.copy(archive, target / name)
    if checksum:
        digest = hashlib.sha256((target / name).read_bytes()).hexdigest()
        (target / f"{name}.sha256").write_text(f"{digest}  {name}\n")
    return name


def tampered_backups(work, good):
    """Variante stricate ale unui backup bun: (etichetă, constructor)."""
    variants = {}

    def rebuild(label, edit):
        out = work / f"{label}.tar.gz"
        with tarfile.open(good, "r:gz") as source, tarfile.open(out, "w:gz") as target:
            members = [(m, source.extractfile(m).read() if m.isfile() else None) for m in source.getmembers()]
            for member, data in edit(members):
                target.addfile(member, io.BytesIO(data) if data is not None else None)
        variants[label] = out

    def info(name, data=b"", kind=tarfile.REGTYPE, link=""):
        member = tarfile.TarInfo(name)
        member.type, member.size, member.linkname = kind, len(data) if kind == tarfile.REGTYPE else 0, link
        return member, data if kind == tarfile.REGTYPE else None

    def manifest_edit(change):
        def edit(members):
            for member, data in members:
                if member.name == "manifest.json":
                    value = change(json.loads(data))
                    data = value if isinstance(value, bytes) else json.dumps(value).encode()
                    member.size = len(data)
                yield member, data
        return edit

    rebuild("cale-absolută", lambda m: [*m, info("/etc/passwd", b"x")])
    rebuild("cale-cu-puncte", lambda m: [*m, info("uploads/../x", b"x")])
    rebuild("fișier-neașteptat", lambda m: [*m, info("altceva.txt", b"x")])
    rebuild("cale-adâncă", lambda m: [*m, info("manifest.json/x", b"x")])
    rebuild("link-simbolic", lambda m: [*m, info("uploads/link", kind=tarfile.SYMTYPE, link="/etc")])
    rebuild("duplicat", lambda m: [*m, info("uploads/1/Ședință/notițe.txt", b"dublu")])
    rebuild("bară-inversă", lambda m: [*m, info("uploads\\x", b"x")])
    rebuild("fără-manifest", lambda m: [x for x in m if x[0].name != "manifest.json"])
    rebuild("manifest-json-greșit", manifest_edit(lambda v: b"{nu e json"))
    rebuild("manifest-listă", manifest_edit(lambda v: [1, 2]))
    rebuild("manifest-alt-serviciu", manifest_edit(lambda v: {**v, "service": "Altceva"}))
    rebuild("manifest-cheie-lipsă", lambda m: [x for x in manifest_edit(
        lambda v: v)(m) if x[0].name != "message-encryption-key"])
    rebuild("manifest-fără-cheie-dar-mesaje", lambda m: [x for x in manifest_edit(
        lambda v: {**v, "message_encryption_key_included": False})(m) if x[0].name != "message-encryption-key"])
    rebuild("cheie-invalidă", lambda m: [(x[0], x[1]) if x[0].name != "message-encryption-key"
                                         else info("message-encryption-key", b"scurt")[::1] for x in m])
    rebuild("fără-uploads", lambda m: [x for x in m if not x[0].name.startswith("uploads")])
    rebuild("fără-bază", lambda m: [x for x in m if x[0].name != "cloud-in-buzunar.sqlite3"])
    rebuild("bază-coruptă", lambda m: [(x[0], x[1]) if x[0].name != "cloud-in-buzunar.sqlite3"
                                       else info("cloud-in-buzunar.sqlite3", b"nu e sqlite" * 50) for x in m])
    plain = work / "nu-e-gzip.tar.gz"
    plain.write_bytes(b"acesta nu este un fisier gzip" * 20)
    variants["nu-e-gzip"] = plain
    empty_db = work / "fara-users.sqlite3"
    sqlite3.connect(empty_db).execute("CREATE TABLE altceva (x)").connection.commit()
    rebuild("fără-users", lambda m: [(x[0], x[1]) if x[0].name != "cloud-in-buzunar.sqlite3"
                                     else info("cloud-in-buzunar.sqlite3", empty_db.read_bytes()) for x in m])
    return variants


def main():
    root = Path(tempfile.mkdtemp(prefix="compare-backup-"))
    try:
        template = make_template(root)

        # 1. Crearea: aceeași instalare, câte un backup în fiecare variantă.
        py_home, rs_home = fresh(root, template, "create")
        py, rs = run("py", py_home, "backup", "create"), run("rs", rs_home, "backup", "create")
        check("creare: ieșire", (py[0], normalize(py[1], py_home)), (rs[0], normalize(rs[1], rs_home)))
        py_archive = next((py_home / "cloud-in-buzunar-data" / "backups").glob("cloud-in-buzunar-*.tar.gz"))
        rs_archive = next((rs_home / "cloud-in-buzunar-data" / "backups").glob("cloud-in-buzunar-*.tar.gz"))
        check("creare: structura arhivei", archive_shape(py_archive), archive_shape(rs_archive))
        with tarfile.open(py_archive) as a, tarfile.open(rs_archive) as b:
            pm, rm = (json.loads(x.extractfile("manifest.json").read()) for x in (a, b))
            check("creare: manifest", normalize(json.dumps(pm, sort_keys=True), py_home),
                  normalize(json.dumps(rm, sort_keys=True), rs_home))
            check("creare: permisiuni", sorted((m.name, m.mode) for m in a.getmembers() if m.name.startswith("uploads")),
                  sorted((m.name, m.mode) for m in b.getmembers() if m.name.startswith("uploads")))
            for x, folder in ((a, root / "py-db"), (b, root / "rs-db")):
                x.extract("cloud-in-buzunar.sqlite3", folder, filter="data")
        check("creare: conținutul bazei", list(sqlite3.connect(root / "py-db" / "cloud-in-buzunar.sqlite3").iterdump()),
              list(sqlite3.connect(root / "rs-db" / "cloud-in-buzunar.sqlite3").iterdump()))
        check("creare: fișier SHA-256", normalize((py_archive.parent / f"{py_archive.name}.sha256").read_text(), py_home),
              normalize((rs_archive.parent / f"{rs_archive.name}.sha256").read_text(), rs_home))
        check("creare: permisiuni fișiere", [oct(p.stat().st_mode & 0o777) for p in (py_archive, py_archive.parent)],
              [oct(p.stat().st_mode & 0o777) for p in (rs_archive, rs_archive.parent)])
        for keep in ("2", "0"):
            py, rs = run("py", py_home, "backup", "create", "--keep", keep), run("rs", rs_home, "backup", "create", "--keep", keep)
            check(f"creare --keep {keep}", (py[0] == 0, state(py_home)["backups"]), (rs[0] == 0, state(rs_home)["backups"]))
        py, rs = run("py", py_home, "backup", "list"), run("rs", rs_home, "backup", "list")
        check("listă", (py[0], normalize(re.sub(r"\d+\.\d\d MB", "N MB", py[1]), py_home)),
              (rs[0], normalize(re.sub(r"\d+\.\d\d MB", "N MB", rs[1]), rs_home)))

        # 2. Verificarea, încrucișat: fiecare arhivă verificată de ambele implementări.
        for label, archive in (("backup Python", py_archive), ("backup Rust", rs_archive)):
            homes = fresh(root, template, f"verify-{label[-4:]}")
            name = install_archive(homes[0], archive)
            install_archive(homes[1], archive)
            py, rs = run("py", homes[0], "backup", "verify", name), run("rs", homes[1], "backup", "verify", name)
            check(f"verificare {label}", (py[0], py[1]), (rs[0], rs[1]))
        homes = fresh(root, template, "verify-names")
        for name in ("nume-gresit.tar.gz", "cloud-in-buzunar-20260101T000000000000Z.tar.gz", " ../x"):
            py, rs = run("py", homes[0], "backup", "verify", name), run("rs", homes[1], "backup", "verify", name)
            check(f"verificare nume {name!r}", (py[0], py[1]), (rs[0], rs[1]))
        name = install_archive(homes[0], py_archive, checksum=False)
        install_archive(homes[1], py_archive, checksum=False)
        py, rs = run("py", homes[0], "backup", "verify", name), run("rs", homes[1], "backup", "verify", name)
        check("verificare fără SHA-256", (py[0], py[1]), (rs[0], rs[1]))
        for home in homes:
            (home / "cloud-in-buzunar-data" / "backups" / f"{name}.sha256").write_text(f"{'0' * 64}  {name}\n")
        py, rs = run("py", homes[0], "backup", "verify", name), run("rs", homes[1], "backup", "verify", name)
        check("verificare SHA-256 greșit", (py[0], py[1]), (rs[0], rs[1]))
        for home in homes:
            (home / "cloud-in-buzunar-data" / "backups" / f"{name}.sha256").write_text("nu e un checksum\n")
        py, rs = run("py", homes[0], "backup", "verify", name), run("rs", homes[1], "backup", "verify", name)
        check("verificare SHA-256 invalid", (py[0], py[1]), (rs[0], rs[1]))
        work = root / "variante"
        work.mkdir()
        for index, (label, archive) in enumerate(tampered_backups(work, py_archive).items()):
            name = f"cloud-in-buzunar-20260101T0000000000{index:02d}Z.tar.gz"
            for home in homes:
                install_archive(home, archive, name)
            py, rs = run("py", homes[0], "backup", "verify", name), run("rs", homes[1], "backup", "verify", name)
            check(f"verificare {label}", (py[0], py[1].replace(name, "N")), (rs[0], rs[1].replace(name, "N")))

        # 3. Restaurarea: aceeași arhivă, peste o instalare modificată după backup.
        for label, archive in (("backup Python", py_archive), ("backup Rust", rs_archive)):
            homes = fresh(root, template, f"restore-{label[-4:]}")
            for home in homes:
                name = install_archive(home, archive)
                data = home / "cloud-in-buzunar-data"
                connection = sqlite3.connect(data / "cloud-in-buzunar.sqlite3")
                connection.execute("DELETE FROM private_messages")
                connection.execute("INSERT INTO users (username, password_hash, role, created_at) VALUES ('nou', 'z', 'user', 'x')")
                connection.commit()
                connection.close()
                (data / "uploads" / "1" / "nou.txt").write_text("adăugat după backup")
                shutil.rmtree(data / "uploads" / "2")
                (data / "message-encryption-key").write_bytes(b"alta-cheie")
            py = run("py", homes[0], "backup", "restore", name, "--yes", "--no-reload")
            rs = run("rs", homes[1], "backup", "restore", name, "--yes", "--no-reload")
            check(f"restaurare {label}: ieșire", (py[0], normalize(py[1], homes[0])), (rs[0], normalize(rs[1], homes[1])))
            check(f"restaurare {label}: stare", state(homes[0]), state(homes[1]))
            lock = homes[1] / "cloud-in-buzunar-data" / "runtime" / "backup-restore.lock"
            check(f"restaurare {label}: zăvor eliberat", False, lock.exists())
        homes = fresh(root, template, "restore-cancel")
        for home in homes:
            name = install_archive(home, py_archive)
        py = run("py", homes[0], "backup", "restore", name, stdin="nu\n")
        rs = run("rs", homes[1], "backup", "restore", name, stdin="nu\n")
        check("restaurare anulată", (py[0], py[1], state(homes[0])), (rs[0], rs[1], state(homes[1])))
        for home in homes:
            runtime = home / "cloud-in-buzunar-data" / "runtime"
            runtime.mkdir(exist_ok=True)
            (runtime / "backup-restore.lock").write_text(json.dumps({"pid": os.getpid(), "started_at": "x"}))
        py = run("py", homes[0], "backup", "restore", name, "--yes", "--no-reload")
        rs = run("rs", homes[1], "backup", "restore", name, "--yes", "--no-reload")
        check("restaurare cu zăvor activ", (py[0], py[1]), (rs[0], rs[1]))

        # 4. Migrarea: export (cu opțiuni), verificare încrucișată, variante stricate și import.
        exports = {}
        for options in ([], ["--include-media", "--include-models", "--include-recordings"]):
            homes = fresh(root, template, f"export-{len(options)}")
            outputs = []
            for kind, home in zip(("py", "rs"), homes):
                output = home / "cloud-in-buzunar-migrations" / "cloud-in-buzunar-migration-20260101T000000Z.tar.gz"
                outputs.append((run(kind, home, "migrate", "export", "--output", str(output), *options), output))
            (py, py_out), (rs, rs_out) = outputs
            check(f"export {options}: ieșire", (py[0], normalize(py[1], homes[0]), py[2]), (rs[0], normalize(rs[1], homes[1]), rs[2]))
            shapes = []
            for output in (py_out, rs_out):
                with tarfile.open(output) as archive:
                    manifest = json.loads(archive.extractfile("manifest.json").read())
                    shapes.append(([(m.name, m.type, m.mode, m.uid) for m in archive.getmembers()],
                                   [(f["path"] if "core/" not in f["path"] else normalize(f["path"], Path("/")),
                                     f["size"] if "core/" not in f["path"] else None,
                                     f["sha256"] if "core/" not in f["path"] else None) for f in manifest["files"]],
                                   manifest["optional_content"], sorted(manifest)))
            shapes[0] = (sorted((normalize(n, Path("/")), t, m, u) for n, t, m, u in shapes[0][0]), *shapes[0][1:])
            shapes[1] = (sorted((normalize(n, Path("/")), t, m, u) for n, t, m, u in shapes[1][0]), *shapes[1][1:])
            check(f"export {options}: arhiva", shapes[0], shapes[1])
            py = run("py", homes[0], "migrate", "export", "--output", str(py_out))
            rs = run("rs", homes[1], "migrate", "export", "--output", str(rs_out))
            check(f"export {options}: destinație existentă", (py[0], normalize(py[2], homes[0])), (rs[0], normalize(rs[2], homes[1])))
            exports[len(options)] = (py_out, rs_out)
        homes = fresh(root, template, "migrate-verify")
        for label, archive in (("Python", exports[3][0]), ("Rust", exports[3][1])):
            target = []
            for home in homes:
                folder = home / "cloud-in-buzunar-migrations"
                folder.mkdir(exist_ok=True)
                shutil.copy(archive, folder / archive.name)
                target.append(folder / archive.name)
            py, rs = run("py", homes[0], "migrate", "verify", str(target[0])), run("rs", homes[1], "migrate", "verify", str(target[1]))
            check(f"verificare migrare {label}", (py[0], normalize(py[1], homes[0])), (rs[0], normalize(rs[1], homes[1])))
        good = exports[3][0]

        def migration_variant(label, edit_members=None, edit_manifest=None):
            out = work / f"migrare-{label}.tar.gz"
            with tarfile.open(good, "r:gz") as source, tarfile.open(out, "w:gz") as target:
                members = [(m, source.extractfile(m).read()) for m in source.getmembers()]
                if edit_manifest:
                    for i, (m, data) in enumerate(members):
                        if m.name == "manifest.json":
                            value = edit_manifest(json.loads(data))
                            data = value if isinstance(value, bytes) else json.dumps(value).encode()
                            m.size = len(data)
                            members[i] = (m, data)
                if edit_members:
                    members = edit_members(members)
                for m, data in members:
                    target.addfile(m, io.BytesIO(data))
            return out

        def extra(name, data=b"x"):
            member = tarfile.TarInfo(name)
            member.size = len(data)
            return member, data

        variants = {
            "fără manifest": migration_variant("a", lambda m: [x for x in m if x[0].name != "manifest.json"]),
            "format greșit": migration_variant("b", edit_manifest=lambda v: {**v, "format": "altul"}),
            "versiune true": migration_variant("c", edit_manifest=lambda v: {**v, "version": True}),
            "versiune 2": migration_variant("d", edit_manifest=lambda v: {**v, "version": 2}),
            "opțional greșit": migration_variant("e", edit_manifest=lambda v: {**v, "optional_content": {"media": 1}}),
            "media nedeclarată": migration_variant("f", edit_manifest=lambda v: {**v, "optional_content": {
                **v["optional_content"], "media": False}}),
            "fișier în plus": migration_variant("g", lambda m: [*m, extra("payload/altceva/x")]),
            "fișier lipsă": migration_variant("h", lambda m: [x for x in m if "media/" not in x[0].name]),
            "checksum greșit": migration_variant("i", lambda m: [(x[0], x[1]) if "models/" not in x[0].name
                                                                 else (x[0], b"Z" * len(x[1])) for x in m]),
            "traversare": migration_variant("j", lambda m: [*m, extra("payload/../../x")]),
            "în afara payload": migration_variant("k", lambda m: [*m, extra("altceva")]),
            "metadate greșite": migration_variant("l", edit_manifest=lambda v: {**v, "files": [
                {**v["files"][0], "size": -1}, *v["files"][1:]]}),
            "manifest invalid": migration_variant("m", edit_manifest=lambda v: b"\xff\xfe nu e json"),
            "fără backup principal": migration_variant("n", lambda m: [x for x in m if ".tar.gz" not in x[0].name or
                                                                       x[0].name == "manifest.json"],
                                                       lambda v: {**v, "files": [f for f in v["files"] if ".tar.gz" not in f["path"]]}),
        }
        plain = work / "migrare-nu-gzip.tar.gz"
        plain.write_bytes(b"nu e gzip" * 30)
        variants["nu e gzip"] = plain
        for label, archive in variants.items():
            py, rs = run("py", homes[0], "migrate", "verify", str(archive)), run("rs", homes[1], "migrate", "verify", str(archive))
            check(f"verificare migrare {label}", (py[0], py[2]), (rs[0], rs[2]))
        for label, archive in (("Python", exports[3][0]), ("Rust", exports[3][1])):
            homes = fresh(root, template, f"import-{label}")
            names = []
            for home in homes:
                data = home / "cloud-in-buzunar-data"
                shutil.rmtree(data / "media")
                (data / "models" / "alt.gguf").write_bytes(b"alt model")
                (data / "flask-secret-key").write_bytes(b"alta cheie de sesiune")
                folder = home / "cloud-in-buzunar-migrations"
                folder.mkdir(exist_ok=True)
                shutil.copy(archive, folder / archive.name)
                names.append(folder / archive.name)
            py = run("py", homes[0], "migrate", "import", str(names[0]), "--yes", "--confirm", archive.name)
            rs = run("rs", homes[1], "migrate", "import", str(names[1]), "--yes", "--confirm", archive.name)
            check(f"import {label}: ieșire", (py[0], normalize(py[1], homes[0]), py[2]), (rs[0], normalize(rs[1], homes[1]), rs[2]))
            check(f"import {label}: stare", state(homes[0]), state(homes[1]))
            py = run("py", homes[0], "migrate", "import", str(names[0]), "--yes", "--confirm", "alt-nume")
            rs = run("rs", homes[1], "migrate", "import", str(names[1]), "--yes", "--confirm", "alt-nume")
            check(f"import {label}: confirmare greșită", (py[0], py[2]), (rs[0], rs[2]))
    finally:
        shutil.rmtree(root, ignore_errors=True)
    print(f"Rezultat: {'identic' if not failures else f'{len(failures)} diferențe'}")
    return 1 if failures else 0


if __name__ == "__main__":
    BINARY = sys.argv[1]
    sys.exit(main())
