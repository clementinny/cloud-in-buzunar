//! Connections to the server's database, kept open between requests.
//!
//! Opening SQLite reads and parses the whole schema: measured on the A70, about 3.7 ms of CPU,
//! against 0.1 ms for a typical query. A connection is therefore put back instead of closed.
//!
//! A kept connection must never answer from another database. It is dropped if the file was
//! replaced, and it forgets its cached pages if the file changed while it was idle: SQLite
//! itself compares a counter in the file, which can repeat after a backup is restored.

use rusqlite::{Connection, OpenFlags};
use std::{
    ops::{Deref, DerefMut},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::Mutex,
    time::Duration,
};

/// More than this many at once are opened and closed as before.
const KEPT: usize = 6;
/// Pages cached by each connection; the default would allow 2 MB for each.
const CACHE_KB: i64 = 512;

#[derive(Clone, Copy, PartialEq)]
struct File {
    device: u64,
    inode: u64,
}

#[derive(Clone, Copy, PartialEq)]
struct Content {
    size: u64,
    changed: (i64, i64),
}

fn look(path: &Path) -> Option<(File, Content)> {
    let meta = std::fs::metadata(path).ok()?;
    let content = Content { size: meta.len(), changed: (meta.mtime(), meta.mtime_nsec()) };
    Some((File { device: meta.dev(), inode: meta.ino() }, content))
}

#[derive(Clone, PartialEq)]
struct Kind {
    path: PathBuf,
    write: bool,
    foreign_keys: bool,
}

struct Idle {
    kind: Kind,
    file: File,
    content: Content,
    connection: Connection,
}

static IDLE: Mutex<Vec<Idle>> = Mutex::new(Vec::new());

fn idle() -> std::sync::MutexGuard<'static, Vec<Idle>> {
    IDLE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Used like a `Connection`; returns itself for the next request when dropped.
pub(crate) struct Db {
    connection: Option<Connection>,
    kind: Kind,
    file: Option<File>,
}

impl Deref for Db {
    type Target = Connection;

    fn deref(&self) -> &Connection {
        self.connection.as_ref().expect("present until dropped")
    }
}

impl DerefMut for Db {
    fn deref_mut(&mut self) -> &mut Connection {
        self.connection.as_mut().expect("present until dropped")
    }
}

impl Drop for Db {
    fn drop(&mut self) {
        let Some(connection) = self.connection.take() else { return };
        // Never keep one left inside a transaction, or one whose work ended in a panic.
        if std::thread::panicking() || !connection.is_autocommit() {
            return;
        }
        let Some((file, content)) = look(&self.kind.path).filter(|(file, _)| Some(*file) == self.file) else { return };
        let mut idle = idle();
        if idle.len() < KEPT {
            idle.push(Idle { kind: self.kind.clone(), file, content, connection });
        }
    }
}

fn take(kind: &Kind, file: File, content: Content) -> Option<Connection> {
    let mut idle = idle();
    // Anything kept for a file that is no longer there is of no use to anybody.
    idle.retain(|i| i.kind.path != kind.path || i.file == file);
    let found = idle.iter().rposition(|i| i.kind == *kind)?;
    let found = idle.swap_remove(found);
    drop(idle);
    if found.content != content {
        found.connection.execute_batch("PRAGMA shrink_memory").ok()?;
    }
    Some(found.connection)
}

/// `wait`: how long to wait for another writer.
pub(crate) fn open(path: &Path, write: bool, foreign_keys: bool, wait: Duration) -> rusqlite::Result<Db> {
    let kind = Kind { path: path.to_owned(), write, foreign_keys };
    let seen = look(path);
    if let Some(connection) = seen.and_then(|(file, content)| take(&kind, file, content)) {
        connection.busy_timeout(wait)?;
        return Ok(Db { connection: Some(connection), kind, file: seen.map(|(file, _)| file) });
    }
    let flags = if write { OpenFlags::SQLITE_OPEN_READ_WRITE } else { OpenFlags::SQLITE_OPEN_READ_ONLY };
    let connection = Connection::open_with_flags(path, flags)?;
    connection.busy_timeout(wait)?;
    connection.pragma_update(None, "cache_size", -CACHE_KB)?;
    if foreign_keys {
        connection.pragma_update(None, "foreign_keys", true)?;
    }
    Ok(Db { connection: Some(connection), kind, file: seen.map(|(file, _)| file) })
}

#[cfg(test)]
mod tests {
    use super::*;

    const WAIT: Duration = Duration::from_secs(2);

    fn made(name: &str, value: i64) -> PathBuf {
        let path = std::env::temp_dir().join(format!("cloud-db-{}-{name}.sqlite3", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let db = Connection::open(&path).unwrap();
        db.execute_batch(&format!("CREATE TABLE t (v INTEGER); INSERT INTO t VALUES ({value});")).unwrap();
        path
    }

    fn read(path: &Path) -> i64 {
        open(path, false, false, WAIT).unwrap().query_row("SELECT v FROM t", [], |r| r.get(0)).unwrap()
    }

    fn kept(path: &Path) -> usize {
        idle().iter().filter(|i| i.kind.path == path).count()
    }

    #[test]
    fn a_connection_is_used_again_and_sees_new_data() {
        let path = made("again", 1);
        assert_eq!((read(&path), kept(&path)), (1, 1));
        open(&path, true, false, WAIT).unwrap().execute("UPDATE t SET v = 2", []).unwrap();
        assert_eq!((read(&path), kept(&path)), (2, 2), "one for reading, one for writing");
        assert!(open(&path, false, false, WAIT).unwrap().execute("UPDATE t SET v = 3", []).is_err(), "still read-only");
        std::fs::remove_file(&path).unwrap();
        assert!(open(&path, false, false, WAIT).is_err());
    }

    #[test]
    fn a_replaced_database_is_noticed() {
        let (path, other) = (made("old", 1), made("new", 7));
        assert_eq!(read(&path), 1);
        std::fs::rename(&other, &path).unwrap();
        assert_eq!((read(&path), kept(&path)), (7, 1));
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_restored_backup_cannot_hide_behind_an_equal_counter() {
        let path = made("restored", 1);
        let saved = std::fs::read(&path).unwrap();
        let change = |value: i64| Connection::open(&path).unwrap().execute("UPDATE t SET v = ?1", [value]).unwrap();
        change(5);
        assert_eq!(read(&path), 5);
        // The same bytes again, then another change: SQLite's counter is the same as when 5 was read.
        std::thread::sleep(Duration::from_millis(20));
        std::fs::write(&path, &saved).unwrap();
        change(6);
        assert_eq!(read(&path), 6);
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn an_unfinished_transaction_is_not_passed_on() {
        let path = made("unfinished", 1);
        open(&path, true, false, WAIT).unwrap().execute_batch("BEGIN IMMEDIATE; UPDATE t SET v = 9;").unwrap();
        assert_eq!((kept(&path), read(&path)), (0, 1));
        std::fs::remove_file(&path).unwrap();
    }
}
