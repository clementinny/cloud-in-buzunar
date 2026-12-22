//! Arhivele portabile de migrare (etapa 8f), ca scripts/cloud-migrate.py: exportul (backupul
//! principal, configurația și, la cerere, modelele, media și înregistrările), verificarea după
//! manifest (căi, dimensiuni, SHA-256) și importul (cu arhivă de siguranță înainte).
//! Folosit de rutele din admin_archives.rs și de `cloud-server migrate export|verify|import`.

use crate::backup::{Member, TempDir, backup_dir, list_members, parts, sha256_file};
use chrono::Utc;
use serde_json::{Map, Value, json};
use std::{
    collections::HashMap,
    io::{Read, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

const FORMAT_NAME: &str = "cloud-in-buzunar-portable";
const MAX_MEMBERS: usize = 100_000;
const MAX_FILE_SIZE: u64 = 64 * 1024 * 1024 * 1024;
const MAX_TOTAL_SIZE: u64 = 256 * 1024 * 1024 * 1024;
const CONFIG_FILES: [&str; 9] = [
    "autostart.conf",
    "flask-secret-key",
    "thermal-policy.json",
    "ai/model-mode",
    "aria2/aria2.conf",
    "aria2/rpc-secret",
    "transmission/settings.json",
    "caddy/Caddyfile",
    "caddy/proxy.conf",
];
const OPTIONAL: [(&str, &str, &str); 3] = [
    ("models", "models", "payload/models"),
    ("media", "media", "payload/media"),
    ("recordings", "monitor-recordings", "payload/monitor-recordings"),
];

/// `MigrationError` (mesajul) sau `Python` (eroare pe care Python o raportează altfel).
#[derive(Debug)]
pub(crate) enum Problem {
    Message(String),
    Python,
}

fn fail<T>(text: impl Into<String>) -> Result<T, Problem> {
    Err(Problem::Message(text.into()))
}

pub(crate) type Include = [(String, bool); 3];

pub(crate) fn include(models: bool, media: bool, recordings: bool) -> Include {
    [("models".into(), models), ("media".into(), media), ("recordings".into(), recordings)]
}

pub(crate) fn migrations_dir(data: &Path) -> PathBuf {
    data.parent().unwrap_or(data).join("cloud-in-buzunar-migrations")
}

/// `default_export_path(prefix)`.
pub(crate) fn default_export_path(data: &Path, prefix: &str) -> PathBuf {
    migrations_dir(data).join(format!("{prefix}-{}.tar.gz", Utc::now().format("%Y%m%dT%H%M%SZ")))
}

fn ensure_regular(path: &Path) -> Result<(), Problem> {
    let meta = std::fs::symlink_metadata(path);
    if meta.as_ref().is_ok_and(|m| m.file_type().is_symlink()) {
        return fail(format!("Symbolic links are not accepted: {}", path.display()));
    }
    if !meta.is_ok_and(|m| m.is_file()) {
        return fail(format!("The source is not a regular file: {}", path.display()));
    }
    Ok(())
}

/// `iter_tree_files(root)`: fișierele în ordinea `sorted(root.rglob("*"))` (pe componente).
fn tree_files(root: &Path) -> Result<Vec<PathBuf>, Problem> {
    let meta = std::fs::symlink_metadata(root);
    if meta.as_ref().is_ok_and(|m| m.file_type().is_symlink()) {
        return fail(format!("The directory cannot be a symbolic link: {}", root.display()));
    }
    let Ok(meta) = meta else {
        return Ok(Vec::new());
    };
    if !meta.is_dir() {
        return fail(format!("The path is not a directory: {}", root.display()));
    }
    let mut all = Vec::new();
    fn walk(dir: &Path, all: &mut Vec<PathBuf>) -> std::io::Result<()> {
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            all.push(entry.path());
            if entry.file_type()?.is_dir() {
                walk(&entry.path(), all)?;
            }
        }
        Ok(())
    }
    walk(root, &mut all).map_err(|e| Problem::Message(e.to_string()))?;
    all.sort_by(|a, b| a.components().cmp(b.components()));
    let mut files = Vec::new();
    for path in all {
        let meta = std::fs::symlink_metadata(&path).map_err(|e| Problem::Message(e.to_string()))?;
        if meta.file_type().is_symlink() {
            return fail(format!("Symbolic links are not accepted: {}", path.display()));
        }
        if meta.is_file() {
            files.push(path);
        } else if !meta.is_dir() {
            return fail(format!("Special file not accepted: {}", path.display()));
        }
    }
    Ok(files)
}

fn sources(data: &Path, core: &Path, checksum: &Path, include: &Include) -> Result<Vec<(PathBuf, String)>, Problem> {
    let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut list = vec![
        (core.to_path_buf(), format!("payload/core/{}", name(core))),
        (checksum.to_path_buf(), format!("payload/core/{}", name(checksum))),
    ];
    for relative in CONFIG_FILES {
        let source = data.join(relative);
        if std::fs::symlink_metadata(&source).is_ok() && source.exists() {
            ensure_regular(&source)?;
            list.push((source, format!("payload/config/{relative}")));
        }
    }
    for ((_, wanted), (_, relative, archive_root)) in include.iter().zip(OPTIONAL) {
        if !wanted {
            continue;
        }
        let root = data.join(relative);
        for source in tree_files(&root)? {
            let inner = source.strip_prefix(&root).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
            list.push((source, format!("{archive_root}/{inner}")));
        }
    }
    let mut seen = std::collections::HashSet::new();
    if !list.iter().all(|(_, n)| seen.insert(n.clone())) {
        return fail("The export would contain duplicate paths.");
    }
    Ok(list)
}

fn include_json(include: &Include) -> Value {
    Value::Object(include.iter().map(|(k, v)| (k.clone(), Value::Bool(*v))).collect())
}

/// `json.dumps(manifest, indent=2, ensure_ascii=False, sort_keys=True)`.
fn manifest(list: &[(PathBuf, String)], include: &Include) -> Result<String, Problem> {
    let mut files = Vec::new();
    for (source, name) in list {
        ensure_regular(source)?;
        let size = std::fs::metadata(source).map_err(|e| Problem::Message(e.to_string()))?.len();
        if size > MAX_FILE_SIZE {
            return fail(format!("File too large to export: {}", source.display()));
        }
        let sha = sha256_file(source).map_err(|e| Problem::Message(e.to_string()))?;
        files.push(json!({"path": name, "size": size, "sha256": sha}));
    }
    let value = json!({
        "format": FORMAT_NAME,
        "version": 1,
        "created_at": crate::files::isoformat(Utc::now()),
        "project": "CloudInBuzunar",
        "optional_content": include_json(include),
        "files": files,
    });
    serde_json::to_string_pretty(&value).map_err(|e| Problem::Message(e.to_string()))
}

fn write_archive(output: &Path, list: &[(PathBuf, String)], manifest: &str) -> Result<(), Problem> {
    use std::os::unix::fs::MetadataExt;
    let parent = output.parent().ok_or(Problem::Python)?;
    std::fs::create_dir_all(parent).map_err(|e| Problem::Message(e.to_string()))?;
    let name = output.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let temporary = parent.join(format!(".{name}.tmp-{}", std::process::id()));
    let written = (|| -> std::io::Result<()> {
        let file = std::fs::File::create(&temporary)?;
        let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(file, flate2::Compression::default()));
        for (source, archive_name) in list {
            let meta = std::fs::metadata(source)?;
            let mut header = tar::Header::new_gnu();
            header.set_size(meta.len());
            header.set_mode(0o600);
            header.set_mtime(meta.mtime().max(0) as u64);
            header.set_uid(0);
            header.set_gid(0);
            header.set_entry_type(tar::EntryType::Regular);
            builder.append_data(&mut header, archive_name, std::fs::File::open(source)?)?;
        }
        let mut header = tar::Header::new_gnu();
        header.set_size(manifest.len() as u64);
        header.set_mode(0o600);
        header.set_mtime(Utc::now().timestamp().max(0) as u64);
        header.set_entry_type(tar::EntryType::Regular);
        builder.append_data(&mut header, "manifest.json", manifest.as_bytes())?;
        builder.into_inner()?.finish()?.sync_all()?;
        std::fs::set_permissions(&temporary, std::fs::Permissions::from_mode(0o600))?;
        std::fs::rename(&temporary, output)
    })();
    let _ = std::fs::remove_file(&temporary);
    written.map_err(|e| Problem::Message(e.to_string()))?;
    let checksum = sha256_file(output).map_err(|e| Problem::Message(e.to_string()))?;
    let checksum_path = PathBuf::from(format!("{}.sha256", output.display()));
    std::fs::write(&checksum_path, format!("{checksum}  {name}\n")).map_err(|e| Problem::Message(e.to_string()))?;
    std::fs::set_permissions(&checksum_path, std::fs::Permissions::from_mode(0o600)).map_err(|e| Problem::Message(e.to_string()))
}

fn absolute(path: &Path) -> PathBuf {
    let joined = if path.is_absolute() { path.to_path_buf() } else { std::env::current_dir().unwrap_or_default().join(path) };
    // `Path.resolve()` (strict=False): componentele existente urmează linkurile.
    match (joined.parent().and_then(|p| std::fs::canonicalize(p).ok()), joined.file_name()) {
        (Some(parent), Some(name)) => std::fs::canonicalize(&joined).unwrap_or_else(|_| parent.join(name)),
        _ => joined,
    }
}

/// `create_export(output, include, force, dry_run)`.
pub(crate) fn create_export(data: &Path, output: &Path, include: &Include, force: bool, dry_run: bool) -> Result<Value, Problem> {
    let output = absolute(output);
    if output.exists() && !force {
        return fail(format!("The destination already exists: {}. Use --force explicitly.", output.display()));
    }
    if dry_run {
        return Ok(json!({"archive": output.to_string_lossy(), "dry_run": true, "optional_content": include_json(include)}));
    }
    let existing = crate::backup::backup_count(data);
    let core = crate::backup::create(data, crate::backup::DEFAULT_KEEP.max(existing + 1)).map_err(Problem::Message)?;
    let checksum = PathBuf::from(format!("{}.sha256", core.display()));
    let list = sources(data, &core, &checksum, include)?;
    let text = manifest(&list, include)?;
    write_archive(&output, &list, &text)?;
    let verified = verify_archive(&output, None)?;
    Ok(json!({
        "archive": output.to_string_lossy(),
        "sha256": sha256_file(&output).map_err(|e| Problem::Message(e.to_string()))?,
        "file_count": verified["files"].as_array().map_or(0, Vec::len),
        "optional_content": include_json(include),
    }))
}

/// `validate_member_name(name)`.
fn validate_name(name: &str) -> Result<(), Problem> {
    if name.is_empty() || name.contains('\\') {
        return fail("The archive contains an invalid path.");
    }
    if name.starts_with('/') || parts(name).contains(&"..") {
        return fail("The archive attempts to traverse outside the destination.");
    }
    if name != "manifest.json" && !name.starts_with("payload/") {
        return fail(format!("Unexpected file in archive: {name}"));
    }
    Ok(())
}

/// `int` din Python (inclusiv `bool`) pentru `size`.
fn python_int(value: Option<&Value>) -> Option<i128> {
    match value? {
        Value::Bool(flag) => Some(*flag as i128),
        Value::Number(n) if n.is_i64() || n.is_u64() => n.as_i64().map(i128::from).or_else(|| n.as_u64().map(i128::from)),
        _ => None,
    }
}

/// `read_manifest` + `validate_manifest_files`: intrările așteptate, în ordinea manifestului.
fn check_manifest(manifest: &Map<String, Value>) -> Result<Vec<(String, u64, String)>, Problem> {
    let version_ok = match manifest.get("version") {
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(n)) => n.as_f64() == Some(1.0),
        _ => false,
    };
    if manifest.get("format") != Some(&json!(FORMAT_NAME)) || !version_ok || !manifest.get("files").is_some_and(Value::is_array) {
        return fail("Unknown or incompatible migration format.");
    }
    let optional = match manifest.get("optional_content") {
        Some(Value::Object(map)) if OPTIONAL.iter().all(|(name, ..)| map.get(*name).is_some_and(Value::is_boolean)) => map,
        _ => return fail("The manifest does not declare the optional content correctly."),
    };
    let mut expected: Vec<(String, u64, String)> = Vec::new();
    let mut total: u128 = 0;
    for entry in manifest["files"].as_array().into_iter().flatten() {
        let Value::Object(entry) = entry else {
            return fail("The manifest contains an invalid entry.");
        };
        let path = entry.get("path").and_then(Value::as_str);
        validate_name(path.unwrap_or(""))?;
        let path = path.unwrap_or_default().to_owned();
        if path == "manifest.json" || expected.iter().any(|(p, ..)| *p == path) {
            return fail("The manifest contains duplicate or reserved paths.");
        }
        let size = python_int(entry.get("size"));
        let checksum = entry.get("sha256").and_then(Value::as_str);
        let valid = size.is_some_and(|s| (0..=MAX_FILE_SIZE as i128).contains(&s))
            && checksum.is_some_and(|c| c.chars().count() == 64 && c.bytes().all(|b| b"0123456789abcdef".contains(&b)));
        if !valid {
            return fail(format!("Invalid metadata for {path}."));
        }
        total += size.unwrap_or(0) as u128;
        if total > MAX_TOTAL_SIZE as u128 {
            return fail("The migration content exceeds the safety limit.");
        }
        expected.push((path, size.unwrap_or(0) as u64, checksum.unwrap_or_default().to_owned()));
    }
    let config: Vec<String> = CONFIG_FILES.iter().map(|n| format!("payload/config/{n}")).collect();
    let (mut archives, mut checksums) = (Vec::new(), Vec::new());
    for (path, ..) in &expected {
        if config.contains(path) {
            continue;
        }
        if let Some(relative) = path.strip_prefix("payload/core/") {
            if relative.contains('/') {
                return fail(format!("Invalid core path: {path}"));
            }
            if relative.ends_with(".tar.gz") {
                archives.push(relative.to_owned());
                continue;
            }
            if relative.ends_with(".tar.gz.sha256") {
                checksums.push(relative.to_owned());
                continue;
            }
            return fail(format!("Unexpected core file: {path}"));
        }
        let mut matched = false;
        for (name, _, root) in OPTIONAL {
            let prefix = format!("{root}/");
            if path.starts_with(&prefix) && path.len() > prefix.len() {
                if optional.get(name) != Some(&Value::Bool(true)) {
                    return fail(format!("The archive contains {name}, but the manifest does not declare it."));
                }
                matched = true;
                break;
            }
        }
        if !matched {
            return fail(format!("File not allowed in migration: {path}"));
        }
    }
    if archives.len() != 1 || checksums != vec![format!("{}.sha256", archives[0])] {
        return fail("The migration must contain exactly the core backup and its checksum.");
    }
    Ok(expected)
}

/// `validate_archive_structure(archive, expected)`.
fn check_structure(members: &[Member], expected: &[(String, u64, String)]) -> Result<(), Problem> {
    if members.len() > MAX_MEMBERS {
        return fail("The archive contains too many entries.");
    }
    let wanted: HashMap<&str, u64> = expected.iter().map(|(p, s, _)| (p.as_str(), *s)).collect();
    let mut names = std::collections::HashSet::new();
    let mut actual = std::collections::HashSet::new();
    for member in members {
        validate_name(&member.name)?;
        if !names.insert(member.name.clone()) {
            return fail(format!("Duplicate path in archive: {}", member.name));
        }
        if !member.is_file() {
            return fail("The archive contains links, directories or special files.");
        }
        if member.name != "manifest.json" {
            actual.insert(member.name.as_str());
            if wanted.get(member.name.as_str()) != Some(&member.size) {
                return fail(format!("Unexpected size or file: {}", member.name));
            }
        }
    }
    let mut missing: Vec<&str> = wanted.keys().filter(|p| !actual.contains(*p)).copied().collect();
    if !missing.is_empty() {
        missing.sort();
        return fail(format!("Files missing from archive: {}", missing.iter().take(3).copied().collect::<Vec<_>>().join(", ")));
    }
    Ok(())
}

/// `verify_archive(path, extract_to)`: manifestul arhivei.
pub(crate) fn verify_archive(path: &Path, extract_to: Option<&Path>) -> Result<Map<String, Value>, Problem> {
    let path = absolute(path);
    let regular = std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file());
    if !regular {
        return fail(format!("The exact archive does not exist or is not safe: {}", path.display()));
    }
    let unsafe_archive = || Problem::Message("The archive cannot be opened safely.".into());
    let members = match list_members(&path) {
        Ok(members) => members,
        Err(true) => return Err(unsafe_archive()),
        Err(false) => return Err(Problem::Python),
    };
    // `getmember("manifest.json")`: ultimul membru cu acest nume.
    let Some(index) = members.iter().rposition(|m| m.name == "manifest.json") else {
        return fail("The migration manifest is missing.");
    };
    if !members[index].is_file() || members[index].size > 1024 * 1024 {
        return fail("The migration manifest is invalid.");
    }
    let file = std::fs::File::open(&path).map_err(|_| unsafe_archive())?;
    let mut tar = tar::Archive::new(flate2::read::MultiGzDecoder::new(file));
    let mut raw = Vec::new();
    for (position, entry) in tar.entries().map_err(|_| Problem::Python)?.enumerate() {
        let mut entry = entry.map_err(|_| Problem::Python)?;
        if position == index {
            entry.read_to_end(&mut raw).map_err(|_| Problem::Python)?;
            break;
        }
    }
    let manifest = match std::str::from_utf8(&raw).ok().map(serde_json::from_str::<Value>) {
        Some(Ok(Value::Object(map))) => map,
        Some(Ok(_)) => return fail("Unknown or incompatible migration format."),
        Some(Err(_)) if String::from_utf8_lossy(&raw).contains("NaN") || String::from_utf8_lossy(&raw).contains("Infinity") => {
            return Err(Problem::Python);
        }
        _ => return fail("The migration manifest is invalid."),
    };
    let expected = check_manifest(&manifest)?;
    check_structure(&members, &expected)?;
    let scratch;
    let destination = match extract_to {
        Some(destination) => destination.to_path_buf(),
        None => {
            scratch = TempDir::new(&std::env::temp_dir(), "cloud-migration-verify-").map_err(|_| unsafe_archive())?;
            scratch.0.clone()
        }
    };
    let wanted: HashMap<&str, (u64, &str)> = expected.iter().map(|(p, s, c)| (p.as_str(), (*s, c.as_str()))).collect();
    let file = std::fs::File::open(&path).map_err(|_| unsafe_archive())?;
    let mut tar = tar::Archive::new(flate2::read::MultiGzDecoder::new(file));
    for (entry, member) in tar.entries().map_err(|_| Problem::Python)?.zip(&members) {
        let mut entry = entry.map_err(|_| Problem::Python)?;
        if member.name == "manifest.json" {
            continue;
        }
        let target = parts(&member.name).iter().fold(destination.clone(), |p, piece| p.join(piece));
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|_| unsafe_archive())?;
        }
        let mut output = std::fs::OpenOptions::new().write(true).create_new(true).open(&target).map_err(|_| unsafe_archive())?;
        let (size, checksum) = wanted[member.name.as_str()];
        use sha2::Digest;
        let mut digest = sha2::Sha256::new();
        let mut buffer = vec![0u8; 1024 * 1024];
        let mut written = 0u64;
        loop {
            let read = entry.read(&mut buffer).map_err(|_| Problem::Python)?;
            if read == 0 {
                break;
            }
            written += read as u64;
            if written > size {
                return fail(format!("Oversized file: {}", member.name));
            }
            digest.update(&buffer[..read]);
            output.write_all(&buffer[..read]).map_err(|_| unsafe_archive())?;
        }
        let actual: String = digest.finalize().iter().map(|b| format!("{b:02x}")).collect();
        if written != size || actual != checksum {
            return fail(format!("Invalid checksum for {}.", member.name));
        }
    }
    Ok(manifest)
}

fn atomic_copy(source: &Path, destination: &Path) -> Result<(), Problem> {
    let parent = destination.parent().ok_or(Problem::Python)?;
    std::fs::create_dir_all(parent).map_err(|e| Problem::Message(e.to_string()))?;
    let name = destination.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let temporary = parent.join(format!(".{name}.import-{}", std::process::id()));
    let copied = std::fs::copy(source, &temporary)
        .and_then(|_| std::fs::set_permissions(&temporary, std::fs::Permissions::from_mode(0o600)))
        .and_then(|_| std::fs::rename(&temporary, destination));
    let _ = std::fs::remove_file(&temporary);
    copied.map_err(|e| Problem::Message(e.to_string()))
}

fn replace_tree(source: &Path, destination: &Path, work: &Path) -> Result<(), Problem> {
    let name = destination.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let prepared = work.join(format!("prepared-{name}"));
    crate::backup::copy_tree(source, &prepared).map_err(|e| Problem::Message(e.to_string()))?;
    let previous = work.join(format!("previous-{name}"));
    if destination.exists() {
        std::fs::rename(destination, &previous).map_err(|e| Problem::Message(e.to_string()))?;
    }
    if let Err(error) = std::fs::rename(&prepared, destination) {
        if previous.exists() && !destination.exists() {
            let _ = std::fs::rename(&previous, destination);
        }
        return fail(error.to_string());
    }
    Ok(())
}

/// `restore_export(archive, yes=True, confirmation)` (confirmarea interactivă e în `command`).
pub(crate) fn restore_export(data: &Path, archive: &Path, confirmation: Option<&str>, dry_run: bool) -> Result<Value, Problem> {
    let archive = absolute(archive);
    if !data.join("cloud-in-buzunar.sqlite3").is_file() {
        return fail("Initialize the installation first; the local database needed for the safety backup is missing.");
    }
    let temporary = TempDir::new(data, "migration-import-").map_err(|e| Problem::Message(e.to_string()))?;
    let extracted = temporary.0.join("extracted");
    std::fs::create_dir(&extracted).map_err(|e| Problem::Message(e.to_string()))?;
    let manifest = verify_archive(&archive, Some(&extracted))?;
    if dry_run {
        return Ok(json!({"archive": archive.to_string_lossy(), "dry_run": true, "verified": true}));
    }
    let expected = archive.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if let Some(given) = confirmation {
        if given != expected {
            return fail(format!("With --yes you also need --confirm {}.", python_repr(&expected)));
        }
    }
    let optional = manifest.get("optional_content").and_then(Value::as_object).cloned().unwrap_or_default();
    let flag = |name: &str| optional.get(name).is_some_and(crate::downloads::truthy);
    let safety_include = include(flag("models"), flag("media"), flag("recordings"));
    let safety = create_export(data, &default_export_path(data, "pre-import-safety"), &safety_include, false, false)?;
    let cores: Vec<&str> = manifest["files"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| e.get("path")?.as_str())
        .filter(|p| p.starts_with("payload/core/") && p.ends_with(".tar.gz"))
        .collect();
    if cores.len() != 1 {
        return fail("The migration does not contain exactly one core backup.");
    }
    let core = parts(cores[0]).iter().fold(extracted.clone(), |p, piece| p.join(piece));
    let core_checksum = PathBuf::from(format!("{}.sha256", core.display()));
    if !core_checksum.is_file() {
        return fail("The core backup checksum is missing.");
    }
    let backups = backup_dir(data);
    std::fs::create_dir_all(&backups).map_err(|e| Problem::Message(e.to_string()))?;
    let core_name = core.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let installed = backups.join(&core_name);
    if installed.exists() && sha256_file(&installed).ok() != sha256_file(&core).ok() {
        return fail(format!("A different backup named {core_name} already exists."));
    }
    atomic_copy(&core, &installed)?;
    atomic_copy(&core_checksum, &PathBuf::from(format!("{}.sha256", installed.display())))?;
    let restored = crate::backup::restore(data, &core_name, crate::backup::DEFAULT_KEEP).map_err(|f| match f {
        crate::backup::Failure::Python => Problem::Python,
        other => Problem::Message(other.message()),
    })?;
    let config_root = extracted.join("payload").join("config");
    if config_root.is_dir() {
        for source in tree_files(&config_root)? {
            let relative = source.strip_prefix(&config_root).map_err(|_| Problem::Python)?;
            atomic_copy(&source, &data.join(relative))?;
        }
    }
    for (name, relative, root) in OPTIONAL {
        let source = parts(root).iter().fold(extracted.clone(), |p, piece| p.join(piece));
        if flag(name) && source.is_dir() {
            replace_tree(&source, &data.join(relative), &temporary.0)?;
        }
    }
    Ok(json!({
        "archive": archive.to_string_lossy(),
        "safety_archive": safety["archive"],
        "application_safety_backup": restored["safety_backup"],
        "restored_backup": restored["restored_backup"],
    }))
}

fn python_repr(text: &str) -> String {
    if text.contains('\'') && !text.contains('"') {
        format!("\"{text}\"")
    } else {
        format!("'{}'", text.replace('\\', "\\\\").replace('\'', "\\'"))
    }
}

/// `json.dumps(result, indent=2, ensure_ascii=False)`, cu cheile în ordinea din Python.
/// `include_order`: `optional_content` vine din opțiunile exportului (models, media, recordings).
fn print_json(value: &Value, order: &[&str], include_order: bool) {
    let render = |v: &Value| -> String {
        match v {
            Value::Object(map) if include_order && map.len() == 3 => {
                let item = |k: &str| map.get(k).map(Value::to_string).unwrap_or_else(|| "null".into());
                format!("{{\n    \"models\": {},\n    \"media\": {},\n    \"recordings\": {}\n  }}", item("models"), item("media"), item("recordings"))
            }
            other => serde_json::to_string_pretty(other).unwrap_or_default().replace('\n', "\n  "),
        }
    };
    let lines: Vec<String> = order
        .iter()
        .filter_map(|k| value.get(*k).map(|v| format!("  {}: {}", serde_json::to_string(k).unwrap_or_default(), render(v))))
        .collect();
    println!("{{\n{}\n}}", lines.join(",\n"));
}

/// `cloud-server migrate export|verify|import`, ca scripts/cloud-migrate.py.
pub(crate) fn command(data: &Path, arguments: &[String]) -> i32 {
    let flag = |name: &str| arguments.iter().any(|a| a == name);
    let value = |name: &str| arguments.iter().position(|a| a == name).and_then(|i| arguments.get(i + 1)).cloned();
    let result = match arguments.first().map(String::as_str) {
        Some("export") => {
            let wanted = include(flag("--include-models"), flag("--include-media"), flag("--include-recordings"));
            let output = value("--output").map(PathBuf::from).unwrap_or_else(|| default_export_path(data, "cloud-in-buzunar-migration"));
            create_export(data, &output, &wanted, flag("--force"), flag("--dry-run"))
        }
        Some("verify") if arguments.len() == 2 => verify_archive(Path::new(&arguments[1]), None).map(|manifest| {
            json!({
                "archive": absolute(Path::new(&arguments[1])).to_string_lossy(),
                "verified": true,
                "file_count": manifest.get("files").and_then(Value::as_array).map_or(0, Vec::len),
                "optional_content": manifest.get("optional_content").cloned().unwrap_or(json!({})),
            })
        }),
        Some("import") if arguments.len() >= 2 => {
            let archive = PathBuf::from(&arguments[1]);
            let dry_run = flag("--dry-run");
            let confirmation = if flag("--yes") {
                match value("--confirm") {
                    Some(confirmation) => Some(confirmation),
                    None => Some(String::new()),
                }
            } else if dry_run {
                None
            } else {
                let expected = absolute(&archive).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                print!("Type exactly IMPORT {expected} to restore: ");
                let _ = std::io::stdout().flush();
                let mut typed = String::new();
                let _ = std::io::stdin().read_line(&mut typed);
                if typed.trim() != format!("IMPORT {expected}") {
                    eprintln!("Error: The confirmation does not match the exact archive.");
                    return 1;
                }
                Some(expected)
            };
            restore_export(data, &archive, confirmation.as_deref(), dry_run)
        }
        _ => {
            eprintln!("Usage: cloud-server migrate export [--output PATH] [--include-models] [--include-media] [--include-recordings] [--force] [--dry-run] | verify ARCHIVE | import ARCHIVE [--yes --confirm NAME] [--dry-run]");
            return 2;
        }
    };
    let order: &[&str] = match (arguments.first().map(String::as_str), flag("--dry-run")) {
        (Some("export"), true) => &["archive", "dry_run", "optional_content"],
        (Some("export"), false) => &["archive", "sha256", "file_count", "optional_content"],
        (Some("verify"), _) => &["archive", "verified", "file_count", "optional_content"],
        (_, true) => &["archive", "dry_run", "verified"],
        _ => &["archive", "safety_archive", "application_safety_backup", "restored_backup"],
    };
    match result {
        Ok(value) => {
            print_json(&value, order, arguments.first().map(String::as_str) == Some("export"));
            0
        }
        Err(Problem::Message(message)) => {
            eprintln!("Error: {message}");
            1
        }
        Err(Problem::Python) => {
            eprintln!("Error: The archive cannot be opened safely.");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_rules() {
        let good = json!({"format": FORMAT_NAME, "version": 1, "optional_content": {"models": false, "media": true, "recordings": false},
            "files": [{"path": "payload/core/a.tar.gz", "size": 1, "sha256": "0".repeat(64)},
                      {"path": "payload/core/a.tar.gz.sha256", "size": true, "sha256": "f".repeat(64)},
                      {"path": "payload/media/x.mp4", "size": 2, "sha256": "a".repeat(64)}]});
        assert_eq!(check_manifest(good.as_object().unwrap()).unwrap().len(), 3);
        let mut bad = good.clone();
        bad["files"][2]["path"] = json!("payload/models/m.gguf");
        assert!(matches!(check_manifest(bad.as_object().unwrap()), Err(Problem::Message(m)) if m.contains("models")));
        assert!(validate_name("payload/../x").is_err() && validate_name("altceva").is_err() && validate_name("manifest.json").is_ok());
    }
}
