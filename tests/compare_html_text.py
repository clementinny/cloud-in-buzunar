"""Compară textul vizibil calculat de Rust (`cloud-server html-text`) cu
`normalize_page_content` din app/web_watchers.py: cazuri scrise de mână, fragmente HTML
aleatoare și câteva pagini reale. Folosire: python tests/compare_html_text.py BINAR"""
import random
import subprocess
import sys
import urllib.request
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from app.web_watchers import normalize_page_content  # noqa: E402

TOKENS = [
    "<", ">", "</", "<!--", "-->", "--!>", "<!-->", "<!", "<?", "?>", "&", "&amp;", "&#", "&#x41;", "&#65", "&lt",
    "&notit;", "&nbsp;", "&NotNestedLessLess;", "&amp", "&#128;", "&#0;", "&#xD800;", "&#99999999999;", "&ampx",
    "<script>", "</script>", "</script ", "<SCRIPT type=x>", "</ScRiPt>", "<style>", "</STYLE >", "<title>",
    "</title>", "<textarea>", "</textarea x>", "<svg>", "</svg>", "<noscript>", "</noscript>", "<template>",
    "</template>", "<plaintext>", "<xmp>", "</xmp>", "<iframe>", "</iframe>", "<a href='", "'", '"', "=", " ", "\n",
    "\t", "\x0c", "\r", "\x0b", "/", "/>", "<br/>", "<br />", "<div class=x>", "<div a=\"b\" c>", "<p a = 'x>y'>",
    "text", "ș", "Σ", "ſcript", "\u00a0", "\u2003", "\x1c", "<![CDATA[", "]]>", "<!DOCTYPE html>", "<!doctype",
    "<html>", "</html>", "x", "<b", "</b", "</ b>", "</>", "</1>", "<1>", "<a/b>", "<a b=c/>", "<img src=x/ >",
    "<a\tb='1'\nc=\"2\">", "<a b='1'c>", "<a =x>", "<a b= >", "<a b=\"unterminated", "<?php echo 1 ?>", "😀",
]

MANUAL = [
    ("<p>Salut <b>lume</b><script>x<y</script> 5<6 &amp; gata</p>", "text/html"),
    ("<title>A &amp; B</title><style>p{}</style>text", "text/html"),
    ("  unu\n\tdoi  ", "text/plain"),
    ("<html><a href=\"x>y\">z</a><!-- c --> w", ""),
    ("<div a='b>c", "text/html"),
    ("<html><body><p>Preț: 10&nbsp;lei&euro;</p><noscript>ascuns</noscript></body></html>", "text/html; charset=utf-8"),
    ("<svg><text>nu</text></svg>după<template><p>t</p></template>", "text/html"),
    ("<textarea><b>&lt;bold&gt;</b></textarea>după", "text/html"),
    ("<plaintext><p>tot &amp; textul", "text/html"),
    ("a<!---->b<!-- x --!>c<!--->d<!-->e", "text/html"),
    ("<!DOCTYPE html><html lang=ro>Bună ziua", ""),
    ("text <b", "text/html"),
    ("text </", "text/html"),
    ("text </x", "text/html"),
    ("text </ x", "text/html"),
    ("<script>neterminat", "text/html"),
    ("<title>neterminat &amp; x", "text/html"),
    ("&notin; &notit; &amp &AMP; &#x110000; &#x80; &#0; &#65;&#x42", "text/html"),
    ("{\"a\": \"<b>json</b>\"}", "application/json"),
    ("<p>Σ ΣΑΣ</p>", "text/html"),
]


def rust(binary, text, kind):
    return subprocess.run([binary, "html-text", kind], input=text.encode("utf-8", "surrogatepass"),
                          capture_output=True, check=True).stdout.decode("utf-8")


def main():
    binary = sys.argv[1]
    cases = list(MANUAL)
    rng = random.Random(8)
    for _ in range(4000):
        text = "".join(rng.choice(TOKENS) for _ in range(rng.randint(1, 40)))
        cases.append((text, rng.choice(["text/html", "", "text/plain"])))
    for url in ("https://example.com/", "https://ro.wikipedia.org/wiki/Bucure%C8%99ti", "https://www.python.org/",
                "https://www.kernel.org/", "https://news.ycombinator.com/"):
        try:
            request = urllib.request.Request(url, headers={"User-Agent": "CloudInBuzunar-Watcher/1.0"})
            with urllib.request.urlopen(request, timeout=20) as response:
                charset = response.headers.get_content_charset() or "utf-8"
                cases.append((response.read(1_000_001).decode(charset, errors="replace"), response.headers.get_content_type()))
                print("pagină reală:", url, len(cases[-1][0]))
        except Exception as error:  # noqa: BLE001
            print("pagină indisponibilă:", url, error)
    failures = 0
    for text, kind in cases:
        if "\ud800" <= max(text, default=" ") and any(0xD800 <= ord(c) <= 0xDFFF for c in text):
            continue
        expected = normalize_page_content(text, kind)
        actual = rust(binary, text, kind)
        if expected != actual:
            failures += 1
            if failures <= 15:
                print("DIFERIT", repr(kind), repr(text[:300]))
                print("   py:", repr(expected[:300]))
                print("   rs:", repr(actual[:300]))
    print(f"Rezultat: {len(cases) - failures}/{len(cases)} identice")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
