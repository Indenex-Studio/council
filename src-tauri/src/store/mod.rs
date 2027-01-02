//! SQLite store. One connection behind a mutex; every query lives in this module.

pub(crate) mod blocks;
mod chats;
mod projects;
pub(crate) mod schema;
mod signoff;
mod visuals;
mod devices;
mod coordinator_notes;
mod followups;
pub mod guard;
mod knowledge;
mod parked;
mod topics;

pub use chats::{Chat, Message, NewMessage, Seat};
pub use projects::{CloudDisconnect, CloudDisconnectCause, CloudMonitor, validate_short, Decision, Item, PlayerReports, Project, ProjectInput, ReceiptBinding, Thread, WebSession, WorkerTools};
pub use visuals::{NewVisual, Visual};
pub use devices::Device;
pub use coordinator_notes::CoordinatorNote;
pub(crate) use coordinator_notes::insert_coordinator_note;
pub use followups::Followup;
pub use knowledge::{Entry, Hit, NewEntry};
pub use parked::{NewParked, Parked, PARK_STATUSES};
pub use topics::{NewTopic, Topic, TopicFilter};

use crate::backends::{Account, BackendKind};
use anyhow::{bail, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub struct Store {
    conn: Mutex<Connection>,
    pub(crate) handoffs: std::sync::atomic::AtomicBool,
    /// The files a locked database was opened with (see `guard`).
    files: Option<guard::Files>,
    /// What each Codex worker's saved stream said up to where it was last read.
    streams: Mutex<projects::Streams>,
    /// How often a whole timeline was read, for the tests of what may not do that.
    #[cfg(test)]
    pub(crate) whole: std::sync::atomic::AtomicUsize,
}

pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

impl Store {
    /// Shared with other connections. The app itself uses `open_locked` (see `guard`).
    pub fn open(path: &Path) -> Result<Self> {
        let conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        Self::init(conn)
    }

    #[cfg(test)]
    pub fn in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    // Read before the rows. A concurrent write can force a redundant refresh but
    // cannot stamp an old result with the new revision.
    pub fn thread_revision(&self, id: &str) -> Result<i64> {
        Ok(self.conn().query_row("SELECT history_rev FROM threads WHERE id = ?1", [id], |r| r.get(0))?)
    }

    pub fn chat_revision(&self, id: &str) -> Result<i64> {
        Ok(self.conn().query_row("SELECT history_rev FROM chats WHERE id = ?1", [id], |r| r.get(0))?)
    }

    /// Rows changed through this connection since it opened (to notice changes worth syncing).
    pub fn change_count(&self) -> u64 {
        self.conn.lock().unwrap_or_else(|e| e.into_inner()).total_changes()
    }

    /// A consistent copy of the whole database (for backups), written to a new file.
    pub fn snapshot_to(&self, path: &std::path::Path) -> Result<()> {
        let p = path.to_str().context("backup path is not UTF-8")?;
        self.conn.lock().unwrap_or_else(|e| e.into_inner()).execute("VACUUM INTO ?1", [p])?;
        Ok(())
    }

    fn init(conn: Connection) -> Result<Self> {
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        schema::migrate(&conn)?;
        crate::orchestration::init(&conn)?;
        // Best effort: a stale device reading only delays launches, it must not stop Council opening.
        if let Err(e) = crate::orchestration::events::forget_device_usage(&conn) {
            eprintln!("council: could not clear usage recorded by device workers: {e:#}");
        }
        crate::projects::throughput::init(&conn)?;
        crate::projects::delivery::init(&conn)?;
        crate::projects::leads::init(&conn)?;
        crate::projects::looks::init(&conn)?;
        crate::projects::pause::init(&conn)?;
        crate::projects::rounds::init(&conn)?;
        crate::projects::worktree_cleanup::init(&conn)?;
        crate::orchestration::web_refusal::init(&conn)?;
        coordinator_notes::init(&conn)?;
        blocks::init(&conn)?;
        Ok(Self { conn: Mutex::new(conn), handoffs: Default::default(), files: None, streams: Default::default(), #[cfg(test)] whole: Default::default() })
    }

    pub(crate) fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|p| p.into_inner())
    }

    // ---- accounts -------------------------------------------------------------------------

    pub fn accounts(&self) -> Result<Vec<Account>> {
        let c = self.conn();
        let mut st = c.prepare("SELECT id, kind, name, folder FROM accounts ORDER BY sort, created_at")?;
        let rows = st.query_map([], |r| {
            let kind: String = r.get(1)?;
            let folder: Option<String> = r.get(3)?;
            Ok((r.get::<_, String>(0)?, kind, r.get::<_, String>(2)?, folder))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, kind, name, folder) = row?;
            out.push(Account { id, kind: BackendKind::parse(&kind)?, name, folder: folder.map(PathBuf::from) });
        }
        Ok(out)
    }

    pub fn account(&self, id: &str) -> Result<Account> {
        self.accounts()?.into_iter().find(|a| a.id == id).with_context(|| format!("no account with id {id}"))
    }

    pub fn add_account(&self, kind: BackendKind, name: &str, folder: Option<&Path>) -> Result<Account> {
        let name = clean_name(name)?;
        let existing = self.accounts()?;
        if existing.iter().any(|a| a.kind == kind && a.folder.as_deref() == folder) {
            bail!("An account with that folder already exists");
        }
        if existing.iter().any(|a| a.name.eq_ignore_ascii_case(&name)) {
            bail!("An account named {name:?} already exists");
        }
        let id = uuid::Uuid::new_v4().to_string();
        let sort = existing.len() as i64;
        self.conn().execute(
            "INSERT INTO accounts(id, kind, name, folder, sort, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![id, kind.as_str(), name, folder.map(|p| p.to_string_lossy().into_owned()), sort, now()],
        )?;
        self.account(&id)
    }

    pub fn rename_account(&self, id: &str, name: &str) -> Result<Account> {
        let name = clean_name(name)?;
        if self.accounts()?.iter().any(|a| a.id != id && a.name.eq_ignore_ascii_case(&name)) {
            bail!("An account named {name:?} already exists");
        }
        let n = self.conn().execute("UPDATE accounts SET name = ?1 WHERE id = ?2", params![name, id])?;
        if n == 0 {
            bail!("no account with id {id}");
        }
        self.account(id)
    }

    pub fn remove_account(&self, id: &str) -> Result<()> {
        let n = self.conn().execute("DELETE FROM accounts WHERE id = ?1", params![id])?;
        if n == 0 {
            bail!("no account with id {id}");
        }
        Ok(())
    }

    /// First run only: add the accounts that obviously exist in `home`.
    /// Folders are detected by name only; nothing inside them is read.
    pub fn seed_accounts(&self, home: &Path) -> Result<()> {
        let done: Option<String> =
            self.conn().query_row("SELECT value FROM meta WHERE key = 'seeded'", [], |r| r.get(0)).optional()?;
        if done.is_some() {
            return Ok(());
        }
        if home.join(".claude").is_dir() || home.join(".claude.json").is_file() {
            self.add_account(BackendKind::Claude, "Claude", None)?;
        }
        let mut extra: Vec<PathBuf> = std::fs::read_dir(home)
            .map(|rd| {
                rd.filter_map(|e| e.ok())
                    .map(|e| e.path())
                    .filter(|p| p.is_dir())
                    .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with(".claude-")))
                    .collect()
            })
            .unwrap_or_default();
        extra.sort();
        for (i, p) in extra.iter().enumerate() {
            let label = p.file_name().and_then(|n| n.to_str()).unwrap_or("").trim_start_matches('.');
            let _ = self.add_account(BackendKind::Claude, &format!("Claude {} ({label})", i + 2), Some(p));
        }
        if home.join(".codex").is_dir() {
            self.add_account(BackendKind::Codex, "ChatGPT", None)?;
        }
        self.conn().execute("INSERT INTO meta(key, value) VALUES ('seeded', '1')", [])?;
        Ok(())
    }
}

fn clean_name(name: &str) -> Result<String> {
    let n = name.trim();
    if n.is_empty() || n.chars().count() > 48 {
        bail!("Name must be 1 to 48 characters");
    }
    if n.chars().any(|c| c.is_control()) {
        bail!("Name has control characters");
    }
    Ok(n.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_is_a_full_copy() {
        let t = tempfile::tempdir().unwrap();
        let s = Store::open(&t.path().join("a.db")).unwrap();
        s.add_account(BackendKind::Claude, "Claude", None).unwrap();
        let out = t.path().join("snap.db");
        s.snapshot_to(&out).unwrap();
        let c = Store::open(&out).unwrap();
        assert_eq!(c.accounts().unwrap().len(), s.accounts().unwrap().len());
    }

    #[test]
    fn account_crud() {
        let s = Store::in_memory().unwrap();
        let a = s.add_account(BackendKind::Claude, "Claude", None).unwrap();
        let b = s.add_account(BackendKind::Claude, "Work", Some(Path::new("/h/.claude-new"))).unwrap();
        assert!(s.add_account(BackendKind::Claude, "Again", None).is_err(), "same folder twice");
        assert!(s.add_account(BackendKind::Codex, "work", None).is_err(), "same name twice");
        s.add_account(BackendKind::Codex, "ChatGPT", None).unwrap(); // default codex is a different kind
        assert_eq!(s.accounts().unwrap().len(), 3);
        assert_eq!(s.rename_account(&b.id, "Second").unwrap().name, "Second");
        s.remove_account(&a.id).unwrap();
        assert!(s.remove_account(&a.id).is_err());
        assert!(s.account("nope").is_err());
        assert!(s.rename_account("nope", "x").is_err());
    }

    #[test]
    fn seeding_detects_folders_once() {
        let t = tempfile::tempdir().unwrap();
        let h = t.path();
        std::fs::create_dir(h.join(".claude")).unwrap();
        std::fs::create_dir(h.join(".claude-new")).unwrap();
        std::fs::write(h.join(".claude.json.backup"), "{}").unwrap(); // a file: ignored
        std::fs::create_dir(h.join(".codex")).unwrap();
        let s = Store::in_memory().unwrap();
        s.seed_accounts(h).unwrap();
        let acc = s.accounts().unwrap();
        assert_eq!(acc.len(), 3);
        assert_eq!(acc[0].folder, None);
        assert_eq!(acc[1].folder.as_deref(), Some(h.join(".claude-new").as_path()));
        assert_eq!(acc[2].kind, BackendKind::Codex);
        s.remove_account(&acc[0].id).unwrap();
        s.seed_accounts(h).unwrap();
        assert_eq!(s.accounts().unwrap().len(), 2, "seeding runs only on first start");
    }
}

#[cfg(test)]
mod migrate_real_copy {
    /// Real: migrate a raw copy of an installed Council database (COUNCIL_MIGRATE_DB), then read it.
    #[test]
    #[ignore]
    fn migrates_a_copy_of_an_installed_database() {
        let path = std::path::PathBuf::from(std::env::var("COUNCIL_MIGRATE_DB").expect("COUNCIL_MIGRATE_DB"));
        let s = super::Store::open(&path).unwrap();
        let v: i64 = s.conn().query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        let projects = s.projects().unwrap();
        let threads = s.threads(None).unwrap();
        let ok: String = s.conn().query_row("PRAGMA integrity_check", [], |r| r.get(0)).unwrap();
        println!("MIGRATED user_version={v} projects={} threads={} integrity={ok}", projects.len(), threads.len());
        assert_eq!(ok, "ok");
        // Opening again is a no-op.
        drop(s);
        let s = super::Store::open(&path).unwrap();
        assert_eq!(s.threads(None).unwrap().len(), threads.len());
    }
}

#[cfg(test)]
mod settings_real_copy {
    /// Real: load a copy of an installed settings.toml (COUNCIL_MIGRATE_SETTINGS) unchanged.
    #[test]
    #[ignore]
    fn loads_a_copy_of_installed_settings() {
        let path = std::path::PathBuf::from(std::env::var("COUNCIL_MIGRATE_SETTINGS").expect("COUNCIL_MIGRATE_SETTINGS"));
        let before = std::fs::read_to_string(&path).unwrap();
        let s = crate::settings::Settings::load(&path).unwrap();
        println!("SETTINGS auto_approve={} delegates={} resume={}", s.auto_approve, s.coordinator_delegates, s.resume_after_restart);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before, "loading never rewrites the file");
    }
}
