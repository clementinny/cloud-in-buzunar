//! What a photo file says about itself, read from its first segments only: when it was taken and
//! how large it is. Files come from anywhere, so every offset is checked.

use chrono::{NaiveDate, NaiveDateTime, NaiveTime};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
};

#[derive(Default, Debug, PartialEq)]
pub struct Look {
    /// The camera's own clock, `2026-12-24T17:02:49`; photos do not reliably say the time zone.
    pub taken: Option<String>,
    pub longest_side: Option<u32>,
}

struct Tiff<'a> {
    data: &'a [u8],
    little: bool,
}

impl Tiff<'_> {
    fn short(&self, at: usize) -> Option<usize> {
        let bytes: [u8; 2] = self.data.get(at..at.checked_add(2)?)?.try_into().ok()?;
        Some(usize::from(if self.little { u16::from_le_bytes(bytes) } else { u16::from_be_bytes(bytes) }))
    }

    fn long(&self, at: usize) -> Option<usize> {
        let bytes: [u8; 4] = self.data.get(at..at.checked_add(4)?)?.try_into().ok()?;
        Some((if self.little { u32::from_le_bytes(bytes) } else { u32::from_be_bytes(bytes) }) as usize)
    }

    /// Where the value of a tag is, or what it points to.
    fn value(&self, directory: usize, tag: usize) -> Option<usize> {
        let entries = self.short(directory)?;
        (0..entries).find_map(|index| {
            let entry = directory.checked_add(2 + index * 12)?;
            (self.short(entry)? == tag).then(|| self.long(entry + 8)).flatten()
        })
    }

    fn date(&self, directory: usize, tag: usize) -> Option<String> {
        let at = self.value(directory, tag)?;
        let text = std::str::from_utf8(self.data.get(at..at.checked_add(19)?)?).ok()?;
        sensible(NaiveDateTime::parse_from_str(text, "%Y:%m:%d %H:%M:%S").ok()?)
    }
}

/// Cameras without a set clock write 1970, 1980 or zeros.
fn sensible(time: NaiveDateTime) -> Option<String> {
    let latest = chrono::Utc::now().naive_utc() + chrono::Duration::days(2);
    let earliest = NaiveDate::from_ymd_opt(1990, 1, 1)?.and_time(NaiveTime::MIN);
    (time > earliest && time < latest).then(|| time.format("%Y-%m-%dT%H:%M:%S").to_string())
}

fn exif(segment: &[u8]) -> Option<String> {
    let data = segment.strip_prefix(b"Exif\0\0")?;
    let little = match data.get(..4)? {
        b"II*\0" => true,
        b"MM\0*" => false,
        _ => return None,
    };
    let tiff = Tiff { data, little };
    let first = tiff.long(4)?;
    // When the picture was taken; otherwise when the file was made.
    tiff.value(first, 0x8769).and_then(|details| tiff.date(details, 0x9003)).or_else(|| tiff.date(first, 0x0132))
}

pub fn look(path: &Path) -> Look {
    let mut found = Look::default();
    let _ = File::open(path).ok().and_then(|file| read(file, &mut found));
    found
}

fn read(mut file: impl Read + Seek, found: &mut Look) -> Option<()> {
    let mut start = [0u8; 2];
    file.read_exact(&mut start).ok()?;
    if start != [0xff, 0xd8] {
        return None;
    }
    for _ in 0..200 {
        let mut head = [0u8; 4];
        file.read_exact(&mut head).ok()?;
        let length = i64::from(u16::from_be_bytes([head[2], head[3]])) - 2;
        if head[0] != 0xff || length < 0 || head[1] == 0xda {
            return None;
        }
        match head[1] {
            0xe1 if found.taken.is_none() => {
                let mut segment = vec![0u8; length as usize];
                file.read_exact(&mut segment).ok()?;
                found.taken = exif(&segment);
            }
            // Start of frame; C4, C8 and CC mean something else.
            0xc0..=0xcf if !matches!(head[1], 0xc4 | 0xc8 | 0xcc) => {
                let mut frame = [0u8; 5];
                file.read_exact(&mut frame).ok()?;
                let side = |a: usize| u32::from(u16::from_be_bytes([frame[a], frame[a + 1]]));
                found.longest_side = Some(side(1).max(side(3)));
                return Some(());
            }
            _ => {
                file.seek(SeekFrom::Current(length)).ok()?;
            }
        }
    }
    None
}

/// `20261224_170249.jpg`, `IMG-20261224-WA0003.jpg`: phones write the date in the name. Without a
/// time only the day is returned.
pub fn from_name(name: &str) -> Option<String> {
    let bytes = name.as_bytes();
    let digits = |from: usize, count: usize| {
        bytes.get(from..from + count).filter(|d| d.iter().all(u8::is_ascii_digit)).and_then(|d| std::str::from_utf8(d).ok())
    };
    (0..bytes.len()).find_map(|at| {
        let day = digits(at, 8)?;
        let alone = (at == 0 || !bytes[at - 1].is_ascii_digit()) && !bytes.get(at + 8).is_some_and(u8::is_ascii_digit);
        let day = NaiveDate::parse_from_str(day, "%Y%m%d").ok().filter(|_| alone)?;
        let only_day = sensible(day.and_hms_opt(12, 0, 0)?)?[..10].to_owned();
        let time = matches!(bytes.get(at + 8), Some(b'_' | b'-' | b' '))
            .then(|| digits(at + 9, 6))
            .flatten()
            .and_then(|time| NaiveTime::parse_from_str(time, "%H%M%S").ok());
        Some(time.map_or(only_day.clone(), |time| format!("{only_day}T{}", time.format("%H:%M:%S"))))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// A JPEG header with the date in the Exif directory, in either byte order.
    pub(crate) fn sample(date: &str, little: bool) -> Vec<u8> {
        let short = |v: u16| if little { v.to_le_bytes() } else { v.to_be_bytes() };
        let long = |v: u32| if little { v.to_le_bytes() } else { v.to_be_bytes() };
        let mut tiff = if little { b"II*\0".to_vec() } else { b"MM\0*".to_vec() };
        tiff.extend(long(8));
        for (tag, kind, count, value) in [(0x8769u16, 4u16, 1u32, 26u32), (0x9003, 2, 20, 44)] {
            tiff.extend(short(1));
            tiff.extend([short(tag), short(kind)].concat());
            tiff.extend([long(count), long(value), long(0)].concat());
        }
        tiff.extend(date.as_bytes());
        tiff.push(0);
        let mut file = vec![0xff, 0xd8, 0xff, 0xe0, 0, 4, 1, 2, 0xff, 0xe1];
        file.extend(((tiff.len() + 8) as u16).to_be_bytes());
        file.extend(b"Exif\0\0");
        file.extend(tiff);
        file.extend([0xff, 0xc2, 0, 11, 8, 0x0b, 0xb8, 0x0f, 0xa0, 1, 0, 0, 0]);
        file
    }

    fn of(bytes: &[u8]) -> Look {
        let mut found = Look::default();
        read(Cursor::new(bytes), &mut found);
        found
    }

    #[test]
    fn the_date_and_size_are_read() {
        for little in [true, false] {
            let expected = Look { taken: Some("2026-12-24T17:02:49".into()), longest_side: Some(4000) };
            assert_eq!(of(&sample("2026:12:24 17:02:49", little)), expected);
        }
        assert_eq!(of(&sample("0000:00:00 00:00:00", true)).taken, None);
        assert_eq!(of(&sample("1980:01:01 00:00:00", true)).taken, None);
        assert_eq!(of(b"\x89PNG\r\n"), Look::default());
    }

    #[test]
    fn damaged_files_are_harmless() {
        let whole = sample("2026:12:24 17:02:49", true);
        for end in 0..whole.len() {
            of(&whole[..end]);
        }
        for at in 0..whole.len() {
            for value in [0, 0x7f, 0xff] {
                let mut damaged = whole.clone();
                damaged[at] = value;
                of(&damaged);
            }
        }
    }

    #[test]
    fn names_from_phones() {
        let some = |text: &str| Some(text.to_owned());
        assert_eq!(from_name("20261224_170249.jpg"), some("2026-12-24T17:02:49"));
        assert_eq!(from_name("IMG_20260101_000001_1.jpg"), some("2026-01-01T00:00:01"));
        assert_eq!(from_name("PXL_20260704_101112345.jpg"), some("2026-07-04T10:11:12"));
        assert_eq!(from_name("IMG-20260301-WA0003.jpg"), some("2026-03-01"));
        assert_eq!(from_name("ș 20260301.jpg"), some("2026-03-01"));
        for other in ["photo.jpg", "20261399.jpg", "120260301.jpg", "202603011.jpg", "00000000.jpg", "20990101.jpg"] {
            assert_eq!(from_name(other), None, "{other}");
        }
    }
}
