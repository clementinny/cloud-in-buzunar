//! Pachetul de mutare: tot serverul (date, chei, certificate, Vaultwarden, AdGuard, cod și binar)
//! într-un singur fișier `cloud-kit-*.run`, criptat cu parola aleasă de proprietar.
//!
//! Fișierul are trei părți: un script bash de exact `STUB_SIZE` octeți, binarul `cloud-server`
//! (codul e public) și arhiva criptată. Pe telefonul nou se rulează `bash cloud-kit-….run`:
//! scriptul scoate binarul, iar binarul cere parola și despachetează restul.
//!
//! Criptarea: cheie scrypt din parolă, chei separate pe fișier derivate cu HMAC-SHA256, apoi
//! blocuri de 1 MiB AES-256-CTR + HMAC-SHA256. Eticheta fiecărui bloc include antetul, numărul
//! blocului și marcajul „ultimul bloc”, deci mutarea, scurtarea sau modificarea sunt detectate.
//! Pe telefon rămâne doar cheia derivată (`kit/key.json`, 0600), nu parola.

use crate::backup::{TempDir, random_hex, sha256_file, sqlite_copy};
use aes::cipher::{KeyIvInit, StreamCipher, generic_array::GenericArray};
use chrono::Utc;
use hmac::{Hmac, Mac};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    io::{Read, Seek, SeekFrom, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

type Aes256Ctr = ctr::Ctr128BE<aes::Aes256>;

const MAGIC: &[u8; 8] = b"CIBKIT01";
const HEADER_SIZE: usize = 8 + 1 + 16 + 32;
const STUB_SIZE: usize = 4096;
const BLOCK: usize = 1024 * 1024;
const LAST: u32 = 1 << 31;
const LOG_N: u8 = 17;
const MIN_PASSPHRASE: usize = 12;
const DEFAULT_KEEP: usize = 2;
const SMALL_FILE: u64 = 8 * 1024 * 1024;
const MEDIA_LIMIT: u64 = 512 * 1024 * 1024;

/// Din dosarul de date intră tot, în afară de ce se reface singur sau e prea mare.
const SKIPPED: [&str; 22] = [
    "adguardhome/work/data/querylog.json",
    "adguardhome/work/data/querylog.json.1",
    "adguardhome/work/data/sessions.db",
    "adguardhome/work/data/stats.db",
    "backups",
    "cache",
    "caddy/data/caddy/locks",
    "code-backups",
    "development-backups",
    "downloads",
    "gunicorn.pid",
    "kit/lock",
    "logs",
    "models",
    "monitor-recordings",
    "runtime",
    "vaultwarden/data/tmp",
    "vaultwarden/oci",
    "vaultwarden/test-data",
    "vaultwarden/test.log",
    "vaultwarden/test.pid",
    "vaultwarden/data/icon_cache",
];
const SKIPPED_PREFIXES: [&str; 3] = ["adguardhome/config/.", "caddy/pre-", "kit/."];
const SKIPPED_SUFFIXES: [&str; 6] = ["-wal", "-shm", "-journal", ".tmp", ".partial", ".pid"];

const PROJECT_SKIPPED: [&str; 3] = [".venv", "server/target", "android-monitor/app/build"];

fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

// ---------------------------------------------------------------- cheia

#[derive(Clone)]
struct Key {
    log_n: u8,
    salt: [u8; 16],
    secret: [u8; 32],
}

fn random<const N: usize>() -> Result<[u8; N], String> {
    let mut bytes = [0u8; N];
    std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut bytes)).map_err(text)?;
    Ok(bytes)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex<const N: usize>(value: &str) -> Option<[u8; N]> {
    if value.len() != 2 * N || !value.is_ascii() {
        return None;
    }
    let mut out = [0u8; N];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&value[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(out)
}

fn derive(passphrase: &str, salt: [u8; 16], log_n: u8) -> Result<Key, String> {
    // Limita de sus oprește un antet falsificat care ar cere toată memoria telefonului.
    if !(14..=18).contains(&log_n) {
        return Err("The kit asks for an unsupported key derivation.".into());
    }
    let params = scrypt::Params::new(log_n, 8, 1, 32).map_err(text)?;
    let mut secret = [0u8; 32];
    scrypt::scrypt(passphrase.as_bytes(), &salt, &params, &mut secret).map_err(text)?;
    Ok(Key { log_n, salt, secret })
}

fn key_path(data: &Path) -> PathBuf {
    data.join("kit").join("key.json")
}

fn load_key(data: &Path) -> Option<Key> {
    let stored: Value = serde_json::from_slice(&std::fs::read(key_path(data)).ok()?).ok()?;
    Some(Key {
        log_n: u8::try_from(stored["log_n"].as_u64()?).ok()?,
        salt: unhex(stored["salt"].as_str()?)?,
        secret: unhex(stored["key"].as_str()?)?,
    })
}

fn write_private(path: &Path, content: &[u8]) -> std::io::Result<()> {
    let temporary = path.with_extension(format!("{}.tmp", random_hex(4)));
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&temporary)?;
    file.write_all(content)?;
    file.sync_all()?;
    std::fs::rename(&temporary, path)
}

fn save_key(data: &Path, key: &Key) -> Result<(), String> {
    let folder = data.join("kit");
    std::fs::create_dir_all(&folder).map_err(text)?;
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700)).map_err(text)?;
    let content = json!({"log_n": key.log_n, "salt": hex(&key.salt), "key": hex(&key.secret)});
    write_private(&key_path(data), content.to_string().as_bytes()).map_err(text)
}

fn check_passphrase(passphrase: &str) -> Result<(), String> {
    // Doar ASCII: pe tastatura altui telefon, „ă” poate fi scris altfel și parola n-ar mai merge.
    if !passphrase.bytes().all(|b| (0x20..0x7f).contains(&b)) {
        return Err("Use only plain letters, digits, spaces and symbols (no accents or diacritics).".into());
    }
    if passphrase.len() < MIN_PASSPHRASE {
        return Err(format!("The passphrase needs at least {MIN_PASSPHRASE} characters."));
    }
    if passphrase.trim() != passphrase {
        return Err("The passphrase cannot start or end with a space.".into());
    }
    Ok(())
}

/// Ecoul terminalului, oprit cât se scrie parola și repus la ieșire.
struct Silent(Option<libc::termios>);

impl Silent {
    fn new() -> Silent {
        let mut current = std::mem::MaybeUninit::<libc::termios>::uninit();
        // SAFETY: `tcgetattr` completează structura când întoarce 0; altfel nu e citită.
        unsafe {
            if libc::tcgetattr(0, current.as_mut_ptr()) != 0 {
                return Silent(None);
            }
            let before = current.assume_init();
            let mut quiet = before;
            quiet.c_lflag &= !libc::ECHO;
            libc::tcsetattr(0, libc::TCSAFLUSH, &quiet);
            Silent(Some(before))
        }
    }
}

impl Drop for Silent {
    fn drop(&mut self) {
        if let Some(before) = &self.0 {
            // SAFETY: structura vine neschimbată din `tcgetattr`.
            unsafe { libc::tcsetattr(0, libc::TCSAFLUSH, before) };
            eprintln!();
        }
    }
}

pub(crate) fn ask(prompt: &str) -> Result<String, String> {
    let quiet = Silent::new();
    if quiet.0.is_some() {
        eprint!("{prompt}");
    }
    let mut line = String::new();
    if std::io::stdin().read_line(&mut line).map_err(text)? == 0 {
        return Err("No passphrase was given.".into());
    }
    Ok(line.trim_end_matches(['\n', '\r']).to_owned())
}

// ---------------------------------------------------------------- criptarea

fn mac(key: &[u8], pieces: &[&[u8]]) -> [u8; 32] {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC accepts any key length");
    for piece in pieces {
        mac.update(piece);
    }
    mac.finalize().into_bytes().into()
}

fn header(key: &Key, nonce: &[u8; 32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER_SIZE);
    out.extend_from_slice(MAGIC);
    out.push(key.log_n);
    out.extend_from_slice(&key.salt);
    out.extend_from_slice(nonce);
    out
}

struct Blocks {
    cipher: Aes256Ctr,
    mac_key: [u8; 32],
    header: [u8; 32],
    index: u64,
}

impl Blocks {
    /// Nonce-ul aleator dă chei noi fiecărui fișier, deci contorul poate porni de la zero.
    fn new(key: &Key, header: &[u8]) -> Blocks {
        let encryption = mac(&key.secret, &[b"cloud-kit-encryption", header]);
        Blocks {
            cipher: Aes256Ctr::new(GenericArray::from_slice(&encryption), GenericArray::from_slice(&[0u8; 16])),
            mac_key: mac(&key.secret, &[b"cloud-kit-authentication", header]),
            header: Sha256::digest(header).into(),
            index: 0,
        }
    }

    fn tag(&mut self, size: u32, sealed: &[u8]) -> [u8; 32] {
        let tag = mac(&self.mac_key, &[&self.header, &self.index.to_be_bytes(), &size.to_be_bytes(), sealed]);
        self.index += 1;
        tag
    }
}

struct Sealer<W: Write> {
    out: W,
    blocks: Blocks,
    buffer: Vec<u8>,
}

impl<W: Write> Sealer<W> {
    fn new(mut out: W, key: &Key) -> Result<Sealer<W>, String> {
        let header = header(key, &random()?);
        out.write_all(&header).map_err(text)?;
        Ok(Sealer { out, blocks: Blocks::new(key, &header), buffer: Vec::with_capacity(BLOCK) })
    }

    fn block(&mut self, last: bool) -> std::io::Result<()> {
        let size = self.buffer.len() as u32 | if last { LAST } else { 0 };
        self.blocks.cipher.apply_keystream(&mut self.buffer);
        let tag = self.blocks.tag(size, &self.buffer);
        self.out.write_all(&size.to_be_bytes())?;
        self.out.write_all(&self.buffer)?;
        self.out.write_all(&tag)?;
        self.buffer.clear();
        Ok(())
    }

    fn finish(mut self) -> std::io::Result<W> {
        self.block(true)?;
        Ok(self.out)
    }
}

impl<W: Write> Write for Sealer<W> {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        if self.buffer.len() == BLOCK {
            self.block(false)?;
        }
        let taken = data.len().min(BLOCK - self.buffer.len());
        self.buffer.extend_from_slice(&data[..taken]);
        Ok(taken)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

struct Opener<R: Read> {
    from: R,
    blocks: Blocks,
    buffer: Vec<u8>,
    position: usize,
    done: bool,
}

fn damaged() -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, "The kit is incomplete or damaged.")
}

impl<R: Read> Opener<R> {
    fn new(from: R, key: &Key, header: &[u8]) -> Opener<R> {
        Opener { from, blocks: Blocks::new(key, header), buffer: Vec::new(), position: 0, done: false }
    }

    fn block(&mut self) -> std::io::Result<()> {
        let mut size = [0u8; 4];
        self.from.read_exact(&mut size).map_err(|_| damaged())?;
        let marked = u32::from_be_bytes(size);
        let length = (marked & !LAST) as usize;
        if length > BLOCK {
            return Err(damaged());
        }
        self.buffer.resize(length, 0);
        self.position = 0;
        let mut tag = [0u8; 32];
        self.from.read_exact(&mut self.buffer).and_then(|_| self.from.read_exact(&mut tag)).map_err(|_| damaged())?;
        let expected = self.blocks.tag(marked, &self.buffer);
        if expected.iter().zip(&tag).fold(0u8, |acc, (a, b)| acc | (a ^ b)) != 0 {
            self.buffer.clear();
            return Err(damaged());
        }
        self.blocks.cipher.apply_keystream(&mut self.buffer);
        self.done = marked & LAST != 0;
        if self.done && self.from.read(&mut [0u8; 1])? != 0 {
            return Err(damaged());
        }
        Ok(())
    }
}

impl<R: Read> Read for Opener<R> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        while self.position == self.buffer.len() {
            if self.done {
                return Ok(0);
            }
            self.block()?;
        }
        let taken = out.len().min(self.buffer.len() - self.position);
        out[..taken].copy_from_slice(&self.buffer[self.position..self.position + taken]);
        self.position += taken;
        Ok(taken)
    }
}

// ---------------------------------------------------------------- fișierul .run

fn stub(program_size: u64) -> Vec<u8> {
    let mut script = format!(
        r#"#!/data/data/com.termux/files/usr/bin/bash
# CloudInBuzunar: tot serverul, criptat, într-un singur fișier.
# Pe telefonul nou, în Termux:  bash {name}
set -eu
umask 077
PROGRAM_SIZE={program_size}
KIT="$(realpath "$0")"
WORK="$HOME/.cloud-kit-install"
mkdir -p "$WORK"
tail -c +{program_start} "$KIT" | head -c "$PROGRAM_SIZE" > "$WORK/cloud-server"
chmod 700 "$WORK/cloud-server"
if ! "$WORK/cloud-server" kit help >/dev/null 2>&1; then
    echo "Programul din pachet nu pornește aici. E nevoie de Termux pe un telefon cu procesor pe 64 de biți." >&2
    exit 1
fi
if [ ! -f "$WORK/files/.complete" ]; then
    rm -rf "$WORK/files"
    "$WORK/cloud-server" kit unpack "$KIT" --to "$WORK/files"
    : > "$WORK/files/.complete"
fi
exec bash "$WORK/files/project/scripts/install-from-kit.sh" "$WORK/files" "$@"
exit 1
"#,
        name = "cloud-kit-….run",
        program_start = STUB_SIZE + 1,
    )
    .into_bytes();
    script.resize(STUB_SIZE - 1, b'#');
    script.push(b'\n');
    script
}

/// Deschide pachetul la începutul părții criptate și întoarce antetul ei.
fn open_kit(path: &Path) -> Result<(std::fs::File, Vec<u8>), String> {
    let mut file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut script = vec![0u8; STUB_SIZE];
    let not_a_kit = || "This file is not a CloudInBuzunar kit.".to_owned();
    file.read_exact(&mut script).map_err(|_| not_a_kit())?;
    let size: u64 = String::from_utf8_lossy(&script)
        .lines()
        .find_map(|l| l.strip_prefix("PROGRAM_SIZE=")?.parse().ok())
        .ok_or_else(not_a_kit)?;
    let start = (STUB_SIZE as u64).checked_add(size).ok_or_else(not_a_kit)?;
    file.seek(SeekFrom::Start(start)).map_err(text)?;
    let mut header = vec![0u8; HEADER_SIZE];
    file.read_exact(&mut header).map_err(|_| not_a_kit())?;
    if !header.starts_with(MAGIC) {
        return Err(not_a_kit());
    }
    Ok((file, header))
}

fn header_salt(header: &[u8]) -> [u8; 16] {
    header[9..25].try_into().expect("16 bytes")
}

/// Primul bloc spune dacă parola e bună, înainte de a despacheta ceva.
fn key_opens(path: &Path, key: &Key) -> Result<bool, String> {
    let (file, header) = open_kit(path)?;
    let mut opener = Opener::new(std::io::BufReader::new(file), key, &header);
    Ok(opener.block().is_ok())
}

fn find_key(data: &Path, path: &Path, from_stdin: bool) -> Result<Key, String> {
    let (_, header) = open_kit(path)?;
    let salt = header_salt(&header);
    if let Some(key) = load_key(data).filter(|k| k.salt == salt && !from_stdin) {
        if key_opens(path, &key)? {
            return Ok(key);
        }
    }
    let tries = if from_stdin { 1 } else { 3 };
    for attempt in 1..=tries {
        let passphrase = ask("Parola pachetului (nu se vede cât scrii): ")?;
        let key = derive(&passphrase, salt, header[8])?;
        if key_opens(path, &key)? {
            return Ok(key);
        }
        if attempt < tries {
            eprintln!("Parola nu se potrivește. Mai încearcă.");
        }
    }
    Err("Wrong passphrase, or the kit is damaged.".into())
}

// ---------------------------------------------------------------- conținutul

struct Packer<W: Write> {
    builder: tar::Builder<W>,
    entries: u64,
    snapshots: PathBuf,
}

impl<W: Write> Packer<W> {
    fn append(&mut self, name: &str, meta: &std::fs::Metadata, size: u64, content: impl Read) -> Result<(), String> {
        let mut header = tar::Header::new_gnu();
        header.set_metadata_in_mode(meta, tar::HeaderMode::Complete);
        header.set_mode(meta.mode() & 0o777);
        header.set_size(size);
        self.builder.append_data(&mut header, name, content).map_err(|e| format!("{name}: {e}"))?;
        self.entries += 1;
        Ok(())
    }

    fn bytes(&mut self, name: &str, mode: u32, content: &[u8]) -> Result<(), String> {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Regular);
        header.set_mode(mode);
        header.set_mtime(Utc::now().timestamp().max(0) as u64);
        header.set_size(content.len() as u64);
        self.builder.append_data(&mut header, name, content).map_err(|e| format!("{name}: {e}"))?;
        self.entries += 1;
        Ok(())
    }

    /// Un fișier poate dispărea sau se poate schimba cât e citit: serverul merge mai departe.
    fn file(&mut self, path: &Path, name: &str) -> Result<(), String> {
        let gone = |e: &std::io::Error| e.kind() == std::io::ErrorKind::NotFound;
        let meta = match std::fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(error) if gone(&error) => return Ok(()),
            Err(error) => return Err(format!("{}: {error}", path.display())),
        };
        if meta.file_type().is_symlink() {
            let target = std::fs::read_link(path).map_err(text)?;
            let mut header = tar::Header::new_gnu();
            header.set_metadata_in_mode(&meta, tar::HeaderMode::Complete);
            header.set_size(0);
            self.builder.append_link(&mut header, name, target).map_err(|e| format!("{name}: {e}"))?;
            self.entries += 1;
            return Ok(());
        }
        if !meta.is_file() {
            return Ok(());
        }
        if path.extension().is_some_and(|e| e == "sqlite3") {
            return self.database(path, name);
        }
        let mut file = match std::fs::File::open(path) {
            Ok(file) => file,
            Err(error) if gone(&error) => return Ok(()),
            Err(error) => return Err(format!("{}: {error}", path.display())),
        };
        if meta.len() <= SMALL_FILE {
            let mut content = Vec::with_capacity(meta.len() as usize);
            file.read_to_end(&mut content).map_err(|e| format!("{}: {e}", path.display()))?;
            return self.append(name, &meta, content.len() as u64, content.as_slice());
        }
        let mut whole = Whole { from: file, left: meta.len() };
        self.append(name, &meta, meta.len(), &mut whole)
    }

    /// Copie SQLite consistentă, cu serverul (sau Vaultwarden) pornit, verificată înainte de a intra.
    fn database(&mut self, path: &Path, name: &str) -> Result<(), String> {
        let snapshot = self.snapshots.join(random_hex(8));
        sqlite_copy(path, &snapshot).map_err(|e| format!("{name}: {e}"))?;
        let healthy: String = rusqlite::Connection::open(&snapshot)
            .and_then(|db| db.query_row("PRAGMA quick_check", [], |r| r.get(0)))
            .map_err(|e| format!("{name}: {e}"))?;
        if healthy != "ok" {
            return Err(format!("{name}: the database is damaged ({healthy})"));
        }
        std::fs::set_permissions(&snapshot, std::fs::Permissions::from_mode(0o600)).map_err(text)?;
        let meta = std::fs::metadata(&snapshot).map_err(text)?;
        let file = std::fs::File::open(&snapshot).map_err(text)?;
        self.append(name, &meta, meta.len(), file)?;
        std::fs::remove_file(&snapshot).map_err(text)
    }

    fn tree(&mut self, path: &Path, name: &str, relative: &str, skip: &dyn Fn(&str) -> bool) -> Result<(), String> {
        let meta = match std::fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(format!("{}: {error}", path.display())),
        };
        if !meta.is_dir() {
            return self.file(path, name);
        }
        let mut header = tar::Header::new_gnu();
        header.set_metadata_in_mode(&meta, tar::HeaderMode::Complete);
        header.set_mode((meta.mode() & 0o777) | 0o700);
        header.set_size(0);
        self.builder.append_data(&mut header, format!("{name}/"), std::io::empty()).map_err(|e| format!("{name}: {e}"))?;
        self.entries += 1;
        let mut children: Vec<_> = std::fs::read_dir(path).map_err(text)?.collect::<Result<_, _>>().map_err(text)?;
        children.sort_by_key(std::fs::DirEntry::file_name);
        for child in children {
            let file_name = child.file_name();
            let Some(child_name) = file_name.to_str() else {
                return Err(format!("{}: the file name is not valid UTF-8", child.path().display()));
            };
            let inside = if relative.is_empty() { child_name.to_owned() } else { format!("{relative}/{child_name}") };
            if !skip(&inside) {
                self.tree(&child.path(), &format!("{name}/{child_name}"), &inside, skip)?;
            }
        }
        Ok(())
    }
}

/// Exact atâția octeți cât scrie în antet; un fișier scurtat între timp oprește pachetul.
struct Whole {
    from: std::fs::File,
    left: u64,
}

impl Read for Whole {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if self.left == 0 {
            return Ok(0);
        }
        let limit = out.len().min(self.left.min(usize::MAX as u64) as usize);
        let read = self.from.read(&mut out[..limit])?;
        if read == 0 {
            return Err(std::io::Error::other("the file became shorter while it was read"));
        }
        self.left -= read as u64;
        Ok(read)
    }
}

fn skip_data(relative: &str) -> bool {
    SKIPPED.contains(&relative)
        || SKIPPED_PREFIXES.iter().any(|p| relative.starts_with(p))
        // În uploads sunt fișierele oamenilor: acolo un nume ca „notes.tmp” se păstrează.
        || (!relative.starts_with("uploads/")
            && !relative.starts_with("vaultwarden/bundle/")
            && SKIPPED_SUFFIXES.iter().any(|s| relative.ends_with(s)))
}

fn skip_project(relative: &str) -> bool {
    PROJECT_SKIPPED.contains(&relative) || relative.split('/').any(|p| p == "__pycache__" || p == "node_modules")
}

fn tree_size(path: &Path) -> u64 {
    let Ok(meta) = std::fs::symlink_metadata(path) else { return 0 };
    if !meta.is_dir() {
        return meta.len();
    }
    std::fs::read_dir(path).into_iter().flatten().flatten().map(|e| tree_size(&e.path())).sum()
}

fn termux_prefix() -> PathBuf {
    std::env::var_os("PREFIX").map(PathBuf::from).unwrap_or_else(|| "/data/data/com.termux/files/usr".into())
}

fn on_path(program: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(program).is_file()))
}

/// APK-ul CloudInBuzunar instalat pe telefonul-server (fișierul e citibil fără root).
fn monitor_app() -> Option<PathBuf> {
    let output = std::process::Command::new("pm").args(["path", "ro.cloudinbuzunar.monitor"]).output().ok()?;
    let listed = String::from_utf8_lossy(&output.stdout).into_owned();
    let path = PathBuf::from(listed.lines().next()?.strip_prefix("package:")?.trim());
    path.is_file().then_some(path)
}

fn project_dir() -> Result<PathBuf, String> {
    let project = match std::env::var_os("CLOUD_PROJECT_DIR") {
        Some(path) => PathBuf::from(path),
        None => std::env::current_dir().map_err(text)?,
    };
    if project.join("scripts/install-from-kit.sh").is_file() {
        Ok(project)
    } else {
        Err(format!("{} is not the CloudInBuzunar project.", project.display()))
    }
}

fn pack<W: Write>(data: &Path, project: &Path, program: &Path, snapshots: &Path, out: W) -> Result<(W, u64, Vec<String>), String> {
    let mut packer = Packer { builder: tar::Builder::new(out), entries: 0, snapshots: snapshots.to_owned() };
    let mut left_out = Vec::new();
    for (name, why) in [("models", "AI models"), ("monitor-recordings", "camera recordings"), ("downloads", "downloads")] {
        if tree_size(&data.join(name)) > 0 {
            left_out.push(why.to_owned());
        }
    }
    let large_media = tree_size(&data.join("media")) > MEDIA_LIMIT;
    if large_media {
        left_out.push("media library".to_owned());
    }
    let manifest = json!({
        "service": "CloudInBuzunar",
        "format": 1,
        "created_at": crate::files::isoformat(Utc::now()),
        "ai": on_path("llama-server"),
        "left_out": left_out,
    });
    packer.bytes("kit.json", 0o600, serde_json::to_string_pretty(&manifest).map_err(text)?.as_bytes())?;
    packer.tree(data, "data", "", &|relative| skip_data(relative) || (large_media && relative == "media"))?;
    packer.tree(project, "project", "", &skip_project)?;
    let binary = std::fs::read(program).map_err(text)?;
    packer.bytes("project/server/target/release/cloud-server", 0o700, &binary)?;
    let ssh = termux_prefix().join("etc/ssh");
    for name in ["sshd_config", "sshd_config.d"] {
        packer.tree(&ssh.join(name), &format!("ssh/{name}"), name, &|_| false)?;
    }
    for entry in std::fs::read_dir(&ssh).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with("ssh_host_") {
            packer.file(&entry.path(), &format!("ssh/{name}"))?;
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        packer.file(&PathBuf::from(home).join(".ssh/authorized_keys"), "ssh/authorized_keys")?;
    }
    if let Some(app) = monitor_app() {
        packer.file(&app, "apps/CloudInBuzunar.apk")?;
    }
    let entries = packer.entries;
    Ok((packer.builder.into_inner().map_err(text)?, entries, left_out))
}

// ---------------------------------------------------------------- comenzile

fn kits(folder: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("cloud-kit-") && n.ends_with(".run")))
        .collect();
    // Numele conține data UTC, deci ordinea alfabetică e ordinea creării.
    found.sort();
    found
}

fn lock(data: &Path) -> Result<std::fs::File, String> {
    use std::os::fd::AsRawFd;
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(data.join("kit").join("lock"))
        .map_err(text)?;
    // SAFETY: descriptorul e valid cât trăiește `file`.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return Err("Another kit is being created right now.".into());
    }
    Ok(file)
}

/// Citește tot pachetul: etichetele blocurilor, arhiva și numărul de intrări.
fn read_through(path: &Path, key: &Key) -> Result<(u64, Value), String> {
    let (file, header) = open_kit(path)?;
    let opener = Opener::new(std::io::BufReader::with_capacity(1 << 16, file), key, &header);
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(opener));
    let (mut entries, mut manifest) = (0, Value::Null);
    for entry in archive.entries().map_err(text)? {
        let mut entry = entry.map_err(text)?;
        if entries == 0 {
            let mut content = String::new();
            entry.read_to_string(&mut content).map_err(text)?;
            manifest = serde_json::from_str(&content).map_err(|_| "The kit has no valid description.")?;
        }
        std::io::copy(&mut entry, &mut std::io::sink()).map_err(text)?;
        entries += 1;
    }
    drain(archive)?;
    Ok((entries, manifest))
}

/// Arhiva tar se termină înaintea fluxului; restul trebuie și el citit și verificat.
fn drain<R: Read>(archive: tar::Archive<flate2::read::GzDecoder<Opener<R>>>) -> Result<(), String> {
    let mut stream = archive.into_inner();
    std::io::copy(&mut stream, &mut std::io::sink()).map_err(text)?;
    let mut opener = stream.into_inner();
    std::io::copy(&mut opener, &mut std::io::sink()).map_err(text)?;
    Ok(())
}

fn create(data: &Path, keep: usize) -> Result<PathBuf, String> {
    let key = load_key(data).ok_or("Choose a passphrase first: cloud-server kit passphrase")?;
    let _lock = lock(data)?;
    let project = project_dir()?;
    let folder = data.join("backups").join("kit");
    std::fs::create_dir_all(&folder).map_err(text)?;
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700)).map_err(text)?;
    // Zăvorul e al nostru: orice dosar de lucru rămas e de la o rulare întreruptă.
    for entry in std::fs::read_dir(&folder).map_err(text)?.flatten() {
        if entry.file_name().to_string_lossy().starts_with("work-") {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
    let work = TempDir::new(&folder, "work-").map_err(text)?;
    let program = std::env::current_exe().map_err(text)?;
    let name = format!("cloud-kit-{}.run", Utc::now().format("%Y%m%dT%H%M%SZ"));
    let unfinished = work.0.join(&name);
    let mut out = std::io::BufWriter::with_capacity(
        1 << 18,
        std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&unfinished).map_err(text)?,
    );
    let size = std::fs::metadata(&program).map_err(text)?.len();
    out.write_all(&stub(size)).map_err(text)?;
    let copied = std::io::copy(&mut std::fs::File::open(&program).map_err(text)?, &mut out).map_err(text)?;
    if copied != size {
        return Err("The server program changed while the kit was being created.".into());
    }
    let sealer = Sealer::new(out, &key)?;
    let compressed = flate2::write::GzEncoder::new(sealer, flate2::Compression::new(5));
    let (compressed, packed, left_out) = pack(data, &project, &program, &work.0, compressed)?;
    let mut out = compressed.finish().and_then(Sealer::finish).map_err(text)?;
    out.flush().map_err(text)?;
    out.into_inner().map_err(text)?.sync_all().map_err(text)?;
    let (read, _) = read_through(&unfinished, &key)?;
    if read != packed {
        return Err(format!("The new kit could not be read back: {read} of {packed} entries."));
    }
    let checksum = sha256_file(&unfinished).map_err(text)?;
    let finished = folder.join(&name);
    write_private(&folder.join(format!("{name}.sha256")), format!("{checksum}  {name}\n").as_bytes()).map_err(text)?;
    std::fs::rename(&unfinished, &finished).map_err(text)?;
    let all = kits(&folder);
    for old in &all[..all.len().saturating_sub(keep)] {
        let _ = std::fs::remove_file(old);
        let _ = std::fs::remove_file(format!("{}.sha256", old.display()));
    }
    let size = std::fs::metadata(&finished).map_err(text)?.len();
    println!("Kit created and read back: {} ({} MB, {packed} entries)", finished.display(), size / 1_000_000);
    if !left_out.is_empty() {
        println!("Not included because of their size: {}", left_out.join(", "));
    }
    Ok(finished)
}

/// Un pachet care nu s-a putut face trebuie văzut: alerta ajunge la clopoțel și pe telefon.
fn report_failure(data: &Path, message: &str) {
    let Ok(db) = rusqlite::Connection::open(data.join("cloud-in-buzunar.sqlite3")) else { return };
    let _ = db.busy_timeout(std::time::Duration::from_secs(10));
    let _ = db.execute(
        "INSERT INTO system_alert_events (alert_key, category, severity, title, message, event_type, created_at)
         VALUES ('backup:kit', 'backup', 'warning', 'The daily move kit failed', ?1, 'triggered', ?2)",
        rusqlite::params![message.chars().take(300).collect::<String>(), crate::files::isoformat(Utc::now())],
    );
}

fn unpack(data: &Path, path: &Path, to: &Path, from_stdin: bool) -> Result<(), String> {
    if to.exists() && std::fs::read_dir(to).map_err(text)?.next().is_some() {
        return Err(format!("{} is not empty.", to.display()));
    }
    let key = find_key(data, path, from_stdin)?;
    std::fs::create_dir_all(to).map_err(text)?;
    std::fs::set_permissions(to, std::fs::Permissions::from_mode(0o700)).map_err(text)?;
    let (file, header) = open_kit(path)?;
    let opener = Opener::new(std::io::BufReader::with_capacity(1 << 16, file), &key, &header);
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(opener));
    archive.set_preserve_permissions(true);
    let mut entries = 0u64;
    for entry in archive.entries().map_err(text)? {
        let mut entry = entry.map_err(text)?;
        let name = entry.path().map_err(text)?.display().to_string();
        if !entry.unpack_in(to).map_err(|e| format!("{name}: {e}"))? {
            return Err(format!("The kit contains an unsafe path: {name}"));
        }
        entries += 1;
    }
    drain(archive)?;
    eprintln!("Pachet verificat și despachetat: {entries} elemente.");
    Ok(())
}

const USAGE: &str = "Usage: cloud-server kit passphrase | create [--keep N] | verify FILE | unpack FILE --to FOLDER\n\
                     Add --stdin to read the passphrase from standard input.";

pub(crate) fn command(data: &Path, arguments: &[String]) -> i32 {
    // SAFETY: schimbă doar masca procesului; fișierele despachetate rămân private.
    unsafe { libc::umask(0o077) };
    let value = |name: &str| arguments.iter().position(|a| a == name).and_then(|i| arguments.get(i + 1));
    let from_stdin = arguments.iter().any(|a| a == "--stdin");
    let result = match (arguments.first().map(String::as_str), arguments.get(1)) {
        (Some("help"), _) => {
            println!("{USAGE}");
            Ok(())
        }
        (Some("passphrase"), _) => (|| {
            let passphrase = ask("Alege parola pachetului (minim 12 caractere, nu se vede cât scrii): ")?;
            check_passphrase(&passphrase)?;
            if !from_stdin && ask("Mai scrie-o o dată: ")? != passphrase {
                return Err("The two passphrases are different; nothing was changed.".into());
            }
            save_key(data, &derive(&passphrase, random()?, LOG_N)?)?;
            println!("Parola a fost salvată. Scrie-o și pe hârtie: fără ea, pachetul nu poate fi deschis de nimeni.");
            Ok(())
        })(),
        (Some("create"), _) => match value("--keep").map_or(Ok(DEFAULT_KEEP), |k| k.parse()) {
            Ok(keep) if keep >= 1 => create(data, keep).map(|_| ()).inspect_err(|e| report_failure(data, e)),
            _ => Err("--keep needs a number of at least 1".into()),
        },
        (Some("verify"), Some(file)) => find_key(data, Path::new(file), from_stdin).and_then(|key| {
            let (entries, manifest) = read_through(Path::new(file), &key)?;
            println!("The kit is complete: {entries} entries, created {}", manifest["created_at"].as_str().unwrap_or("?"));
            Ok(())
        }),
        (Some("unpack"), Some(file)) => match value("--to") {
            Some(to) => unpack(data, Path::new(file), Path::new(to), from_stdin),
            None => Err(USAGE.into()),
        },
        _ => {
            eprintln!("{USAGE}");
            return 2;
        }
    };
    match result {
        Ok(()) => 0,
        Err(message) => {
            eprintln!("Error: {message}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key() -> Key {
        Key { log_n: 14, salt: [3; 16], secret: [9; 32] }
    }

    fn seal(content: &[u8]) -> Vec<u8> {
        let mut sealer = Sealer::new(Vec::new(), &key()).unwrap();
        sealer.write_all(content).unwrap();
        sealer.finish().unwrap()
    }

    fn open(sealed: &[u8], key: &Key) -> std::io::Result<Vec<u8>> {
        let mut out = Vec::new();
        Opener::new(&sealed[HEADER_SIZE..], key, &sealed[..HEADER_SIZE]).read_to_end(&mut out)?;
        Ok(out)
    }

    #[test]
    fn sealed_blocks_come_back_unchanged() {
        for size in [0, 1, BLOCK - 1, BLOCK, BLOCK + 1, 2 * BLOCK + 77] {
            let content: Vec<u8> = (0..size).map(|i| (i * 31 % 251) as u8).collect();
            assert_eq!(open(&seal(&content), &key()).unwrap(), content, "{size}");
        }
    }

    #[test]
    fn any_change_is_noticed() {
        let content = vec![7u8; 2 * BLOCK + 10];
        let sealed = seal(&content);
        for position in [9, 30, HEADER_SIZE, HEADER_SIZE + 5, HEADER_SIZE + 4 + BLOCK + 3, sealed.len() - 1] {
            let mut changed = sealed.clone();
            changed[position] ^= 1;
            assert!(open(&changed, &key()).is_err(), "{position}");
        }
        let one = 4 + BLOCK + 32;
        assert!(open(&sealed[..HEADER_SIZE + one], &key()).is_err(), "missing blocks");
        let mut swapped = sealed[..HEADER_SIZE].to_vec();
        swapped.extend_from_slice(&sealed[HEADER_SIZE + one..HEADER_SIZE + 2 * one]);
        swapped.extend_from_slice(&sealed[HEADER_SIZE..HEADER_SIZE + one]);
        swapped.extend_from_slice(&sealed[HEADER_SIZE + 2 * one..]);
        assert!(open(&swapped, &key()).is_err(), "swapped blocks");
        let mut longer = sealed.clone();
        longer.push(0);
        assert!(open(&longer, &key()).is_err(), "extra bytes");
        let other = Key { secret: [8; 32], ..key() };
        assert!(open(&sealed, &other).is_err(), "another key");
    }

    #[test]
    fn passphrases_must_be_typeable_anywhere() {
        assert!(check_passphrase("correct horse battery").is_ok());
        for bad in ["short", "parolă foarte lungă", " starts with space", "ends with space "] {
            assert!(check_passphrase(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_start_script_has_a_fixed_size() {
        for size in [1, 8_295_792, u64::MAX] {
            let script = stub(size);
            assert_eq!(script.len(), STUB_SIZE);
            assert!(String::from_utf8(script).unwrap().contains(&format!("\nPROGRAM_SIZE={size}\n")));
        }
    }

    #[test]
    fn caches_stay_out_and_people_files_stay_in() {
        for skipped in ["backups", "models", "vaultwarden/data/db.sqlite3-wal", "caddy/pre-rust.x", "adguardhome/config/.password-reset.x", "kit/lock"] {
            assert!(skip_data(skipped), "{skipped}");
        }
        for kept in ["push", "kit/key.json", "uploads/1/notes.tmp", "caddy/data/caddy/pki", "vaultwarden/data/db.sqlite3", "vaultwarden/bundle/rootfs/run/x.pid"] {
            assert!(!skip_data(kept), "{kept}");
        }
        assert!(skip_project("server/target") && skip_project("tests/__pycache__") && !skip_project(".git"));
    }
}
