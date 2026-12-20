//! Backup-urile aplicației (etapa 8f), ca app/backup.py: crearea (instantaneu SQLite, manifest,
//! cheia mesajelor, fișierele încărcate), verificarea (SHA-256, căile din arhivă, integritatea
//! SQLite, cheia) și restaurarea (cu backup de siguranță, zăvor comun cu Python și refacerea
//! stării anterioare la eșec). Folosit de rutele din admin_archives.rs și de
//! `cloud-server backup create|list|verify|restore`.

use crate::html_text::is_space;
use chrono::Utc;
use serde_json::{Map, Value, json};
use std::{
    io::{Read, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

pub(crate) const DEFAULT_KEEP: usize = 7;
const MESSAGE_TOKEN_PREFIX: &str = "aes256ctr-hmacsha256:v1:";

/// Erorile lui `backup.py`: 404, 400, 409, 500; `Python`: caz pe care Python îl tratează altfel
/// (de exemplu arhivă coruptă la mijloc, care în Python ajunge la 500).
#[derive(Debug)]
pub(crate) enum Failure {
    NotFound(String),
    Invalid(String),
    InProgress(String),
    Restore(String),
    Python,
}

impl Failure {
    pub(crate) fn message(&self) -> String {
        match self {
            Failure::NotFound(m) | Failure::Invalid(m) | Failure::InProgress(m) | Failure::Restore(m) => m.clone(),
            Failure::Python => "Arhiva backupului nu poate fi deschisă.".into(),
        }
    }
}

fn invalid(text: &str) -> Failure {
    Failure::Invalid(text.to_owned())
}

pub(crate) fn backup_dir(data: &Path) -> PathBuf {
    data.join("backups")
}

pub(crate) fn sha256_file(path: &Path) -> std::io::Result<String> {
    use sha2::Digest;
    let mut file = std::fs::File::open(path)?;
    let mut digest = sha2::Sha256::new();
    let mut buffer = vec![0u8; 1024 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        digest.update(&buffer[..read]);
    }
    Ok(digest.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

pub(crate) fn random_hex(bytes: usize) -> String {
    let mut buffer = vec![0u8; bytes];
    let _ = std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut buffer));
    buffer.iter().map(|b| format!("{b:02x}")).collect()
}

/// `tempfile.TemporaryDirectory(dir=..., prefix=...)`, șters la ieșire.
pub(crate) struct TempDir(pub(crate) PathBuf);

impl TempDir {
    pub(crate) fn new(parent: &Path, prefix: &str) -> std::io::Result<TempDir> {
        std::fs::create_dir_all(parent)?;
        let path = parent.join(format!("{prefix}{}", random_hex(4)));
        std::fs::create_dir(&path)?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))?;
        Ok(TempDir(path))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `sqlite3.connect(src).backup(sqlite3.connect(dst))`.
pub(crate) fn sqlite_copy(source: &Path, destination: &Path) -> Result<(), String> {
    let from = rusqlite::Connection::open(source).map_err(|e| e.to_string())?;
    let mut to = rusqlite::Connection::open(destination).map_err(|e| e.to_string())?;
    let backup = rusqlite::backup::Backup::new(&from, &mut to).map_err(|e| e.to_string())?;
    backup.run_to_completion(256, std::time::Duration::from_millis(50), None).map_err(|e| e.to_string())
}

pub(crate) fn json_text(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_default()
}

fn archives(directory: &Path) -> Vec<(PathBuf, f64)> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(directory).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with("cloud-in-buzunar-") && name.ends_with(".tar.gz") {
            if let Ok(meta) = std::fs::metadata(entry.path()) {
                found.push((entry.path(), crate::files::float_mtime(&meta)));
            }
        }
    }
    found
}

pub(crate) fn backup_count(data: &Path) -> usize {
    archives(&backup_dir(data)).len()
}

/// `remove_old_backups(keep)`.
fn remove_old(directory: &Path, keep: usize) {
    let mut found = archives(directory);
    found.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    for (archive, _) in found.into_iter().skip(keep) {
        let _ = std::fs::remove_file(&archive);
        let _ = std::fs::remove_file(format!("{}.sha256", archive.display()));
    }
}

/// `archive.add(path, arcname)`: permisiunile fără biții de tip (`st_mode & 0o7777`), ca `tarfile`.
fn add_entry<W: Write>(builder: &mut tar::Builder<W>, path: &Path, name: &str) -> std::io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::symlink_metadata(path)?;
    let mut header = tar::Header::new_gnu();
    header.set_metadata_in_mode(&meta, tar::HeaderMode::Complete);
    header.set_mode(meta.mode() & 0o7777);
    if meta.file_type().is_symlink() {
        header.set_size(0);
        builder.append_link(&mut header, name, std::fs::read_link(path)?)
    } else if meta.is_file() {
        builder.append_data(&mut header, name, std::fs::File::open(path)?)
    } else {
        header.set_size(0);
        builder.append_data(&mut header, name, std::io::empty())
    }
}

/// `archive.add(path, arcname)` recursiv, în ordinea sortată din `tarfile`, fără a urma linkurile.
fn add_tree<W: Write>(builder: &mut tar::Builder<W>, path: &Path, name: &str) -> std::io::Result<()> {
    add_entry(builder, path, name)?;
    if std::fs::symlink_metadata(path)?.is_dir() {
        let mut children: Vec<_> = std::fs::read_dir(path)?.collect::<Result<Vec<_>, _>>()?;
        children.sort_by_key(|e| e.file_name());
        for child in children {
            let child_name = format!("{name}/{}", child.file_name().to_string_lossy());
            add_tree(builder, &child.path(), &child_name)?;
        }
    }
    Ok(())
}

/// `create_backup(keep)`.
pub(crate) fn create(data: &Path, keep: usize) -> Result<PathBuf, String> {
    if keep < 1 {
        return Err("At least one backup must be kept".into());
    }
    let directory = backup_dir(data);
    std::fs::create_dir_all(&directory).map_err(|e| e.to_string())?;
    std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())?;
    let created_at = Utc::now();
    let name = format!("cloud-in-buzunar-{}.tar.gz", created_at.format("%Y%m%dT%H%M%S%6fZ"));
    let archive_path = directory.join(&name);
    let database = data.join("cloud-in-buzunar.sqlite3");
    if !database.is_file() {
        return Err(format!("Database not found: {}", database.display()));
    }
    let uploads = data.join("uploads");
    let key = data.join("message-encryption-key");
    {
        let temporary = TempDir::new(&directory, "tmp").map_err(|e| e.to_string())?;
        let snapshot = temporary.0.join("cloud-in-buzunar.sqlite3");
        sqlite_copy(&database, &snapshot)?;
        let manifest = format!(
            "{{\n  \"service\": \"CloudInBuzunar\",\n  \"created_at\": {},\n  \"database\": \"cloud-in-buzunar.sqlite3\",\n  \
             \"uploads_included\": {},\n  \"media_included\": false,\n  \"media_directory\": {},\n  \
             \"message_encryption_key_included\": {}\n}}",
            json_text(&crate::files::isoformat(created_at)),
            uploads.is_dir(),
            json_text(&data.join("media").to_string_lossy()),
            key.is_file()
        );
        let manifest_path = temporary.0.join("manifest.json");
        std::fs::write(&manifest_path, manifest).map_err(|e| e.to_string())?;
        let temporary_archive = temporary.0.join(&name);
        let file = std::fs::File::create(&temporary_archive).map_err(|e| e.to_string())?;
        let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(file, flate2::Compression::default()));
        let written = (|| -> std::io::Result<()> {
            add_entry(&mut builder, &snapshot, "cloud-in-buzunar.sqlite3")?;
            add_entry(&mut builder, &manifest_path, "manifest.json")?;
            if key.is_file() {
                add_entry(&mut builder, &key, "message-encryption-key")?;
            }
            if uploads.is_dir() {
                add_tree(&mut builder, &uploads, "uploads")?;
            }
            builder.into_inner()?.finish()?.sync_all()
        })();
        written.map_err(|e| e.to_string())?;
        std::fs::rename(&temporary_archive, &archive_path).map_err(|e| e.to_string())?;
    }
    std::fs::set_permissions(&archive_path, std::fs::Permissions::from_mode(0o600)).map_err(|e| e.to_string())?;
    let checksum = sha256_file(&archive_path).map_err(|e| e.to_string())?;
    let checksum_path = PathBuf::from(format!("{}.sha256", archive_path.display()));
    std::fs::write(&checksum_path, format!("{checksum}  {name}\n")).map_err(|e| e.to_string())?;
    std::fs::set_permissions(&checksum_path, std::fs::Permissions::from_mode(0o600)).map_err(|e| e.to_string())?;
    remove_old(&directory, keep);
    Ok(archive_path)
}

/// `^cloud-in-buzunar-\d{8}T\d{12}Z\.tar\.gz$`
fn backup_name(name: &str) -> bool {
    let Some(stamp) = name.strip_prefix("cloud-in-buzunar-").and_then(|n| n.strip_suffix(".tar.gz")) else {
        return false;
    };
    let b = stamp.as_bytes();
    b.len() == 22 && b[..8].iter().all(u8::is_ascii_digit) && b[8] == b'T' && b[9..21].iter().all(u8::is_ascii_digit) && b[21] == b'Z'
}

/// `resolve_backup_path(name)`.
pub(crate) fn resolve(data: &Path, name: &str) -> Result<PathBuf, Failure> {
    let normalized = name.trim_matches(is_space);
    if !normalized.is_ascii() {
        return Err(Failure::Python);
    }
    if !backup_name(normalized) {
        return Err(invalid("Numele backupului este invalid."));
    }
    let directory = backup_dir(data);
    let root = std::fs::canonicalize(&directory).unwrap_or(directory);
    let missing = || Failure::NotFound(format!("Backupul nu există: {normalized}"));
    let archive = match std::fs::canonicalize(root.join(normalized)) {
        Ok(path) => path,
        Err(_) => return Err(missing()),
    };
    if archive.parent() != Some(root.as_path()) {
        return Err(invalid("Calea backupului este invalidă."));
    }
    if !archive.is_file() {
        return Err(missing());
    }
    Ok(archive)
}

/// `verify_backup_checksum(archive)`.
fn verify_checksum(archive: &Path) -> Result<String, Failure> {
    let checksum_path = PathBuf::from(format!("{}.sha256", archive.display()));
    if !checksum_path.is_file() {
        return Err(invalid("Fișierul SHA-256 al backupului lipsește."));
    }
    let text = String::from_utf8(std::fs::read(&checksum_path).map_err(|_| Failure::Python)?).map_err(|_| Failure::Python)?;
    let fields: Vec<&str> = text.split(is_space).filter(|f| !f.is_empty()).collect();
    let name = archive.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if fields.len() != 2 || fields[1] != name || fields[0].len() != 64 || !fields[0].bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid("Fișierul SHA-256 al backupului este invalid."));
    }
    let actual = sha256_file(archive).map_err(|_| Failure::Python)?;
    if fields[0].to_ascii_lowercase() != actual {
        return Err(invalid("Checksumul backupului nu corespunde."));
    }
    Ok(actual)
}

pub(crate) struct Member {
    pub(crate) name: String,
    pub(crate) kind: u8,
    pub(crate) size: u64,
}

impl Member {
    pub(crate) fn is_dir(&self) -> bool {
        self.kind == b'5'
    }
    /// `TarInfo.isfile()`: REGTYPE, AREGTYPE, CONTTYPE, GNUTYPE_SPARSE.
    pub(crate) fn is_file(&self) -> bool {
        matches!(self.kind, b'0' | b'\0' | b'7' | b'S')
    }
}

/// Membrii arhivei, ca `tarfile.getmembers()`; `Err(true)`: arhiva nu se deschide (primul antet),
/// `Err(false)`: eroare mai târziu (în Python ajunge la 500).
pub(crate) fn list_members(archive: &Path) -> Result<Vec<Member>, bool> {
    let file = std::fs::File::open(archive).map_err(|_| true)?;
    let mut tar = tar::Archive::new(flate2::read::MultiGzDecoder::new(file));
    let entries = tar.entries().map_err(|_| true)?;
    let mut members = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|_| members.is_empty())?;
        let raw = entry.path_bytes();
        let mut name = String::from_utf8(raw.into_owned()).map_err(|_| false)?;
        let mut kind = entry.header().entry_type().as_byte();
        if kind == b'\0' && name.ends_with('/') {
            kind = b'5';
        }
        if kind == b'5' {
            name = name.trim_end_matches('/').to_owned();
        }
        members.push(Member { name, kind, size: entry.header().size().unwrap_or(0) });
    }
    if members.is_empty() {
        return Err(true);
    }
    Ok(members)
}

/// `PurePosixPath(name).parts` fără rădăcină (rădăcina e verificată separat).
pub(crate) fn parts(name: &str) -> Vec<&str> {
    name.split('/').filter(|p| !p.is_empty() && *p != ".").collect()
}

/// `validate_archive_member(member)`.
fn validate_member(member: &Member) -> Result<Vec<String>, Failure> {
    let name = &member.name;
    if name.is_empty() || name.contains('\\') {
        return Err(invalid("Backupul conține o cale invalidă."));
    }
    let pieces = parts(name);
    if name.starts_with('/') || pieces.contains(&"..") {
        return Err(invalid("Backupul încearcă să scrie în afara zonei permise."));
    }
    let Some(top) = pieces.first() else {
        return Err(Failure::Python);
    };
    if !matches!(*top, "manifest.json" | "cloud-in-buzunar.sqlite3" | "message-encryption-key" | "uploads") {
        return Err(Failure::Invalid(format!("Fișier neașteptat în backup: {name}")));
    }
    if *top != "uploads" && pieces.len() != 1 {
        return Err(Failure::Invalid(format!("Cale neașteptată în backup: {name}")));
    }
    if !(member.is_dir() || member.is_file()) {
        return Err(invalid("Backupul conține linkuri sau fișiere speciale."));
    }
    Ok(pieces.into_iter().map(str::to_owned).collect())
}

/// `extract_validated_archive(archive, destination)`.
fn extract(archive: &Path, destination: &Path) -> Result<(), Failure> {
    let members = match list_members(archive) {
        Ok(members) => members,
        Err(true) => return Err(invalid("Arhiva backupului nu poate fi deschisă.")),
        Err(false) => return Err(Failure::Python),
    };
    let mut seen = std::collections::HashSet::new();
    for member in &members {
        validate_member(member)?;
        if !seen.insert(member.name.clone()) {
            return Err(Failure::Invalid(format!("Cale duplicată în backup: {}", member.name)));
        }
    }
    let file = std::fs::File::open(archive).map_err(|_| Failure::Python)?;
    let mut tar = tar::Archive::new(flate2::read::MultiGzDecoder::new(file));
    for (entry, member) in tar.entries().map_err(|_| Failure::Python)?.zip(&members) {
        let mut entry = entry.map_err(|_| Failure::Python)?;
        let target = parts(&member.name).iter().fold(destination.to_path_buf(), |p, piece| p.join(piece));
        if member.is_dir() {
            std::fs::create_dir_all(&target).map_err(|_| Failure::Python)?;
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|_| Failure::Python)?;
        }
        let mut output = std::fs::File::create(&target).map_err(|_| Failure::Python)?;
        std::io::copy(&mut entry, &mut output).map_err(|_| Failure::Python)?;
    }
    Ok(())
}

pub(crate) struct Validated {
    pub(crate) manifest: Map<String, Value>,
    database: PathBuf,
    key: Option<PathBuf>,
    uploads: Option<PathBuf>,
}

/// `base64.urlsafe_b64decode(bytes.strip())` (fără `validate`): `None` la padding greșit.
fn urlsafe_b64decode(raw: &[u8]) -> Option<Vec<u8>> {
    let text = raw.trim_ascii();
    // Ca `binascii.a2b_base64` nestrict: caracterele străine se ignoră, `=` contează doar după
    // cel puțin două caractere din grupul curent, iar un grup completat oprește citirea.
    let mut values = Vec::new();
    let mut padding = 0;
    for &b in text {
        let value = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'-' => 62,
            b'_' => 63,
            b'=' => {
                let quad = values.len() % 4;
                if quad >= 2 {
                    padding += 1;
                    if quad + padding >= 4 {
                        break;
                    }
                }
                continue;
            }
            _ => continue,
        };
        padding = 0;
        values.push(value);
    }
    let remainder = values.len() % 4;
    if remainder == 1 || (remainder > 0 && remainder + padding < 4) {
        return None;
    }
    let mut out = Vec::new();
    for chunk in values.chunks(4) {
        let n = chunk.iter().fold(0u32, |acc, v| (acc << 6) | *v as u32) << (6 * (4 - chunk.len()));
        let bytes = [(n >> 16) as u8, (n >> 8) as u8, n as u8];
        out.extend_from_slice(&bytes[..chunk.len() * 3 / 4]);
    }
    Some(out)
}

/// `validate_extracted_backup(directory)`.
fn validate_extracted(directory: &Path) -> Result<Validated, Failure> {
    let manifest_path = directory.join("manifest.json");
    if !manifest_path.is_file() {
        return Err(invalid("Manifestul backupului lipsește."));
    }
    let text = String::from_utf8(std::fs::read(&manifest_path).map_err(|_| invalid("Manifestul backupului este invalid."))?)
        .map_err(|_| Failure::Python)?;
    let manifest = match serde_json::from_str::<Value>(&text) {
        Ok(Value::Object(map)) => map,
        Ok(_) => return Err(invalid("Manifestul nu aparține CloudInBuzunar.")),
        // `json.loads` acceptă și NaN/Infinity, pe care serde_json le refuză: decide Python.
        Err(_) if text.contains("NaN") || text.contains("Infinity") => return Err(Failure::Python),
        Err(_) => return Err(invalid("Manifestul backupului este invalid.")),
    };
    if manifest.get("service") != Some(&json!("CloudInBuzunar")) || manifest.get("database") != Some(&json!("cloud-in-buzunar.sqlite3")) {
        return Err(invalid("Manifestul nu aparține CloudInBuzunar."));
    }
    let database = directory.join("cloud-in-buzunar.sqlite3");
    if !database.is_file() {
        return Err(invalid("Baza de date lipsește din backup."));
    }
    let unreadable = || invalid("Baza de date din backup nu poate fi citită.");
    let (integrity, tables) = {
        let db = rusqlite::Connection::open_with_flags(&database, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(|_| unreadable())?;
        let integrity: Option<String> =
            db.query_row("PRAGMA integrity_check", [], |r| r.get(0)).map(Some).or_else(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => Ok(None),
                _ => Err(unreadable()),
            })?;
        let mut statement = db.prepare("SELECT name FROM sqlite_master WHERE type = 'table'").map_err(|_| unreadable())?;
        let tables: Vec<String> =
            statement.query_map([], |r| r.get(0)).map_err(|_| unreadable())?.collect::<Result<_, _>>().map_err(|_| unreadable())?;
        (integrity, tables)
    };
    if integrity.as_deref() != Some("ok") {
        return Err(invalid("Verificarea de integritate SQLite a eșuat."));
    }
    if !tables.iter().any(|t| t == "users") {
        return Err(invalid("Backupul nu conține tabela de utilizatori."));
    }
    let key = directory.join("message-encryption-key");
    let uploads = directory.join("uploads");
    if tables.iter().any(|t| t == "private_messages") && !key.is_file() {
        let db = rusqlite::Connection::open(&database).map_err(|_| Failure::Python)?;
        let encrypted: bool = db
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM private_messages WHERE content LIKE ?1 LIMIT 1)",
                [format!("{MESSAGE_TOKEN_PREFIX}%")],
                |r| r.get(0),
            )
            .map_err(|_| Failure::Python)?;
        if encrypted {
            return Err(invalid("Backupul are mesaje criptate, dar cheia lor lipsește."));
        }
    }
    let truthy = |name: &str| manifest.get(name).is_some_and(crate::downloads::truthy);
    if truthy("message_encryption_key_included") {
        if !key.is_file() {
            return Err(invalid("Manifestul declară o cheie care lipsește."));
        }
        let raw = std::fs::read(&key).map_err(|_| invalid("Cheia mesajelor din backup este invalidă."))?;
        if urlsafe_b64decode(&raw).map(|k| k.len()) != Some(32) {
            return Err(invalid("Cheia mesajelor din backup este invalidă."));
        }
    }
    if truthy("uploads_included") && !uploads.is_dir() {
        return Err(invalid("Manifestul declară fișiere încărcate care lipsesc."));
    }
    Ok(Validated {
        manifest,
        database,
        key: key.is_file().then_some(key),
        uploads: uploads.is_dir().then_some(uploads),
    })
}

/// `verify_backup(name)`.
pub(crate) fn verify(data: &Path, name: &str) -> Result<Value, Failure> {
    let archive = resolve(data, name)?;
    let checksum = verify_checksum(&archive)?;
    let temporary = TempDir::new(&backup_dir(data), "tmp").map_err(|_| Failure::Python)?;
    extract(&archive, &temporary.0)?;
    let validated = validate_extracted(&temporary.0)?;
    let truthy = |name: &str| validated.manifest.get(name).is_some_and(crate::downloads::truthy);
    Ok(json!({
        "name": archive.file_name().and_then(|n| n.to_str()),
        "sha256": checksum,
        "created_at": validated.manifest.get("created_at").cloned().unwrap_or(Value::Null),
        "uploads_included": truthy("uploads_included"),
        "message_encryption_key_included": truthy("message_encryption_key_included"),
    }))
}

/// `backup_restore_lock()`: același fișier ca Python (`runtime/backup-restore.lock`).
struct RestoreLock(PathBuf);

impl RestoreLock {
    fn acquire(data: &Path) -> Result<RestoreLock, Failure> {
        let path = data.join("runtime").join("backup-restore.lock");
        let _ = std::fs::create_dir_all(data.join("runtime"));
        if path.is_file() {
            let alive = std::fs::read_to_string(&path)
                .ok()
                .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                .and_then(|v| v.get("pid")?.as_i64())
                .is_some_and(|pid| unsafe { libc::kill(pid as i32, 0) } == 0);
            if !alive {
                let _ = std::fs::remove_file(&path);
            }
        }
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .map_err(|_| Failure::InProgress("O restaurare este deja în desfășurare.".into()))?;
        let _ = write!(
            file,
            "{{\"pid\": {}, \"started_at\": {}}}",
            std::process::id(),
            json_text(&crate::files::isoformat(Utc::now()))
        );
        Ok(RestoreLock(path))
    }
}

impl Drop for RestoreLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn set_times(path: &Path, meta: &std::fs::Metadata) {
    use std::os::unix::fs::MetadataExt;
    let Ok(text) = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()) else {
        return;
    };
    let times = [
        libc::timespec { tv_sec: meta.atime() as _, tv_nsec: meta.atime_nsec() as _ },
        libc::timespec { tv_sec: meta.mtime() as _, tv_nsec: meta.mtime_nsec() as _ },
    ];
    unsafe {
        libc::utimensat(libc::AT_FDCWD, text.as_ptr(), times.as_ptr(), 0);
    }
}

/// `shutil.copytree(source, destination)` (copy2: permisiuni și momente).
pub(crate) fn copy_tree(source: &Path, destination: &Path) -> std::io::Result<()> {
    std::fs::create_dir(destination)?;
    let mut children: Vec<_> = std::fs::read_dir(source)?.collect::<Result<Vec<_>, _>>()?;
    children.sort_by_key(|e| e.file_name());
    for child in children {
        let target = destination.join(child.file_name());
        let meta = std::fs::metadata(child.path())?;
        if meta.is_dir() {
            copy_tree(&child.path(), &target)?;
        } else {
            std::fs::copy(child.path(), &target)?;
            set_times(&target, &meta);
        }
    }
    let meta = std::fs::metadata(source)?;
    std::fs::set_permissions(destination, meta.permissions())?;
    set_times(destination, &meta);
    Ok(())
}

fn replace_key(data: &Path, source: &Path) -> std::io::Result<()> {
    let key = data.join("message-encryption-key");
    let temporary = data.join(format!(".message-encryption-key.restore-{}", std::process::id()));
    std::fs::copy(source, &temporary)?;
    std::fs::set_permissions(&temporary, std::fs::Permissions::from_mode(0o600))?;
    std::fs::rename(&temporary, &key)
}

/// `restore_backup(name, keep)`.
pub(crate) fn restore(data: &Path, name: &str, keep: usize) -> Result<Value, Failure> {
    let archive = resolve(data, name)?;
    let result = {
        let _lock = RestoreLock::acquire(data)?;
        verify_checksum(&archive)?;
        let working = TempDir::new(&backup_dir(data), "restore-").map_err(|_| Failure::Python)?;
        let extracted = working.0.join("archive");
        std::fs::create_dir(&extracted).map_err(|_| Failure::Python)?;
        extract(&archive, &extracted)?;
        let validated = validate_extracted(&extracted)?;
        let existing = backup_count(data);
        let safety = create(data, keep.max(existing + 1)).map_err(Failure::Restore)?;
        let database = data.join("cloud-in-buzunar.sqlite3");
        let current = working.0.join("current.sqlite3");
        sqlite_copy(&database, &current).map_err(Failure::Restore)?;
        let key_path = data.join("message-encryption-key");
        let current_key = std::fs::read(&key_path).ok().filter(|_| key_path.is_file());
        let prepared = working.0.join("uploads-new");
        match &validated.uploads {
            Some(uploads) => copy_tree(uploads, &prepared),
            None => std::fs::create_dir(&prepared),
        }
        .map_err(|e| Failure::Restore(e.to_string()))?;
        let uploads = data.join("uploads");
        let previous = working.0.join("uploads-old");
        let mut swapped = false;
        let attempt = (|| -> Result<(), String> {
            sqlite_copy(&validated.database, &database)?;
            match &validated.key {
                Some(key) => replace_key(data, key).map_err(|e| e.to_string())?,
                None => {
                    let _ = std::fs::remove_file(&key_path);
                }
            }
            if uploads.exists() {
                std::fs::rename(&uploads, &previous).map_err(|e| e.to_string())?;
            }
            std::fs::rename(&prepared, &uploads).map_err(|e| e.to_string())?;
            swapped = true;
            crate::db_init::initialize(data)
        })();
        if attempt.is_err() {
            let _ = sqlite_copy(&current, &database);
            match &current_key {
                None => {
                    let _ = std::fs::remove_file(&key_path);
                }
                Some(bytes) => {
                    let original = working.0.join("original-key");
                    if std::fs::write(&original, bytes).is_ok() {
                        let _ = replace_key(data, &original);
                    }
                }
            }
            if swapped && uploads.exists() {
                let _ = std::fs::remove_dir_all(&uploads);
            }
            if previous.exists() {
                let _ = std::fs::rename(&previous, &uploads);
            }
            return Err(Failure::Restore("Restaurarea a eșuat; starea anterioară a fost refăcută.".into()));
        }
        json!({
            "restored_backup": archive.file_name().and_then(|n| n.to_str()),
            "safety_backup": safety.file_name().and_then(|n| n.to_str()),
            "restored_at": crate::files::isoformat(Utc::now()),
        })
    };
    Ok(result)
}

/// `reload_gunicorn()`: SIGHUP procesului principal Gunicorn al acestui proiect (până la etapa 8g).
pub(crate) fn reload_gunicorn(project: &Path) -> bool {
    let pattern = format!("{}/.venv/bin/gunicorn.*app.main:app", project.display());
    let Ok(output) = std::process::Command::new("pgrep").args(["-o", "-f", &pattern]).output() else {
        return false;
    };
    let pid: i32 = match String::from_utf8_lossy(&output.stdout).trim().parse() {
        Ok(pid) if output.status.success() && pid > 1 => pid,
        _ => return false,
    };
    unsafe { libc::kill(pid, libc::SIGHUP) == 0 }
}

/// `cloud-server backup create [--keep N] | list | verify NUME | restore NUME [--yes] [--no-reload]`.
pub(crate) fn command(data: &Path, arguments: &[String]) -> i32 {
    let usage = || {
        eprintln!("Folosire: cloud-server backup create [--keep N] | list | verify NUME | restore NUME [--yes] [--no-reload]");
        2
    };
    match arguments.first().map(String::as_str) {
        Some("create") => {
            let keep = match arguments.get(1..) {
                Some([flag, value]) if flag == "--keep" => match value.parse::<i64>() {
                    Ok(keep) => keep,
                    Err(_) => return usage(),
                },
                Some([]) => DEFAULT_KEEP as i64,
                _ => return usage(),
            };
            match create(data, keep.max(0) as usize) {
                Ok(path) if keep >= 1 => {
                    println!("Backup created: {}", path.display());
                    0
                }
                Ok(_) => 1,
                Err(error) => {
                    eprintln!("{error}");
                    1
                }
            }
        }
        Some("list") => {
            let mut found = archives(&backup_dir(data));
            found.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
            if found.is_empty() {
                println!("No backups found");
            }
            for (path, _) in found {
                let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0) as f64 / (1024.0 * 1024.0);
                println!("{}  {size:.2} MB", path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default());
            }
            0
        }
        Some("verify") if arguments.len() == 2 => match verify(data, &arguments[1]) {
            Ok(result) => {
                println!("Backup verified: {}\nSHA-256: {}", result["name"].as_str().unwrap_or(""), result["sha256"].as_str().unwrap_or(""));
                0
            }
            Err(failure) => {
                println!("Backup verification failed: {}", failure.message());
                1
            }
        },
        Some("restore") if arguments.len() >= 2 => {
            let name = &arguments[1];
            let flags: Vec<&str> = arguments[2..].iter().map(String::as_str).collect();
            if flags.iter().any(|f| !matches!(*f, "--yes" | "--no-reload")) {
                return usage();
            }
            if !flags.contains(&"--yes") {
                let expected = format!("RESTORE {name}");
                println!(
                    "A safety backup will be created before restoring.\nThis operation replaces the current database and, when present, user uploads and the message encryption key."
                );
                print!("Type '{expected}' to continue: ");
                let _ = std::io::stdout().flush();
                let mut typed = String::new();
                let _ = std::io::stdin().read_line(&mut typed);
                if typed.trim_end_matches(['\r', '\n']) != expected {
                    println!("Restore cancelled.");
                    return 1;
                }
            }
            match restore(data, name, DEFAULT_KEEP) {
                Ok(result) => {
                    println!(
                        "Restored: {}\nSafety backup: {}",
                        result["restored_backup"].as_str().unwrap_or(""),
                        result["safety_backup"].as_str().unwrap_or("")
                    );
                    if !flags.contains(&"--no-reload") {
                        let project = std::env::current_dir().unwrap_or_default();
                        if reload_gunicorn(&project) {
                            println!("Gunicorn reload requested.");
                        } else {
                            println!("Gunicorn was not found; reload it manually if needed.");
                        }
                    }
                    0
                }
                Err(failure) => {
                    println!("Backup restore failed: {}", failure.message());
                    1
                }
            }
        }
        _ => usage(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_base64() {
        assert!(backup_name("cloud-in-buzunar-20261220T013000886659Z.tar.gz"));
        assert!(!backup_name("cloud-in-buzunar-20261220T0130008866Z.tar.gz"));
        assert_eq!(urlsafe_b64decode(b" QUJD\n").as_deref(), Some(&b"ABC"[..]));
        assert_eq!(urlsafe_b64decode(b"QUI=").as_deref(), Some(&b"AB"[..]));
        assert_eq!(urlsafe_b64decode(b"QUI"), None);
        assert_eq!(urlsafe_b64decode(b"QUJDR"), None);
        assert_eq!(urlsafe_b64decode(&[b'A'; 43].iter().copied().chain(*b"=").collect::<Vec<_>>()).map(|k| k.len()), Some(32));
        assert_eq!(parts("uploads//a/./b/"), vec!["uploads", "a", "b"]);
    }
}
