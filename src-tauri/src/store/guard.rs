//! Keeps other programs out of the open database, and notices when one gets in anyway.
//!
//! In its usual WAL mode SQLite maps a small helper file (`council.db-shm`) that every program using
//! the database shares. A program whose file locks this computer can't see (one in a virtual machine
//! that shares the disk) takes itself for the only user and cuts that file short; Council then dies
//! at its next write (SIGBUS, Dec 24 2026). So the app opens its database locked: SQLite keeps the
//! helper's contents in memory instead, and programs whose locks do work are refused.
//!
//! The lock belongs to the process, so it ends with it, crash or not; nothing is left to clean up.
//!
//! It can't stop a program with invisible locks from replacing the write-ahead log (`council.db-wal`),
//! which holds the newest changes. `Store::log_state` notices that, and `Store::rescue_to` saves a
//! copy through the connection that still has the original open.

use super::Store;
use anyhow::{bail, Context, Result};
use rusqlite::Connection;
use std::ffi::OsString;
use std::io::ErrorKind;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Long enough for a restart, where the old process is still exiting.
pub const WAIT: Duration = Duration::from_secs(15);

/// Another program has the database open.
#[derive(Debug)]
pub struct InUse;

impl std::fmt::Display for InUse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("another program has Council's database open")
    }
}
impl std::error::Error for InUse {}

/// Is the write-ahead log on disk still the one Council writes to?
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogState {
    Ours,
    /// Deleted. The database file is still ours, so writing everything into it loses nothing.
    Missing,
    /// The log is now another file, or the database is another file or gone.
    Replaced,
}

type FileId = (u64, u64);

pub(super) struct Files {
    db: PathBuf,
    log: PathBuf,
    db_id: FileId,
    log_id: FileId,
}

fn log_path(db: &Path) -> PathBuf {
    let mut p = OsString::from(db);
    p.push("-wal");
    p.into()
}

fn id(p: &Path) -> std::io::Result<FileId> {
    std::fs::metadata(p).map(|m| (m.dev(), m.ino()))
}

/// Wait until no program has the database open. Reads only the locks, so it is safe on a database
/// that is missing, damaged or about to be replaced by a restore. Call it before this process opens
/// the database: closing any handle on the file drops the process's own locks on it.
pub fn wait_until_free(db: &Path, wait: Duration) -> Result<()> {
    let f = match std::fs::File::open(db) {
        Ok(f) => f,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e).context("opening the database"),
    };
    let until = Instant::now() + wait;
    while locked(&f)? {
        if Instant::now() >= until {
            return Err(InUse.into());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

/// Every open WAL database holds a lock in this range (SQLite's PENDING, RESERVED and SHARED bytes).
fn locked(f: &std::fs::File) -> Result<bool> {
    // Zeroed is a valid flock; the fields that matter are set below.
    let mut l: libc::flock = unsafe { std::mem::zeroed() };
    l.l_type = libc::F_WRLCK as _;
    l.l_whence = libc::SEEK_SET as _;
    l.l_start = 0x4000_0000;
    l.l_len = 512;
    if unsafe { libc::fcntl(f.as_raw_fd(), libc::F_GETLK, &mut l) } != 0 {
        return Err(std::io::Error::last_os_error()).context("checking the database's locks");
    }
    Ok(l.l_type != libc::F_UNLCK as libc::c_short)
}

impl Store {
    /// Open the database for this process alone, until it exits. Fails with `InUse` if another
    /// program still has it open after `wait`.
    pub fn open_locked(path: &Path, wait: Duration) -> Result<Self> {
        let conn = Connection::open(path).context("opening the database")?;
        conn.busy_timeout(wait)?;
        // Before anything reads the file: SQLite chooses where to keep the helper's contents then.
        conn.pragma_update(None, "locking_mode", "EXCLUSIVE")?;
        // In WAL mode the first use takes the lock and keeps it.
        let lock = |c: &Connection| -> rusqlite::Result<()> {
            c.pragma_update(None, "journal_mode", "WAL")?;
            c.execute_batch("BEGIN EXCLUSIVE; COMMIT;")
        };
        if let Err(e) = lock(&conn) {
            use rusqlite::ErrorCode::{DatabaseBusy, DatabaseLocked};
            return Err(match e.sqlite_error_code() {
                Some(DatabaseBusy | DatabaseLocked) => InUse.into(),
                _ => anyhow::Error::new(e).context("locking the database"),
            });
        }
        // The list of workers alone is over 10 MB in a large database, and it is read over and over.
        // With SQLite's own 2 MB every one of those reads goes to the disk again.
        conn.pragma_update(None, "cache_size", -32 * 1024)?;
        let mut store = Self::init(conn)?;
        // SQLite follows a link and keeps the log beside the real file.
        let db = path.canonicalize().context("finding the database")?;
        let log = log_path(&db);
        store.files = Some(Files { db_id: id(&db)?, log_id: id(&log).context("finding the database's log")?, db, log });
        Ok(store)
    }

    /// None when it can't be told (no locked file, or the folder can't be read just now).
    pub fn log_state(&self) -> Option<LogState> {
        let f = self.files.as_ref()?;
        match id(&f.db) {
            Ok(now) if now == f.db_id => {}
            Ok(_) => return Some(LogState::Replaced),
            Err(e) if e.kind() == ErrorKind::NotFound => return Some(LogState::Replaced),
            Err(_) => return None,
        }
        match id(&f.log) {
            Ok(now) if now == f.log_id => Some(LogState::Ours),
            Ok(_) => Some(LogState::Replaced),
            Err(e) if e.kind() == ErrorKind::NotFound => Some(LogState::Missing),
            Err(_) => None,
        }
    }

    /// Is `path` the open database? Council must not open it as an ordinary file: closing it again
    /// would drop the lock.
    pub fn is_database(&self, path: &Path) -> bool {
        self.files.as_ref().is_some_and(|f| id(path).is_ok_and(|i| i == f.db_id))
    }

    /// Save everything Council has, newest changes included, as a new checked database in `dir`.
    pub fn rescue_to(&self, dir: &Path) -> Result<PathBuf> {
        crate::paths::private_dir(dir)?;
        let size: i64 = self.conn().query_row("SELECT page_count * page_size FROM pragma_page_count, pragma_page_size", [], |r| r.get(0))?;
        if free_space(dir)? < size as u64 + size as u64 / 10 {
            bail!("not enough free disk space");
        }
        let to = dir.join(format!("council-{}.db", super::now_ms()));
        let tmp = to.with_extension("partial");
        let saved = self.snapshot_to(&tmp).and_then(|()| {
            let ok: String = Connection::open(&tmp)?.query_row("PRAGMA integrity_check(1)", [], |r| r.get(0))?;
            if ok != "ok" {
                bail!("the copy is damaged");
            }
            std::fs::File::open(&tmp)?.sync_all()?;
            Ok(std::fs::rename(&tmp, &to)?)
        });
        if saved.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        saved.map(|()| to)
    }

    /// With the log deleted, only the database file outlives Council: write what the log holds into
    /// it. Does nothing in any other state.
    pub fn save_missing_log(&self) -> Result<()> {
        if self.log_state() == Some(LogState::Missing) {
            let busy: i64 = self.conn().query_row("PRAGMA wal_checkpoint(FULL)", [], |r| r.get(0))?;
            if busy != 0 {
                bail!("the database was busy");
            }
        }
        Ok(())
    }
}

fn free_space(dir: &Path) -> Result<u64> {
    let c = std::ffi::CString::new(dir.as_os_str().as_bytes())?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 {
        return Err(std::io::Error::last_os_error()).context("checking free disk space");
    }
    Ok(s.f_bavail as u64 * s.f_frsize as u64)
}

#[cfg(test)]
mod tests;
