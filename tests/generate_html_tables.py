"""Generează server/src/html_tables.rs din biblioteca standard Python (entități HTML5,
referințele numerice invalide din html.unescape și excepțiile casefold față de lower)."""
import html
import html.entities
import sys


def literal(text):
    out = []
    for ch in text:
        if ch in '"\\':
            out.append("\\" + ch)
        elif 0x20 <= ord(ch) < 0x7F:
            out.append(ch)
        else:
            out.append("\\u{%x}" % ord(ch))
    return '"' + "".join(out) + '"'


def main():
    lines = ["//! Generat de tests/generate_html_tables.py din Python %s. Nu edita manual." % sys.version.split()[0], ""]
    entities = sorted(html.entities.html5.items())
    lines.append("pub(crate) static ENTITIES: &[(&str, &str)] = &[")
    lines += [f"    ({literal(k)}, {literal(v)})," for k, v in entities]
    lines.append("];")
    invalid = sorted(html._invalid_charrefs.items())
    lines.append("pub(crate) static INVALID_CHARREFS: &[(u32, &str)] = &[")
    lines += [f"    ({k}, {literal(v)})," for k, v in invalid]
    lines.append("];")
    lines.append("pub(crate) static INVALID_CODEPOINTS: &[u32] = &[")
    lines += [f"    {k}," for k in sorted(html._invalid_codepoints)]
    lines.append("];")
    folds = [(cp, chr(cp).casefold()) for cp in range(0x110000)
             if not 0xD800 <= cp <= 0xDFFF and chr(cp).casefold() != chr(cp).lower()]
    lines.append("pub(crate) static CASEFOLD: &[(u32, &str)] = &[")
    lines += [f"    ({cp}, {literal(v)})," for cp, v in folds]
    lines.append("];")
    lowers = [(cp, chr(cp).lower()) for cp in range(0x110000) if not 0xD800 <= cp <= 0xDFFF and chr(cp).lower() != chr(cp)]
    lines.append("/// `str.lower()` pentru fiecare caracter care se schimbă (Python și Rust pot avea versiuni Unicode diferite).")
    lines.append("pub(crate) static LOWER: &[(u32, &str)] = &[")
    lines += [f"    ({cp}, {literal(v)})," for cp, v in lowers]
    lines.append("];")
    spaces = [cp for cp in range(0x110000) if not 0xD800 <= cp <= 0xDFFF and chr(cp).isspace()]
    lines.append("/// `str.isspace()` (și `\\s` din `re` pentru text).")
    lines.append("pub(crate) static SPACES: &[u32] = &[" + ", ".join(map(str, spaces)) + "];")
    sys.stdout.write("\n".join(lines) + "\n")


if __name__ == "__main__":
    main()
