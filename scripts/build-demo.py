#!/usr/bin/env python3
"""Builds the public demo (docs/demo) from the real templates and static files.

    python scripts/build-demo.py            writes docs/demo
    python scripts/build-demo.py --check    fails if docs/demo is not up to date

The pages are the ones the server sends; demo/demo.js answers their requests in the browser.
"""
from pathlib import Path
import re
import shutil
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
PAGES = {
    "index": ("dashboard", "/"), "status": ("system_status.system_status_page", "/status"), "media": ("media.media_page", "/media"),
    "downloads": ("downloads.downloads_page", "/downloads"), "ai": ("ai.ai_page", "/ai"), "messages": ("messaging.messages_page", "/messages"),
    "monitor": ("monitor.monitor_page", "/monitor"), "watchers": ("web_watchers.watchers_page", "/watchers"),
    "mirror": ("mirror", "/mirror"), "photos": ("photos", "/photos"), "day": ("day", "/day"),
    "room": ("room", "/room"), "robot": ("robot", "/robot"),
}
# The camera page needs a phone; its script is left out too.
LEFT_OUT = {"monitor-source.js"}
HEAD = '<meta charset="utf-8">'
INJECTED = '''
    <meta name="description" content="Interactive demo of CloudInBuzunar, a personal cloud that runs on an old Android phone. All data is invented.">
    <script src="demo.js"></script>'''


def page(name):
    html = (ROOT / "app/templates" / f"{name}.html").read_text(encoding="utf-8").replace("\r\n", "\n")
    for other, (endpoint, address) in PAGES.items():
        html = html.replace(f"{{{{ url_for('{endpoint}') }}}}", f"{other}.html").replace(f'href="{address}"', f'href="{other}.html"')
    html = html.replace("{{ url_for('monitor.monitor_source_page') }}", "monitor.html")
    html = re.sub(r"\{\{ url_for\('static', filename='([^']+)'\) \}\}", r"static/\1", html)
    if html.count(HEAD) != 1 or html.count("</head>") != 1:
        raise SystemExit(f"{name}.html: the head is not the expected one")
    html = html.replace(HEAD, HEAD + INJECTED).replace("</head>", '    <link rel="stylesheet" href="demo.css">\n</head>')
    left = re.findall(r"\{\{.*?\}\}|\{%.*?%\}|(?:href|src)=\"/[^\"]*\"", html)
    if left:
        raise SystemExit(f"{name}.html: cannot be shown without a server: {left}")
    return html


def build(target):
    for name in PAGES:
        target.joinpath(f"{name}.html").write_text(page(name), encoding="utf-8", newline="\n")
    texts = [(ROOT / "demo" / name, target / name) for name in ("demo.js", "demo.css")]
    texts += [(path, target / "static" / path.relative_to(ROOT / "app/static")) for path in sorted((ROOT / "app/static").rglob("*.*")) if path.name not in LEFT_OUT]
    for source, copy in texts:
        copy.parent.mkdir(parents=True, exist_ok=True)
        if source.suffix == ".png":
            shutil.copyfile(source, copy)
            continue
        copy.write_text(source.read_text(encoding="utf-8").replace("\r\n", "\n"), encoding="utf-8", newline="\n")
    shutil.copytree(ROOT / "demo/media", target / "media", dirs_exist_ok=True)


def contents(folder):
    return {path.relative_to(folder).as_posix(): path.read_bytes().replace(b"\r\n", b"\n") for path in folder.rglob("*") if path.is_file()}


def main():
    published = ROOT / "docs/demo"
    if sys.argv[1:] == ["--check"]:
        with tempfile.TemporaryDirectory() as folder:
            build(Path(folder))
            fresh, old = contents(Path(folder)), contents(published)
        changed = sorted(name for name in fresh.keys() | old.keys() if fresh.get(name) != old.get(name))
        if changed:
            raise SystemExit(f"docs/demo is out of date ({', '.join(changed[:5])}). Run: python scripts/build-demo.py")
        return
    shutil.rmtree(published, ignore_errors=True)
    published.mkdir(parents=True)
    build(published)
    print(f"{published}: {sum(len(data) for data in contents(published).values()) // 1024} KB")


if __name__ == "__main__":
    main()
