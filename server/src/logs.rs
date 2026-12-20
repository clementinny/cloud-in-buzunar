//! Rotirea jurnalelor din `logs/`: un jurnal de peste `LIMIT` e comprimat în
//! `<nume>.<data>.gz`, apoi golit pe loc. Procesele care scriu în el (deschis cu O_APPEND)
//! continuă la început, fără repornire. Se păstrează cele mai noi `KEEP` arhive pentru fiecare jurnal.

use std::{
    fs::{self, File, OpenOptions},
    io::{self, BufReader, BufWriter, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
};

const LIMIT: u64 = 10 * 1024 * 1024;
const KEEP: usize = 3;

fn compress(source: &Path, target: &Path) -> io::Result<()> {
    let output = OpenOptions::new().write(true).create_new(true).mode(0o600).open(target)?;
    let mut encoder = flate2::write::GzEncoder::new(BufWriter::new(output), flate2::Compression::default());
    io::copy(&mut BufReader::new(File::open(source)?), &mut encoder)?;
    encoder.finish()?.flush()
}

/// Rotește jurnalele mari; întoarce numele celor rotite.
pub fn rotate(directory: &Path) -> Vec<String> {
    let mut rotated = Vec::new();
    let Ok(entries) = fs::read_dir(directory) else {
        return rotated;
    };
    let stamp = chrono::Utc::now().format("%Y%m%d-%H%M%S").to_string();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()).map(str::to_owned) else {
            continue;
        };
        if !name.ends_with(".log") || !entry.metadata().is_ok_and(|m| m.is_file() && m.len() > LIMIT) {
            continue;
        }
        let archive = directory.join(format!("{name}.{stamp}.gz"));
        if compress(&path, &archive).is_err() {
            let _ = fs::remove_file(&archive);
            continue;
        }
        // Golire pe loc: fișierul rămâne același, deci procesele care scriu în el nu se opresc.
        if OpenOptions::new().write(true).truncate(true).open(&path).is_err() {
            continue;
        }
        rotated.push(name.clone());
        let mut archives: Vec<_> = fs::read_dir(directory)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| n.starts_with(&format!("{name}.")) && n.ends_with(".gz"))
            .collect();
        archives.sort();
        while archives.len() > KEEP {
            let _ = fs::remove_file(directory.join(archives.remove(0)));
        }
    }
    rotated
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotates_large_logs_and_keeps_three_archives() {
        let dir = std::env::temp_dir().join(format!("cloud-logs-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("mare.log"), vec![b'x'; (LIMIT + 1) as usize]).unwrap();
        fs::write(dir.join("mic.log"), b"mic").unwrap();
        for old in ["mare.log.20200101-000000.gz", "mare.log.20200102-000000.gz", "mare.log.20200103-000000.gz"] {
            fs::write(dir.join(old), b"vechi").unwrap();
        }
        assert_eq!(rotate(&dir), vec!["mare.log".to_string()]);
        assert_eq!(fs::metadata(dir.join("mare.log")).unwrap().len(), 0);
        assert_eq!(fs::metadata(dir.join("mic.log")).unwrap().len(), 3);
        let archives = fs::read_dir(&dir).unwrap().filter(|e| {
            e.as_ref().unwrap().file_name().to_string_lossy().ends_with(".gz")
        }).count();
        assert_eq!(archives, 3);
        assert!(!dir.join("mare.log.20200101-000000.gz").exists());
        fs::remove_dir_all(&dir).unwrap();
    }
}
