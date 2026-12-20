//! Textul vizibil al unei pagini, identic cu `normalize_page_content` din app/web_watchers.py:
//! port al `html.parser.HTMLParser` din Python 3.14 (convert_charrefs=True, scripting=False),
//! cu `VisibleTextParser` (ascunde script, style, noscript, template, svg), `html.unescape`,
//! `\s+` → spațiu și `strip()`. Hash-ul textului trebuie să rămână identic cu cel calculat de
//! Python, altfel ar apărea alerte false „pagină modificată”.

use crate::html_tables::{CASEFOLD, ENTITIES, INVALID_CHARREFS, INVALID_CODEPOINTS, LOWER, SPACES};

fn table<'a>(entries: &'a [(u32, &'a str)], c: char) -> Option<&'a str> {
    entries.binary_search_by_key(&(c as u32), |(k, _)| *k).ok().map(|i| entries[i].1)
}

/// `str.isspace()`.
pub(crate) fn is_space(c: char) -> bool {
    SPACES.binary_search(&(c as u32)).is_ok()
}

/// `str.lower()` (fără regula sigmei finale, nefolosită aici).
pub(crate) fn lower(text: &str) -> String {
    text.chars().fold(String::with_capacity(text.len()), |mut out, c| {
        match table(LOWER, c) {
            Some(mapped) => out.push_str(mapped),
            None => out.push(c),
        }
        out
    })
}

/// `str.casefold()`.
pub(crate) fn casefold(text: &str) -> String {
    text.chars().fold(String::with_capacity(text.len()), |mut out, c| {
        match table(CASEFOLD, c).or_else(|| table(LOWER, c)) {
            Some(mapped) => out.push_str(mapped),
            None => out.push(c),
        }
        out
    })
}

/// `str.strip()`.
pub(crate) fn strip(text: &str) -> &str {
    text.trim_matches(is_space)
}

fn entity(name: &str) -> Option<&'static str> {
    ENTITIES.binary_search_by(|(k, _)| k.cmp(&name)).ok().map(|i| ENTITIES[i].1)
}

/// `html.unescape()`.
pub(crate) fn unescape(text: &str) -> String {
    if !text.contains('&') {
        return text.to_owned();
    }
    let chars: Vec<char> = text.chars().collect();
    let n = chars.len();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < n {
        if chars[i] != '&' {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        let start = i + 1;
        // `#[0-9]+;?` | `#[xX][0-9a-fA-F]+;?`
        if start < n && chars[start] == '#' {
            let (digits_from, hex) = match chars.get(start + 1) {
                Some('x' | 'X') if chars.get(start + 2).is_some_and(char::is_ascii_hexdigit) => (start + 2, true),
                Some(c) if c.is_ascii_digit() => (start + 1, false),
                _ => {
                    out.push('&');
                    i += 1;
                    continue;
                }
            };
            let mut end = digits_from;
            while end < n && if hex { chars[end].is_ascii_hexdigit() } else { chars[end].is_ascii_digit() } {
                end += 1;
            }
            let digits: String = chars[digits_from..end].iter().collect();
            if end < n && chars[end] == ';' {
                end += 1;
            }
            let number = u64::from_str_radix(digits.trim_start_matches('0'), if hex { 16 } else { 10 })
                .unwrap_or(if digits.trim_start_matches('0').is_empty() { 0 } else { u64::MAX });
            let replaced = if let Some(mapped) = u32::try_from(number).ok().and_then(|n| {
                INVALID_CHARREFS.binary_search_by_key(&n, |(k, _)| *k).ok().map(|i| INVALID_CHARREFS[i].1)
            }) {
                mapped.to_owned()
            } else if (0xD800..=0xDFFF).contains(&number) || number > 0x10FFFF {
                "\u{FFFD}".to_owned()
            } else if INVALID_CODEPOINTS.binary_search(&(number as u32)).is_ok() {
                String::new()
            } else {
                char::from_u32(number as u32).map(String::from).unwrap_or_else(|| "\u{FFFD}".to_owned())
            };
            out.push_str(&replaced);
            i = end;
            continue;
        }
        // `[^\t\n\f <&#;]{1,32};?`
        let mut end = start;
        while end < n && end - start < 32 && !matches!(chars[end], '\t' | '\n' | '\x0c' | ' ' | '<' | '&' | '#' | ';') {
            end += 1;
        }
        if end == start {
            out.push('&');
            i += 1;
            continue;
        }
        if end < n && chars[end] == ';' {
            end += 1;
        }
        let name: String = chars[start..end].iter().collect();
        if let Some(value) = entity(&name) {
            out.push_str(value);
        } else {
            let found = (2..end - start).rev().find_map(|x| {
                let prefix: String = chars[start..start + x].iter().collect();
                entity(&prefix).map(|value| (value, x))
            });
            match found {
                Some((value, x)) => {
                    out.push_str(value);
                    out.extend(&chars[start + x..end]);
                }
                None => {
                    out.push('&');
                    out.push_str(&name);
                }
            }
        }
        i = end;
    }
    out
}

const HIDDEN: [&str; 5] = ["script", "style", "noscript", "template", "svg"];
const RAWTEXT: [&str; 6] = ["script", "style", "xmp", "iframe", "noembed", "noframes"];

struct Parser {
    r: Vec<char>,
    cdata: Option<Vec<char>>,
    plaintext: bool,
    escapable: bool,
    hidden: usize,
    parts: Vec<String>,
}

fn ws(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\r' | '\x0c' | ' ')
}

/// `[^\t\n\r\f />]`
fn name_char(c: char) -> bool {
    !ws(c) && c != '/' && c != '>'
}

/// `[^\t\n\r\f /=>]`
fn attr_char(c: char) -> bool {
    name_char(c) && c != '='
}

impl Parser {
    fn at(&self, k: usize) -> Option<char> {
        self.r.get(k).copied()
    }

    fn starts(&self, k: usize, prefix: &str) -> bool {
        prefix.chars().enumerate().all(|(o, c)| self.at(k + o) == Some(c))
    }

    fn find(&self, from: usize, c: char) -> Option<usize> {
        self.r.get(from..)?.iter().position(|&x| x == c).map(|p| from + p)
    }

    fn find_str(&self, from: usize, needle: &str) -> Option<usize> {
        (from..self.r.len()).find(|&k| self.starts(k, needle))
    }

    fn data(&mut self, text: String) {
        if self.hidden == 0 {
            self.parts.push(text);
        }
    }

    fn data_range(&mut self, from: usize, to: usize, unescaped: bool) {
        let raw: String = self.r[from..to].iter().collect();
        let text = if unescaped { unescape(&raw) } else { raw };
        self.data(text);
    }

    fn start_tag(&mut self, tag: &str) {
        if HIDDEN.contains(&casefold(tag).as_str()) {
            self.hidden += 1;
        }
    }

    fn end_tag(&mut self, tag: &str) {
        if HIDDEN.contains(&casefold(tag).as_str()) && self.hidden > 0 {
            self.hidden -= 1;
        }
    }

    /// Valoarea `[ws]*=[ws]*('…'|"…"|(?!['"])[^>ws]*)`, cu revenirea motorului `re`.
    fn value_group(&self, k: usize) -> Option<usize> {
        let mut a = k;
        while self.at(a).is_some_and(ws) {
            a += 1;
        }
        if self.at(a) != Some('=') {
            return None;
        }
        let equals_end = a + 1;
        let mut b = equals_end;
        while self.at(b).is_some_and(ws) {
            b += 1;
        }
        let value_at = |p: usize| -> Option<usize> {
            match self.at(p) {
                Some(q @ ('\'' | '"')) => self.find(p + 1, q).map(|e| e + 1),
                _ => {
                    let mut e = p;
                    while self.at(e).is_some_and(|c| c != '>' && !ws(c)) {
                        e += 1;
                    }
                    Some(e)
                }
            }
        };
        if let Some(end) = value_at(b) {
            return Some(end);
        }
        // Spațiul dinaintea ghilimelei neînchise devine o valoare goală.
        (b > equals_end).then(|| b - 1)
    }

    fn lookbehind(&self, k: usize) -> bool {
        k > 0 && matches!(self.r[k - 1], '\'' | '"' | '\t' | '\n' | '\r' | '\x0c' | ' ' | '/')
    }

    /// `locatetagend.match(rawdata, p).end()`
    fn locate_tag_end(&self, p: usize) -> usize {
        let mut k = p + 1;
        while self.at(k).is_some_and(name_char) {
            k += 1;
        }
        while self.at(k).is_some_and(|c| ws(c) || c == '/') {
            k += 1;
        }
        while self.lookbehind(k) && self.at(k).is_some_and(name_char) {
            k += 1;
            while self.at(k).is_some_and(attr_char) {
                k += 1;
            }
            if let Some(end) = self.value_group(k) {
                k = end;
            }
            while self.at(k).is_some_and(|c| ws(c) || c == '/') {
                k += 1;
            }
        }
        if self.at(k) == Some('>') {
            k += 1;
        }
        k
    }

    fn slash_space(&self, k: usize) -> bool {
        match self.at(k) {
            Some(c) if ws(c) => true,
            Some('/') => self.at(k + 1) != Some('>'),
            _ => false,
        }
    }

    /// `tagfind_tolerant.match(rawdata, p)`: (sfârșitul numelui, sfârșitul potrivirii).
    fn tag_find(&self, p: usize) -> (usize, usize) {
        let mut k = p + 1;
        while self.at(k).is_some_and(name_char) {
            k += 1;
        }
        let name_end = k;
        while self.slash_space(k) {
            k += 1;
        }
        (name_end, k)
    }

    /// `attrfind_tolerant.match(rawdata, k).end()`
    fn attr_find(&self, k: usize) -> Option<usize> {
        if !(self.lookbehind(k) && self.at(k).is_some_and(name_char)) {
            return None;
        }
        let mut k = k + 1;
        while self.at(k).is_some_and(attr_char) {
            k += 1;
        }
        if let Some(end) = self.value_group(k) {
            k = end;
        }
        while self.slash_space(k) {
            k += 1;
        }
        Some(k)
    }

    fn tag_name(&self, from: usize, to: usize) -> String {
        lower(&self.r[from..to].iter().collect::<String>())
    }

    fn parse_starttag(&mut self, i: usize) -> Option<usize> {
        let endpos = self.locate_tag_end(i + 1);
        if self.r[endpos - 1] != '>' {
            return None;
        }
        let (name_end, mut k) = self.tag_find(i + 1);
        let tag = self.tag_name(i + 1, name_end);
        while k < endpos {
            match self.attr_find(k) {
                Some(end) => k = end,
                None => break,
            }
        }
        let rest: String = if k < endpos { self.r[k..endpos].iter().collect() } else { String::new() };
        let end = strip(&rest);
        if end != ">" && end != "/>" {
            self.data_range(i, endpos, false);
            return Some(endpos);
        }
        self.start_tag(&tag);
        if end.ends_with("/>") {
            self.end_tag(&tag);
        } else if RAWTEXT.contains(&tag.as_str()) || tag == "plaintext" {
            self.set_cdata(&tag, false);
        } else if tag == "textarea" || tag == "title" {
            self.set_cdata(&tag, true);
        }
        Some(endpos)
    }

    fn set_cdata(&mut self, tag: &str, escapable: bool) {
        self.plaintext = tag == "plaintext";
        self.cdata = Some(tag.chars().collect());
        self.escapable = escapable;
    }

    /// `</tag(?=[\t\n\r\f />])`, fără diferență între litere mari și mici (ASCII).
    fn search_close(&self, from: usize) -> Option<usize> {
        let tag = self.cdata.as_ref()?;
        if self.plaintext {
            return Some(self.r.len());
        }
        (from..self.r.len()).find(|&k| {
            self.starts(k, "</")
                && tag.iter().enumerate().all(|(o, t)| self.at(k + 2 + o).is_some_and(|c| c.to_ascii_lowercase() == *t))
                && self.at(k + 2 + tag.len()).is_some_and(|c| ws(c) || c == '/' || c == '>')
        })
    }

    fn parse_endtag(&mut self, i: usize) -> Option<usize> {
        self.find(i + 2, '>')?;
        if !self.at(i + 2).is_some_and(|c| c.is_ascii_alphabetic()) {
            if self.at(i + 2) == Some('>') {
                return Some(i + 3);
            }
            return self.find(i + 2, '>').map(|p| p + 1);
        }
        let j = self.locate_tag_end(i + 2);
        if self.r[j - 1] != '>' {
            return None;
        }
        let (name_end, _) = self.tag_find(i + 2);
        let tag = self.tag_name(i + 2, name_end);
        self.end_tag(&tag);
        self.cdata = None;
        self.plaintext = false;
        self.escapable = true;
        Some(j)
    }

    fn parse_comment(&self, i: usize) -> Option<usize> {
        let close = (i + 4..self.r.len()).find_map(|k| {
            if self.starts(k, "-->") {
                Some(k + 3)
            } else if self.starts(k, "--!>") {
                Some(k + 4)
            } else {
                None
            }
        });
        close.or_else(|| match (self.at(i + 4), self.at(i + 5)) {
            (Some('>'), _) => Some(i + 5),
            (Some('-'), Some('>')) => Some(i + 6),
            _ => None,
        })
    }

    fn parse_declaration(&self, i: usize) -> Option<usize> {
        if self.starts(i, "<![CDATA[") {
            return self.find_str(i + 9, "]]>").map(|j| j + 3);
        }
        let doctype = "<!doctype".chars().enumerate().all(|(o, c)| self.at(i + o).is_some_and(|x| lower(&x.to_string()) == c.to_string()));
        if doctype {
            return self.find(i + 9, '>').map(|p| p + 1);
        }
        self.find(i + 2, '>').map(|p| p + 1)
    }

    fn run(&mut self) {
        let n = self.r.len();
        let mut i = 0;
        while i < n {
            let j = if self.cdata.is_none() {
                self.find(i, '<').unwrap_or(n)
            } else {
                match self.search_close(i) {
                    Some(j) => j,
                    None => break,
                }
            };
            if i < j {
                self.data_range(i, j, self.escapable);
            }
            i = j;
            if i == n {
                break;
            }
            let letter = self.at(i + 1).is_some_and(|c| c.is_ascii_alphabetic());
            let k = if letter {
                self.parse_starttag(i)
            } else if self.starts(i, "</") {
                self.parse_endtag(i)
            } else if self.starts(i, "<!--") {
                self.parse_comment(i)
            } else if self.starts(i, "<?") {
                self.find(i + 2, '>').map(|p| p + 1)
            } else if self.starts(i, "<!") {
                self.parse_declaration(i)
            } else {
                self.data("<".to_owned());
                Some(i + 1)
            };
            i = match k {
                Some(k) => k,
                None => {
                    // Construcție neterminată la sfârșitul textului (`close()`).
                    if !letter && self.starts(i, "</") && i + 2 == n {
                        self.data("</".to_owned());
                    }
                    n
                }
            };
        }
        if i < n {
            self.data_range(i, n, self.escapable);
        }
    }
}

/// `normalize_page_content(text, content_type)`.
pub(crate) fn normalize(text: &str, content_type: &str) -> String {
    let head: String = text.chars().take(1000).collect();
    let visible = if casefold(content_type).contains("html") || casefold(&head).contains("<html") {
        let mut parser = Parser {
            r: text.chars().collect(),
            cdata: None,
            plaintext: false,
            escapable: true,
            hidden: 0,
            parts: Vec::new(),
        };
        parser.run();
        parser.parts.join(" ")
    } else {
        text.to_owned()
    };
    let mut out = String::with_capacity(visible.len());
    let mut pending = false;
    for c in visible.chars() {
        if is_space(c) {
            pending = true;
        } else {
            if pending && !out.is_empty() {
                out.push(' ');
            }
            pending = false;
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_python_samples() {
        assert_eq!(unescape("a &amp; b &lt;&#x41;&#65;&notit; &amp &#0; &#x110000; &#128;"), "a & b <AA¬it; & \u{FFFD} \u{FFFD} €");
        assert_eq!(normalize("<p>Salut <b>lume</b><script>x<y</script> 5<6 &amp; gata</p>", "text/html"), "Salut lume 5 < 6 & gata");
        assert_eq!(normalize("<title>A &amp; B</title><style>p{}</style>text", "text/html"), "A & B text");
        assert_eq!(normalize("  unu\n\tdoi  ", "text/plain"), "unu doi");
        assert_eq!(normalize("<html><a href=\"x>y\">z</a><!-- c --> w", ""), "z w");
        assert_eq!(normalize("<div a='b>c", "text/html"), "");
        assert_eq!(casefold("Straße ΣΑΣ"), "strasse σασ");
    }
}
