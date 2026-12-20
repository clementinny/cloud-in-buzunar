//! `multipart/form-data` exact ca werkzeug (`sansio/multipart.py` și `http.parse_options_header`),
//! pe corpul scris pe disc: aceleași delimitări (CRLF, LF sau CR), aceleași nume de câmpuri și
//! fișiere (ghilimele, `%22`, `\"`, `filename*=utf-8''…`) și același comportament „silent”:
//! un corp malformat dă un formular gol, ca în Flask (etapa 8g).

use std::{
    collections::HashMap,
    io::{Read, Seek, SeekFrom},
    path::Path,
};

pub(crate) struct Part {
    pub(crate) name: Option<String>,
    pub(crate) filename: Option<String>,
    pub(crate) start: u64,
    pub(crate) end: u64,
    charset: &'static str,
}

#[derive(Default)]
pub(crate) struct Form {
    pub(crate) parts: Vec<Part>,
    texts: HashMap<String, String>,
}

impl Form {
    /// `request.form.get(name)`: prima valoare.
    pub(crate) fn field(&self, name: &str) -> Option<&str> {
        self.texts.get(name).map(String::as_str)
    }

    /// `request.files.get(name)`: primul fișier (parte cu `filename`).
    pub(crate) fn file(&self, name: &str) -> Option<&Part> {
        self.parts.iter().find(|p| p.filename.is_some() && p.name.as_deref() == Some(name))
    }
}

fn read_at(file: &mut std::fs::File, offset: u64, length: usize) -> Option<Vec<u8>> {
    let mut buffer = vec![0u8; length];
    file.seek(SeekFrom::Start(offset)).ok()?;
    let mut filled = 0;
    while filled < length {
        let read = file.read(&mut buffer[filled..]).ok()?;
        if read == 0 {
            break;
        }
        filled += read;
    }
    buffer.truncate(filled);
    Some(buffer)
}

/// `[^\S\n\r]` în modul bytes: spațiu, tab, `\x0b`, `\x0c`.
fn hspace(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | 0x0b | 0x0c)
}

/// Lungimea liniei noi `(?:\r\n|\n|\r)` de la începutul lui `bytes`.
fn line_break(bytes: &[u8]) -> usize {
    match bytes {
        [b'\r', b'\n', ..] => 2,
        [b'\n', ..] | [b'\r', ..] => 1,
        _ => 0,
    }
}

/// `_parameter_key_re` / `_parameter_token_value_re`: caracterele unui token.
fn token(c: char) -> bool {
    c.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~".contains(c)
}

fn percent_unquote(text: &str, latin1: bool) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() + 0 && i + 2 <= bytes.len() - 1 {
            if let Ok(value) = u8::from_str_radix(std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("zz"), 16) {
                out.push(value);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    if latin1 { out.iter().map(|&b| b as char).collect() } else { String::from_utf8_lossy(&out).into_owned() }
}

/// `parse_options_header(value)` din werkzeug: parametrii, cu cheile litere mici.
pub(crate) fn options(value: &str) -> HashMap<String, String> {
    let mut result = HashMap::new();
    let Some((head, rest)) = value.split_once(';') else {
        return result;
    };
    let mut rest = rest.trim();
    if head.trim().is_empty() || rest.is_empty() {
        return result;
    }
    let mut parts: Vec<(String, String)> = Vec::new();
    loop {
        let key_len = rest.chars().take_while(|c| token(*c)).map(char::len_utf8).sum::<usize>();
        if key_len > 0 && rest[key_len..].starts_with('=') {
            let key = rest[..key_len].to_ascii_lowercase();
            rest = &rest[key_len + 1..];
            let value_len = rest.chars().take_while(|c| token(*c)).map(char::len_utf8).sum::<usize>();
            if value_len > 0 {
                parts.push((key, rest[..value_len].to_owned()));
            } else if rest.starts_with('"') {
                let bytes = rest.as_bytes();
                let mut pos = 1;
                while pos < bytes.len() {
                    if bytes[pos] == b'\\' && matches!(bytes.get(pos + 1), Some(b'\\' | b'"')) {
                        pos += 2;
                    } else if bytes[pos] == b'"' {
                        parts.push((key, rest[..=pos].to_owned()));
                        rest = &rest[pos + 1..];
                        break;
                    } else {
                        pos += 1;
                    }
                }
            }
        }
        match rest.find(';') {
            Some(end) => rest = rest[end + 1..].trim_start(),
            None => break,
        }
    }
    let (mut encoding, mut continued): (Option<String>, Option<String>) = (None, None);
    for (mut key, mut value) in parts {
        if let Some(stripped) = key.strip_suffix('*') {
            key = stripped.to_owned();
            // `_charset_value_re`: charset'limbă'valoare
            let mut pieces = value.splitn(3, '\'');
            if let (Some(charset), Some(_), Some(rest)) = (pieces.next(), pieces.next(), pieces.next()) {
                if charset.chars().all(token) {
                    encoding = Some(charset.to_ascii_lowercase());
                    value = rest.to_owned();
                }
            }
            if encoding.as_deref().is_none_or(str::is_empty) {
                encoding = continued.clone();
            }
            if let Some(enc) = encoding.as_deref().filter(|e| matches!(*e, "ascii" | "us-ascii" | "utf-8" | "iso-8859-1")) {
                continued = Some(enc.to_owned());
                value = percent_unquote(&value, enc == "iso-8859-1");
            }
        }
        if value.len() >= 2 && value.starts_with('"') && value.ends_with('"') {
            value = value[1..value.len() - 1].replace("\\\\", "\\").replace("\\\"", "\"").replace("%22", "\"");
        }
        let continuation = key.rfind('*').filter(|i| key[i + 1..].bytes().all(|b| b.is_ascii_digit()) && *i + 1 < key.len());
        match continuation {
            Some(index) => {
                let base = key[..index].to_owned();
                result.entry(base).or_insert_with(String::new).push_str(&value);
            }
            None => {
                result.insert(key, value);
            }
        }
    }
    result
}

/// Corpul `multipart/form-data` din `path`, ca `request.form` și `request.files`.
pub(crate) fn parse(path: &Path, boundary: &[u8]) -> Form {
    // Fără delimitare (corp care nu e multipart), Flask vede un formular gol.
    if boundary.is_empty() {
        return Form::default();
    }
    parse_strict(path, boundary).unwrap_or_default()
}

fn parse_strict(path: &Path, boundary: &[u8]) -> Option<Form> {
    let mut needle = b"--".to_vec();
    needle.extend_from_slice(boundary);
    let finder = memchr::memmem::Finder::new(&needle);
    let mut file = std::fs::File::open(path).ok()?;
    let total = file.metadata().ok()?.len();
    // Toate aparițiile lui `--delimitare` (cu suprapunere peste blocurile citite).
    let mut positions = Vec::new();
    {
        let mut buffer = vec![0u8; 4 << 20];
        let (mut offset, mut carry) = (0u64, 0usize);
        loop {
            let read = file.read(&mut buffer[carry..]).ok()?;
            let filled = carry + read;
            for found in finder.find_iter(&buffer[..filled]) {
                let position = offset + found as u64;
                if positions.last() != Some(&position) {
                    positions.push(position);
                }
                if positions.len() > 100_000 {
                    return None;
                }
            }
            if read == 0 {
                break;
            }
            carry = (needle.len() - 1).min(filled);
            buffer.copy_within(filled - carry..filled, 0);
            offset += (filled - carry) as u64;
        }
    }
    let k = needle.len() as u64;
    // Linia nouă dinaintea delimitării: (început, lungime).
    let before = |file: &mut std::fs::File, position: u64| -> Option<u64> {
        let window = read_at(file, position.saturating_sub(2), (position.min(2)) as usize)?;
        Some(match window.as_slice() {
            [b'\r', b'\n'] => 2,
            [_, b'\n'] | [_, b'\r'] | [b'\n'] | [b'\r'] => 1,
            _ => 0,
        })
    };
    // După `--delimitare`: `(--\h*LB?|\h*LB)`; `(sfârșit, epilog)`.
    let after = |file: &mut std::fs::File, position: u64| -> Option<(u64, bool)> {
        let window = read_at(file, position + k, 4096)?;
        if window.starts_with(b"--") {
            let mut i = 2;
            while i < window.len() && hspace(window[i]) {
                i += 1;
            }
            return Some((position + k + (i + line_break(&window[i..])) as u64, true));
        }
        let mut i = 0;
        while i < window.len() && hspace(window[i]) {
            i += 1;
        }
        let lb = line_break(&window[i..]);
        (lb > 0).then(|| (position + k + (i + lb) as u64, false))
    };
    let mut index = 0;
    // Preambulul: prima delimitare validă, cu linie nouă opțională înainte.
    let (mut cursor, mut epilogue) = loop {
        let position = *positions.get(index)?;
        index += 1;
        if let Some(found) = after(&mut file, position) {
            break found;
        }
    };
    let mut form = Form::default();
    while !epilogue {
        if form.parts.len() >= 1000 {
            return None;
        }
        // Antetele, până la `\r\n\r\n`, `\r\r` sau `\n\n` (prima poziție).
        let window = read_at(&mut file, cursor, (1 << 20).min((total - cursor.min(total)) as usize))?;
        let blank = (0..window.len()).find_map(|i| {
            let rest = &window[i..];
            if rest.starts_with(b"\r\n\r\n") {
                Some((i, i + 4))
            } else if rest.starts_with(b"\r\r") || rest.starts_with(b"\n\n") {
                Some((i, i + 2))
            } else {
                None
            }
        })?;
        let raw = &window[..blank.0];
        let mut headers: Vec<(String, String)> = Vec::new();
        let mut merged = Vec::with_capacity(raw.len());
        let mut i = 0;
        while i < raw.len() {
            let lb = line_break(&raw[i..]);
            if lb > 0 && matches!(raw.get(i + lb), Some(b' ' | b'\t')) {
                merged.push(b' ');
                i += lb + 1;
            } else {
                merged.push(raw[i]);
                i += 1;
            }
        }
        for line in merged.split(|b| *b == b'\n' || *b == b'\r') {
            let line = line.trim_ascii();
            if line.is_empty() {
                continue;
            }
            let text = std::str::from_utf8(line).ok()?;
            let (name, value) = text.split_once(':').unwrap_or((text, ""));
            headers.push((name.trim().to_owned(), value.trim().to_owned()));
        }
        let header = |name: &str| headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str());
        let disposition = options(header("content-disposition")?);
        let headers_end = cursor + ((blank.0 + blank.1) / 2) as u64;
        let data_start = headers_end + line_break(&window[(blank.0 + blank.1) / 2..]) as u64;
        // Sfârșitul datelor: prima delimitare cu linie nouă înainte, după începutul antetelor.
        let mut end = None;
        while let Some(&position) = positions.get(index) {
            index += 1;
            if position < headers_end {
                continue;
            }
            let lb = before(&mut file, position)?;
            if lb == 0 || position - lb < headers_end {
                continue;
            }
            if let Some((next, last)) = after(&mut file, position) {
                end = Some((position - lb, next, last));
                break;
            }
        }
        let (data_end, next, last) = end?;
        let charset = header("content-type")
            .map(options)
            .and_then(|o| o.get("charset").map(|c| c.to_ascii_lowercase()))
            .and_then(|c| ["ascii", "us-ascii", "utf-8", "iso-8859-1"].into_iter().find(|known| *known == c))
            .unwrap_or("utf-8");
        form.parts.push(Part {
            name: disposition.get("name").cloned(),
            filename: disposition.get("filename").cloned(),
            start: data_start,
            end: data_end.max(data_start),
            charset,
        });
        cursor = next;
        epilogue = last;
    }
    // Câmpurile text (`request.form`), prima valoare pentru fiecare nume.
    for part in &form.parts {
        if part.filename.is_some() {
            continue;
        }
        let Some(name) = &part.name else {
            continue;
        };
        if form.texts.contains_key(name) {
            continue;
        }
        let bytes = read_at(&mut file, part.start, (part.end - part.start).min(1 << 20) as usize)?;
        let text = match part.charset {
            "iso-8859-1" => bytes.iter().map(|&b| b as char).collect(),
            "ascii" | "us-ascii" => bytes.iter().map(|&b| if b < 0x80 { b as char } else { '\u{FFFD}' }).collect(),
            _ => String::from_utf8_lossy(&bytes).into_owned(),
        };
        form.texts.insert(name.clone(), text);
    }
    Some(form)
}

/// `int(value)` din Python pentru textul unui câmp: valoarea sau mesajul `ValueError`/`TypeError`.
pub(crate) fn python_int(value: Option<&str>) -> Result<i64, String> {
    let Some(text) = value else {
        return Err("int() argument must be a string, a bytes-like object or a real number, not 'NoneType'".into());
    };
    let invalid = || {
        let quoted = if text.contains('\'') && !text.contains('"') {
            format!("\"{text}\"")
        } else {
            format!("'{}'", text.replace('\\', "\\\\").replace('\'', "\\'"))
        };
        format!("invalid literal for int() with base 10: {quoted}")
    };
    let trimmed = crate::html_text::strip(text);
    let (negative, digits) = match trimmed.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, trimmed.strip_prefix('+').unwrap_or(trimmed)),
    };
    let valid = !digits.is_empty()
        && !digits.starts_with('_')
        && !digits.ends_with('_')
        && !digits.contains("__")
        && digits.bytes().all(|b| b.is_ascii_digit() || b == b'_');
    if !valid {
        return Err(invalid());
    }
    let number: i64 = digits.replace('_', "").parse().map_err(|_| invalid())?;
    Ok(if negative { -number } else { number })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_like_werkzeug() {
        let o = options(r#"form-data; name="file"; filename="a%22b \"c\".txt""#);
        assert_eq!(o["name"], "file");
        assert_eq!(o["filename"], "a\"b \"c\".txt");
        let o = options("form-data; name=x; filename*=UTF-8''%C8%99.txt");
        assert_eq!(o["filename"], "ș.txt");
        assert_eq!(python_int(Some(" 1_2 ")), Ok(12));
        assert!(python_int(Some("abc")).unwrap_err().contains("'abc'"));
        assert!(python_int(None).unwrap_err().contains("NoneType"));
    }

    #[test]
    fn parses_lf_and_extra_parts() {
        let path = std::env::temp_dir().join(format!("multipart-test-{}", std::process::id()));
        std::fs::write(
            &path,
            b"--B\ncontent-disposition: form-data; name=\"path\"\n\nDocs\n--B\nContent-Disposition: form-data; name=\"file\"; filename=\"a.txt\"\n\nsalut\n--B\nContent-Disposition: form-data; name=\"file\"; filename=\"b.txt\"\n\nalt\n--B--\n",
        )
        .unwrap();
        let form = parse(&path, b"B");
        assert_eq!(form.field("path"), Some("Docs"));
        let first = form.file("file").unwrap();
        assert_eq!(first.filename.as_deref(), Some("a.txt"));
        assert_eq!(first.end - first.start, 5);
        let _ = std::fs::remove_file(&path);
    }
}
