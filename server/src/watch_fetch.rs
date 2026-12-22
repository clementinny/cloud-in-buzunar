//! Validarea adreselor și descărcarea paginilor urmărite, ca `validate_public_url` și
//! `fetch_page` din app/web_watchers.py (urllib + `SafeRedirectHandler`). Descărcarea folosește
//! `curl` (fără redirecționări automate): fiecare redirecționare e validată aici, cu aceleași
//! reguli și mesaje ca urllib, iar conexiunea merge doar la adresele publice deja verificate.

use crate::html_text::{casefold, lower, strip};
use std::{
    collections::HashMap,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    time::Duration,
};

const MAX_RESPONSE_BYTES: usize = 1_000_000;

pub(crate) enum Problem {
    Message(String),
    #[allow(dead_code)]
    Python,
}

impl From<&str> for Problem {
    fn from(text: &str) -> Self {
        Problem::Message(text.to_owned())
    }
}

pub(crate) struct Target {
    pub(crate) url: String,
    /// Adresa trimisă la `curl`: gazda codificată IDNA, fără fragment.
    request_url: String,
    host: String,
    url_host: String,
    port: u16,
}

/// `urlsplit` pentru adrese ASCII simple: (schemă, netloc, cale, interogare, fragment).
fn split(url: &str) -> (String, Option<String>, String, Option<String>, Option<String>) {
    let mut rest = url;
    let mut scheme = String::new();
    if let Some(i) = url.find(':') {
        let candidate = &url[..i];
        if i > 0
            && candidate.as_bytes()[0].is_ascii_alphabetic()
            && candidate.bytes().all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b))
        {
            scheme = candidate.to_ascii_lowercase();
            rest = &url[i + 1..];
        }
    }
    let mut netloc = None;
    if let Some(after) = rest.strip_prefix("//") {
        let end = after.find(['/', '?', '#']).unwrap_or(after.len());
        netloc = Some(after[..end].to_owned());
        rest = &after[end..];
    }
    let (rest, fragment) = match rest.split_once('#') {
        Some((a, b)) => (a, Some(b.to_owned())),
        None => (rest, None),
    };
    let (path, query) = match rest.split_once('?') {
        Some((a, b)) => (a.to_owned(), Some(b.to_owned())),
        None => (rest.to_owned(), None),
    };
    (scheme, netloc, path, query, fragment)
}

/// `urlunsplit`.
fn unsplit(scheme: &str, netloc: &str, path: &str, query: &str, fragment: &str) -> String {
    let mut url = path.to_owned();
    if !netloc.is_empty() {
        if !url.is_empty() && !url.starts_with('/') {
            url.insert(0, '/');
        }
        url = format!("//{netloc}{url}");
    } else if url.starts_with("//") || (matches!(scheme, "http" | "https" | "ftp") && (url.is_empty() || url.starts_with('/'))) {
        url = format!("//{url}");
    }
    if !scheme.is_empty() {
        url = format!("{scheme}:{url}");
    }
    if !query.is_empty() {
        url = format!("{url}?{query}");
    }
    if !fragment.is_empty() {
        url = format!("{url}#{fragment}");
    }
    url
}

/// `validate_public_url` fără rezolvarea DNS (făcută de `resolve`).
pub(crate) fn validate(value: &str) -> Result<Target, Problem> {
    let normalized = strip(value);
    if !(1..=2048).contains(&normalized.chars().count()) {
        return Err("The page address is invalid.".into());
    }
    // `urlsplit` poate ridica `ValueError` (IPv6 între paranteze greșite, NFKC): mesajul ajunge la client.
    let parsed = crate::urlsplit::urlsplit(normalized).map_err(Problem::Message)?;
    let hostname = parsed.hostname();
    let Some(hostname) = hostname.filter(|_| matches!(parsed.scheme.as_str(), "http" | "https")) else {
        return Err("Use a complete HTTP or HTTPS address.".into());
    };
    if parsed.has_userinfo() {
        return Err("Addresses containing credentials are not allowed.".into());
    }
    let host = casefold(hostname.trim_end_matches('.'));
    if host == "localhost" || host.ends_with(".local") {
        return Err("Local addresses are not allowed.".into());
    }
    let default = if parsed.scheme == "https" { 443 } else { 80 };
    let port = match parsed.port() {
        Ok(Some(0) | None) => default,
        Ok(Some(port)) => port,
        Err(()) => return Err("The port in the address is invalid.".into()),
    };
    // `getaddrinfo` primește numele codificat IDNA; un nume care nu se poate codifica nu se găsește.
    let literal = host.split('%').next().unwrap_or("").parse::<IpAddr>().is_ok();
    let lookup = if literal { host.clone() } else { crate::urlsplit::idna(&host).ok_or(Problem::Message("The address cannot be found.".into()))? };
    if !literal && lookup.split('.').any(|label| label.is_empty() || label.len() > 63) {
        return Err("The address cannot be found.".into());
    }
    let url_host = if literal && host.contains(':') { format!("[{host}]") } else { lookup.clone() };
    let explicit_port = parsed.port().ok().flatten().map(|p| format!(":{p}")).unwrap_or_default();
    let query = if parsed.query.is_empty() && !normalized.contains('?') { String::new() } else { format!("?{}", parsed.query) };
    let path = if parsed.path.is_empty() { "/".to_owned() } else { parsed.path.clone() };
    let request_url = format!("{}://{url_host}{explicit_port}{path}{query}", parsed.scheme);
    Ok(Target { url: normalized.to_owned(), request_url, host: lookup, url_host: url_host.trim_matches(['[', ']']).to_owned(), port })
}

fn in_v4(ip: Ipv4Addr, net: [u8; 4], bits: u32) -> bool {
    let mask = if bits == 0 { 0 } else { u32::MAX << (32 - bits) };
    u32::from(ip) & mask == u32::from(Ipv4Addr::from(net)) & mask
}

fn in_v6(ip: Ipv6Addr, net: &str, bits: u32) -> bool {
    let net: Ipv6Addr = net.parse().unwrap_or(Ipv6Addr::UNSPECIFIED);
    let mask = if bits == 0 { 0 } else { u128::MAX << (128 - bits) };
    u128::from(ip) & mask == u128::from(net) & mask
}

/// `ipaddress.ip_address(...).is_global` din Python 3.14.
pub(crate) fn is_global(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            const PRIVATE: [([u8; 4], u32); 14] = [
                ([0, 0, 0, 0], 8), ([10, 0, 0, 0], 8), ([127, 0, 0, 0], 8), ([169, 254, 0, 0], 16),
                ([172, 16, 0, 0], 12), ([192, 0, 0, 0], 24), ([192, 0, 0, 170], 31), ([192, 0, 2, 0], 24),
                ([192, 168, 0, 0], 16), ([198, 18, 0, 0], 15), ([198, 51, 100, 0], 24), ([203, 0, 113, 0], 24),
                ([240, 0, 0, 0], 4), ([255, 255, 255, 255], 32),
            ];
            let private = PRIVATE.iter().any(|(net, bits)| in_v4(v4, *net, *bits))
                && !in_v4(v4, [192, 0, 0, 9], 32)
                && !in_v4(v4, [192, 0, 0, 10], 32);
            !in_v4(v4, [100, 64, 0, 0], 10) && !private
        }
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_global(IpAddr::V4(mapped));
            }
            const PRIVATE: [(&str, u32); 11] = [
                ("::1", 128), ("::", 128), ("::ffff:0.0.0.0", 96), ("64:ff9b:1::", 48), ("100::", 64),
                ("2001::", 23), ("2001:db8::", 32), ("2002::", 16), ("3fff::", 20), ("fc00::", 7), ("fe80::", 10),
            ];
            const EXCEPTIONS: [(&str, u32); 6] = [
                ("2001:1::1", 128), ("2001:1::2", 128), ("2001:3::", 32), ("2001:4:112::", 48), ("2001:20::", 28),
                ("2001:30::", 28),
            ];
            !(PRIVATE.iter().any(|(net, bits)| in_v6(v6, net, *bits))
                && EXCEPTIONS.iter().all(|(net, bits)| !in_v6(v6, net, *bits)))
        }
    }
}

/// `resolve_public_addresses(hostname, port)`.
pub(crate) async fn resolve(target: &Target) -> Result<Vec<IpAddr>, String> {
    let found = tokio::time::timeout(Duration::from_secs(30), tokio::net::lookup_host((target.host.as_str(), target.port))).await;
    let mut addresses: Vec<IpAddr> = match found {
        Ok(Ok(list)) => list.map(|a| a.ip()).collect(),
        _ => return Err("The address cannot be found.".into()),
    };
    addresses.sort();
    addresses.dedup();
    if addresses.is_empty() {
        return Err("The address cannot be found.".into());
    }
    if !addresses.iter().all(|a| is_global(*a)) {
        return Err("Only public pages are allowed; local addresses are blocked.".into());
    }
    Ok(addresses)
}

/// Validare completă (inclusiv DNS), ca `validate_public_url`.
pub(crate) async fn validate_public(value: &str) -> Result<(Target, Vec<IpAddr>), Problem> {
    let target = validate(value)?;
    let addresses = resolve(&target).await.map_err(Problem::Message)?;
    Ok((target, addresses))
}

struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    too_big: bool,
}

impl Reply {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
}

fn find_end(buffer: &[u8]) -> Option<(usize, usize)> {
    let crlf = memchr::memmem::find(buffer, b"\r\n\r\n").map(|p| (p, p + 4));
    let lf = memchr::memmem::find(buffer, b"\n\n").map(|p| (p, p + 2));
    match (crlf, lf) {
        (Some(a), Some(b)) => Some(if a.0 <= b.0 { a } else { b }),
        (a, b) => a.or(b),
    }
}

/// Un singur răspuns HTTP (fără redirecționări), prin `curl`.
async fn request(target: &Target, addresses: &[IpAddr]) -> Option<Reply> {
    use tokio::io::AsyncReadExt;
    let pinned: Vec<String> = addresses
        .iter()
        .map(|a| match a {
            IpAddr::V4(v4) => v4.to_string(),
            IpAddr::V6(v6) => format!("[{v6}]"),
        })
        .collect();
    let mut command = tokio::process::Command::new("curl");
    command
        .args(["-sS", "-g", "--http1.1", "--max-redirs", "0", "--proto", "=http,https", "-D", "-", "-o", "-"])
        .args(["--connect-timeout", "12", "--speed-limit", "1", "--speed-time", "12", "--max-time", "120"])
        .args(["-H", "User-Agent: CloudInBuzunar-Watcher/1.0"])
        .args(["-H", "Accept: text/html,text/plain,application/json,application/xml;q=0.9"])
        .args(["-H", "Accept-Encoding: identity"]);
    for name in [&target.url_host, &target.host] {
        command.arg("--resolve").arg(format!("{name}:{}:{}", target.port, pinned.join(",")));
    }
    command.arg("--").arg(&target.request_url);
    command.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null());
    command.kill_on_drop(true);
    let mut child = command.spawn().ok()?;
    let mut stdout = child.stdout.take()?;
    let mut buffer = Vec::new();
    let mut chunk = vec![0u8; 64 * 1024];
    let mut head: Option<(u16, Vec<(String, String)>, usize)> = None;
    let mut too_big = false;
    let reading = async {
        loop {
            let read = stdout.read(&mut chunk).await.ok()?;
            if read == 0 {
                break;
            }
            buffer.extend_from_slice(&chunk[..read]);
            while head.is_none() {
                let Some((end, body)) = find_end(&buffer) else {
                    if buffer.len() > 256 * 1024 {
                        return None;
                    }
                    break;
                };
                // Antetele HTTP sunt latin-1 pentru http.client.
                let text: String = buffer[..end].iter().map(|&b| b as char).collect();
                let mut lines = text.lines();
                let status: u16 = lines.next()?.split_whitespace().nth(1)?.parse().ok()?;
                if (100..200).contains(&status) {
                    buffer.drain(..body);
                    continue;
                }
                let headers = lines
                    .filter_map(|line| line.split_once(':').map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned())))
                    .collect();
                head = Some((status, headers, body));
            }
            if let Some((_, _, start)) = &head {
                if buffer.len() - start > MAX_RESPONSE_BYTES {
                    too_big = true;
                    break;
                }
            }
        }
        Some(())
    };
    let finished = tokio::time::timeout(Duration::from_secs(130), reading).await;
    if too_big || finished.is_err() {
        let _ = child.kill().await;
    }
    let status = child.wait().await.ok()?;
    finished.ok()??;
    let (code, headers, start) = head?;
    if !too_big && !status.success() {
        return None;
    }
    let mut body = buffer.split_off(start);
    body.truncate(MAX_RESPONSE_BYTES + 1);
    Some(Reply { status: code, headers, body, too_big })
}

/// `quote(url, encoding="iso-8859-1", safe=string.punctuation)`.
fn quote(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        let code = c as u32;
        if (0x21..0x7f).contains(&code) {
            out.push(c);
        } else if code <= 0xff {
            out.push_str(&format!("%{code:02X}"));
        } else {
            // În Python: UnicodeEncodeError; antetele vin însă ca latin-1, deci nu apare.
            out.push_str(&c.to_string());
        }
    }
    out
}

/// `urljoin(base, url)` pentru http/https.
fn join(base: &str, url: &str) -> String {
    if url.is_empty() {
        return base.to_owned();
    }
    let (bscheme, bnetloc, bpath, bquery, _) = split(base);
    let (scheme0, netloc, path, query, fragment) = split(url);
    let scheme = if scheme0.is_empty() { bscheme.clone() } else { scheme0 };
    if scheme != bscheme || !matches!(scheme.as_str(), "http" | "https" | "ftp") {
        return url.to_owned();
    }
    let (query, fragment) = (query.unwrap_or_default(), fragment.unwrap_or_default());
    if let Some(netloc) = netloc.filter(|n| !n.is_empty()) {
        return unsplit(&scheme, &netloc, &path, &query, &fragment);
    }
    let netloc = bnetloc.unwrap_or_default();
    if path.is_empty() {
        let query = if query.is_empty() { bquery.unwrap_or_default() } else { query };
        return unsplit(&scheme, &netloc, &bpath, &query, &fragment);
    }
    let mut base_parts: Vec<&str> = bpath.split('/').collect();
    if base_parts.last() != Some(&"") {
        base_parts.pop();
    }
    let segments: Vec<&str> = if path.starts_with('/') {
        path.split('/').collect()
    } else {
        let mut all: Vec<&str> = base_parts.into_iter().chain(path.split('/')).collect();
        if all.len() > 2 {
            let last = all.len() - 1;
            let middle: Vec<&str> = all[1..last].iter().copied().filter(|s| !s.is_empty()).collect();
            let (first, tail) = (all[0], all[last]);
            all = std::iter::once(first).chain(middle).chain(std::iter::once(tail)).collect();
        }
        all
    };
    let mut resolved: Vec<&str> = Vec::new();
    for segment in &segments {
        match *segment {
            ".." => {
                resolved.pop();
            }
            "." => {}
            other => resolved.push(other),
        }
    }
    if matches!(segments.last(), Some(&"." | &"..")) {
        resolved.push("");
    }
    let joined = resolved.join("/");
    unsplit(&scheme, &netloc, if joined.is_empty() { "/" } else { &joined }, &query, &fragment)
}

/// Antetul `Location` după regulile `HTTPRedirectHandler.http_error_302`; `Err(None)`: HTTPError.
fn redirect_url(base: &str, location: &str) -> Result<String, ()> {
    let (scheme, netloc, path, query, fragment) = split(location);
    if !matches!(scheme.as_str(), "http" | "https" | "ftp" | "") {
        return Err(());
    }
    let netloc_text = netloc.clone().unwrap_or_default();
    let path = if path.is_empty() && !netloc_text.is_empty() { "/".to_owned() } else { path };
    let rebuilt = unsplit(&scheme, &netloc_text, &path, &query.unwrap_or_default(), &fragment.unwrap_or_default());
    Ok(join(base, &quote(&rebuilt)))
}

/// `email.message.Message.get_content_type()`.
fn content_type(value: Option<&str>) -> String {
    let Some(value) = value else {
        return "text/plain".into();
    };
    let kind = lower(value.split(';').next().unwrap_or("")).trim().to_owned();
    if kind.matches('/').count() != 1 {
        return "text/plain".into();
    }
    kind
}

/// `get_content_charset()`.
fn charset(value: Option<&str>) -> Option<String> {
    let value = value?;
    let mut parts = Vec::new();
    let (mut current, mut quoted, mut escaped) = (String::new(), false, false);
    for c in value.chars() {
        match c {
            _ if escaped => {
                escaped = false;
                current.push(c);
            }
            '\\' if quoted => {
                escaped = true;
                current.push(c);
            }
            '"' => {
                quoted = !quoted;
                current.push(c);
            }
            ';' if !quoted => parts.push(std::mem::take(&mut current)),
            _ => current.push(c),
        }
    }
    parts.push(current);
    for part in parts.iter().skip(1) {
        let Some((key, raw)) = part.split_once('=') else {
            continue;
        };
        if key.trim().eq_ignore_ascii_case("charset") {
            let raw = raw.trim();
            let unquoted = if raw.len() >= 2 && raw.starts_with('"') && raw.ends_with('"') {
                raw[1..raw.len() - 1].replace("\\\\", "\\").replace("\\\"", "\"")
            } else {
                raw.to_owned()
            };
            if !unquoted.is_ascii() {
                return None;
            }
            return Some(unquoted.to_ascii_lowercase());
        }
    }
    None
}

const CP1252: [u32; 32] = [
    0x20AC, 0xFFFD, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, 0x02C6, 0x2030, 0x0160, 0x2039, 0x0152, 0xFFFD,
    0x017D, 0xFFFD, 0xFFFD, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013, 0x2014, 0x02DC, 0x2122, 0x0161, 0x203A,
    0x0153, 0xFFFD, 0x017E, 0x0178,
];

/// `raw.decode(charset, errors="replace")` pentru codificările uzuale.
fn decode(raw: &[u8], charset: &str) -> String {
    let name: String = charset
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '.' { c.to_ascii_lowercase() } else { '_' })
        .collect();
    match name.as_str() {
        "ascii" | "us_ascii" | "646" | "us" | "csascii" | "iso646_us" | "cp367" | "ibm367" => {
            raw.iter().map(|&b| if b < 0x80 { b as char } else { '\u{FFFD}' }).collect()
        }
        "latin_1" | "latin1" | "latin" | "l1" | "iso_8859_1" | "iso8859_1" | "8859" | "cp819" | "ibm819" | "iso_ir_100" => {
            raw.iter().map(|&b| b as char).collect()
        }
        "cp1252" | "windows_1252" | "1252" => raw
            .iter()
            .map(|&b| match b {
                0x80..=0x9f => char::from_u32(CP1252[(b - 0x80) as usize]).unwrap_or('\u{FFFD}'),
                _ => b as char,
            })
            .collect(),
        "utf_8_sig" | "utf8_sig" => {
            let raw = raw.strip_prefix(b"\xef\xbb\xbf").unwrap_or(raw);
            String::from_utf8_lossy(raw).into_owned()
        }
        _ => String::from_utf8_lossy(raw).into_owned(),
    }
}

fn python_repr(text: &str) -> String {
    if text.contains('\'') && !text.contains('"') {
        format!("\"{}\"", text.replace('\\', "\\\\"))
    } else {
        format!("'{}'", text.replace('\\', "\\\\").replace('\'', "\\'"))
    }
}

/// `fetch_page(url)`: textul vizibil, mesajul de eroare (ValueError în Python) sau `Problem::Python`.
pub(crate) async fn fetch(url: &str) -> Result<String, Problem> {
    let (mut target, mut addresses) = validate_public(url).await?;
    let mut visited: HashMap<String, u32> = HashMap::new();
    let unreachable = || Problem::Message("The page could not be reached.".into());
    loop {
        let reply = request(&target, &addresses).await.ok_or_else(unreachable)?;
        let code = reply.status;
        let http_error = || Problem::Message(format!("The page responded with HTTP {code}."));
        if (200..300).contains(&code) {
            let kind = content_type(reply.header("Content-Type"));
            if let Some(declared) = reply.header("Content-Length").filter(|v| !v.is_empty()) {
                let trimmed = strip(declared);
                let digits = trimmed.strip_prefix(['+', '-']).unwrap_or(trimmed);
                if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(Problem::Message(format!("invalid literal for int() with base 10: {}", python_repr(declared))));
                }
                if !trimmed.starts_with('-') && (digits.len() > 18 || digits.parse::<u64>().unwrap_or(u64::MAX) > MAX_RESPONSE_BYTES as u64) {
                    return Err("The page exceeds the 1 MB limit.".into());
                }
            }
            let textual = kind.starts_with("text/")
                || matches!(
                    kind.as_str(),
                    "application/json" | "application/xml" | "application/xhtml+xml" | "application/rss+xml" | "application/atom+xml"
                );
            if !textual {
                return Err("The page does not contain text that can be watched.".into());
            }
            if reply.too_big || reply.body.len() > MAX_RESPONSE_BYTES {
                return Err("The page exceeds the 1 MB limit.".into());
            }
            let encoding = charset(reply.header("Content-Type")).filter(|c| !c.is_empty()).unwrap_or_else(|| "utf-8".into());
            let text = decode(&reply.body, &encoding);
            let normalized = crate::html_text::normalize(&text, &kind);
            if normalized.is_empty() {
                return Err("The page contains no visible text.".into());
            }
            return Ok(normalized);
        }
        let location = reply.header("Location").or_else(|| reply.header("URI"));
        let Some(location) = location.filter(|_| matches!(code, 301 | 302 | 303 | 307 | 308)) else {
            return Err(http_error());
        };
        let new_url = redirect_url(&target.url, location).map_err(|_| http_error())?;
        // `SafeRedirectHandler.redirect_request`: validarea vine înaintea detectării buclelor.
        let (next, next_addresses) = validate_public(&new_url).await?;
        let seen = visited.get(&new_url).copied().unwrap_or(0);
        if seen >= 4 || visited.len() >= 10 {
            return Err(http_error());
        }
        visited.insert(new_url.clone(), seen + 1);
        target = Target { url: new_url.replace(' ', "%20"), ..next };
        target.request_url = target.request_url.replace(' ', "%20");
        addresses = next_addresses;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_like_python() {
        assert_eq!(join("https://a.ro/x/y?q", "../z"), "https://a.ro/z");
        assert_eq!(join("https://a.ro/x/y", "/r?s"), "https://a.ro/r?s");
        assert_eq!(join("https://a.ro/x/y", "//b.ro"), "https://b.ro");
        assert_eq!(redirect_url("https://a.ro/x", "http://b.ro").unwrap(), "http://b.ro/");
        assert_eq!(redirect_url("https://a.ro/x", "/\u{e3} b").unwrap(), "https://a.ro/%E3%20b");
        assert!(redirect_url("https://a.ro/x", "javascript:x").is_err());
        assert!(is_global("8.8.8.8".parse().unwrap()) && is_global("224.0.0.1".parse().unwrap()));
        assert!(!is_global("100.64.0.1".parse().unwrap()) && !is_global("::ffff:10.0.0.1".parse().unwrap()));
        assert!(!is_global("2002::1".parse().unwrap()) && is_global("64:ff9b::808:808".parse().unwrap()));
        assert_eq!(content_type(Some("Text/HTML; charset=\"UTF-8\"")), "text/html");
        assert_eq!(charset(Some("text/html; Charset=\"ISO-8859-1\"")).as_deref(), Some("iso-8859-1"));
        assert_eq!(decode(b"\x80\x81a", "windows-1252"), "€\u{FFFD}a");
        assert!(matches!(validate("ftp://a.ro"), Err(Problem::Message(_))));
        assert!(matches!(validate("http://u@a.ro"), Err(Problem::Message(_))));
        assert!(matches!(validate("http://a.ro:99999"), Err(Problem::Message(_))));
        assert!(matches!(validate("http://ș.ro"), Ok(Target { ref host, .. }) if host == "xn--yla.ro"));
        assert!(matches!(validate("http://[::1/"), Err(Problem::Message(m)) if m == "Invalid IPv6 URL"));
        assert!(matches!(validate("http://A.Ro.:0/x"), Ok(Target { port: 80, .. })));
    }
}
