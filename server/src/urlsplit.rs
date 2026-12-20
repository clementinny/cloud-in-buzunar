//! `urllib.parse.urlsplit` din Python 3.14 (inclusiv erorile `ValueError` pentru IPv6 și NFKC)
//! și codificarea IDNA a numelor de domeniu, ca `socket.getaddrinfo` (etapa 8g).

use std::net::IpAddr;
use unicode_normalization::UnicodeNormalization;

#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct Split {
    pub(crate) scheme: String,
    pub(crate) netloc: String,
    pub(crate) path: String,
    pub(crate) query: String,
    pub(crate) fragment: String,
}

impl Split {
    /// `_hostinfo`: (gazdă fără paranteze, port ca text).
    fn hostinfo(&self) -> (Option<String>, Option<String>) {
        let hostinfo = self.netloc.rsplit_once('@').map_or(self.netloc.as_str(), |(_, h)| h);
        let (before, bracket, bracketed) = match hostinfo.split_once('[') {
            Some((a, b)) => (a, true, b),
            None => (hostinfo, false, ""),
        };
        let (host, port) = if bracket {
            let (host, rest) = bracketed.split_once(']').unwrap_or((bracketed, ""));
            (host.to_owned(), rest.split_once(':').map(|(_, p)| p.to_owned()))
        } else {
            match before.split_once(':') {
                Some((h, p)) => (h.to_owned(), Some(p.to_owned())),
                None => (before.to_owned(), None),
            }
        };
        let host = (!host.is_empty()).then_some(host);
        (host, port.filter(|p| !p.is_empty()))
    }

    /// `SplitResult.hostname`: litere mici (zona IPv6 după `%` rămâne neschimbată).
    pub(crate) fn hostname(&self) -> Option<String> {
        let host = self.hostinfo().0?;
        Some(match host.split_once('%') {
            Some((h, zone)) => format!("{}%{zone}", crate::html_text::lower(h)),
            None => crate::html_text::lower(&host),
        })
    }

    /// `SplitResult.port`: `Err` pentru `ValueError`.
    pub(crate) fn port(&self) -> Result<Option<u16>, ()> {
        match self.hostinfo().1 {
            None => Ok(None),
            Some(text) if text.bytes().all(|b| b.is_ascii_digit()) => match text.parse::<u64>() {
                Ok(port) if port <= 65535 => Ok(Some(port as u16)),
                _ => Err(()),
            },
            Some(_) => Err(()),
        }
    }

    /// `username is not None or password is not None`: orice `@` în netloc.
    pub(crate) fn has_userinfo(&self) -> bool {
        self.netloc.contains('@')
    }
}

fn check_bracketed_host(host: &str) -> Result<(), String> {
    if let Some(rest) = host.strip_prefix('v') {
        let (version, address) = rest.split_once('.').unwrap_or(("", ""));
        if version.is_empty() || !version.bytes().all(|b| b.is_ascii_hexdigit()) || address.is_empty() {
            return Err("IPvFuture address is invalid".into());
        }
        return Ok(());
    }
    let address = host.split_once('%').map_or(host, |(a, zone)| if zone.is_empty() { "" } else { a });
    match address.parse::<IpAddr>() {
        Ok(IpAddr::V4(_)) => Err("An IPv4 address cannot be in brackets".into()),
        Ok(IpAddr::V6(_)) => Ok(()),
        Err(_) => Err(format!("'{host}' does not appear to be an IPv4 or IPv6 address")),
    }
}

/// `urlsplit(url)`; `Err(mesaj)` pentru `ValueError`.
pub(crate) fn urlsplit(url: &str) -> Result<Split, String> {
    let url = url.trim_start_matches(|c: char| c <= ' ');
    let url: String = url.chars().filter(|c| !matches!(c, '\t' | '\r' | '\n')).collect();
    let mut rest = url.as_str();
    let mut split = Split::default();
    if let Some(i) = rest.find(':') {
        let candidate = &rest[..i];
        let first = candidate.chars().next();
        if i > 0
            && first.is_some_and(|c| c.is_ascii_alphabetic())
            && candidate.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
        {
            split.scheme = candidate.to_ascii_lowercase();
            rest = &rest[i + 1..];
        }
    }
    if let Some(after) = rest.strip_prefix("//") {
        let end = after.find(['/', '?', '#']).unwrap_or(after.len());
        split.netloc = after[..end].to_owned();
        rest = &after[end..];
        let (open, close) = (split.netloc.contains('['), split.netloc.contains(']'));
        if open != close {
            return Err("Invalid IPv6 URL".into());
        }
        if open {
            let hostinfo = split.netloc.rsplit_once('@').map_or(split.netloc.as_str(), |(_, h)| h);
            let (before, bracketed) = hostinfo.split_once('[').unwrap_or((hostinfo, ""));
            if !before.is_empty() {
                return Err("Invalid IPv6 URL".into());
            }
            let (host, port) = bracketed.split_once(']').unwrap_or((bracketed, ""));
            if !port.is_empty() && !port.starts_with(':') {
                return Err("Invalid IPv6 URL".into());
            }
            check_bracketed_host(host)?;
        }
    }
    let (rest, fragment) = rest.split_once('#').unwrap_or((rest, ""));
    let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
    split.path = path.to_owned();
    split.query = query.to_owned();
    split.fragment = fragment.to_owned();
    // `_checknetloc`: caracterele care devin `/?#@:` după NFKC sunt refuzate.
    if !split.netloc.is_ascii() {
        let cleaned: String = split.netloc.chars().filter(|c| !matches!(c, '@' | ':' | '#' | '?')).collect();
        let normalized: String = cleaned.nfkc().collect();
        if cleaned != normalized && normalized.contains(['/', '?', '#', '@', ':']) {
            return Err(format!("netloc '{}' contains invalid characters under NFKC normalization", split.netloc));
        }
    }
    Ok(split)
}

/// Punycode (RFC 3492) pentru o etichetă.
fn punycode(label: &str) -> Option<String> {
    const BASE: u32 = 36;
    const TMIN: u32 = 1;
    const TMAX: u32 = 26;
    const SKEW: u32 = 38;
    const DAMP: u32 = 700;
    let input: Vec<u32> = label.chars().map(|c| c as u32).collect();
    let mut output: String = label.chars().filter(char::is_ascii).collect();
    let basic = output.len() as u32;
    let mut handled = basic;
    if basic > 0 {
        output.push('-');
    }
    let (mut n, mut delta, mut bias) = (128u32, 0u32, 72u32);
    let digit = |d: u32| -> char { if d < 26 { (b'a' + d as u8) as char } else { (b'0' + (d - 26) as u8) as char } };
    let adapt = |mut delta: u32, points: u32, first: bool| -> u32 {
        delta = if first { delta / DAMP } else { delta / 2 };
        delta += delta / points;
        let mut k = 0;
        while delta > ((BASE - TMIN) * TMAX) / 2 {
            delta /= BASE - TMIN;
            k += BASE;
        }
        k + (BASE - TMIN + 1) * delta / (delta + SKEW)
    };
    while (handled as usize) < input.len() {
        let m = *input.iter().filter(|&&c| c >= n).min()?;
        delta = delta.checked_add((m - n).checked_mul(handled + 1)?)?;
        n = m;
        for &c in &input {
            if c < n {
                delta = delta.checked_add(1)?;
            }
            if c == n {
                let mut q = delta;
                let mut k = BASE;
                loop {
                    let t = if k <= bias { TMIN } else if k >= bias + TMAX { TMAX } else { k - bias };
                    if q < t {
                        break;
                    }
                    output.push(digit(t + (q - t) % (BASE - t)));
                    q = (q - t) / (BASE - t);
                    k += BASE;
                }
                output.push(digit(q));
                bias = adapt(delta, handled + 1, handled == basic);
                delta = 0;
                handled += 1;
            }
        }
        delta += 1;
        n += 1;
    }
    Some(output)
}

/// `hostname.encode("idna")` (IDNA 2003, cu `nameprep` aproximat prin NFKC și litere mici).
pub(crate) fn idna(host: &str) -> Option<String> {
    if host.is_ascii() {
        return Some(host.to_owned());
    }
    let mut labels = Vec::new();
    for label in host.split(['.', '\u{3002}', '\u{ff0e}', '\u{ff61}']) {
        // Etichetele ASCII rămân neschimbate (ToASCII); celelalte trec prin nameprep și Punycode.
        let encoded = if label.is_ascii() {
            label.to_owned()
        } else {
            let prepared: String = crate::html_text::casefold(&label.nfkc().collect::<String>()).nfkc().collect();
            if prepared.is_ascii() { prepared } else { format!("xn--{}", punycode(&prepared)?) }
        };
        if encoded.is_empty() || encoded.len() > 63 {
            return None;
        }
        labels.push(encoded);
    }
    Some(labels.join("."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn like_python() {
        let s = urlsplit(" HTTPS://User@Exemplu.RO:8080/a b?x=1#f").unwrap();
        assert_eq!((s.scheme.as_str(), s.netloc.as_str(), s.path.as_str(), s.query.as_str()), ("https", "User@Exemplu.RO:8080", "/a b", "x=1"));
        assert_eq!(s.hostname().as_deref(), Some("exemplu.ro"));
        assert_eq!(s.port(), Ok(Some(8080)));
        assert_eq!(urlsplit("http://[::1/").unwrap_err(), "Invalid IPv6 URL");
        assert_eq!(urlsplit("http://[127.0.0.1]/").unwrap_err(), "An IPv4 address cannot be in brackets");
        assert_eq!(urlsplit("http://[::1]:80/").unwrap().hostname().as_deref(), Some("::1"));
        assert_eq!(idna("ș.ro").as_deref(), Some("xn--yla.ro"));
        assert_eq!(idna("Ședință.RO").as_deref(), Some("xn--edin-3sa77nsa.RO"));
        assert_eq!(idna("bücher.de").as_deref(), Some("xn--bcher-kva.de"));
    }
}
