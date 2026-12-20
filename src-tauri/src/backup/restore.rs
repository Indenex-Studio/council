//! Startup only, before opening SQLite. Publish the main file before finalizing sync state.
use super::PROJECT_PARTS;
use crate::store::auto_merge::prepare_restore;
use anyhow::{ensure, Context, Result};
use std::fs;
use std::os::unix::{
    fs::{MetadataExt, OpenOptionsExt},
    io::AsRawFd,
};
use std::path::{Path, PathBuf};

const RECOVERY: &str = "restore-incomplete";

/// Even an unreadable or dangling marker must block startup and sync.
pub(crate) fn check_startup(data: &Path) -> Result<()> {
    let marker = data.join(RECOVERY);
    match marker.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e).with_context(|| format!("Cannot check {}", marker.display())),
        Ok(_) => anyhow::bail!(
            "Restore interrupted. Manual recovery required before starting Council. Inspect {} for recovery paths. Keep all copies until the database, settings, media and sync state agree.",
            marker.display()
        ),
    }
}

// Never detach SQLite from a journal, even a seemingly empty one. Only
// SQLite can decide whether recovery is needed. Leave the entire set intact.
fn single_file(dir: &Path) -> Result<()> {
    for name in ["council.db-wal", "council.db-shm", "council.db-journal"] {
        match dir.join(name).symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
            Ok(_) => anyhow::bail!("Restore refused: {} has {name}. Close Council and allow SQLite recovery before retrying.", dir.display()),
        }
    }
    Ok(())
}

// Startup only. Linux open-file-description locks conflict with the POSIX
// byte-range locks of SQLite's Unix VFS. Cover the whole file (including
// locking bytes beyond EOF) without opening SQLite or creating a WAL.
fn lock_database(dir: &Path) -> Result<Option<fs::File>> {
    single_file(dir)?;
    let path = dir.join("council.db");
    let file = match fs::OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&path)
    {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    ensure!(file.metadata()?.is_file(), "Invalid database file");
    // SAFETY: zero is a valid flock initializer (start=0, length=0 to EOF).
    // fcntl reads this structure synchronously while the descriptor is live.
    let mut lock: libc::flock = unsafe { std::mem::zeroed() };
    lock.l_type = libc::F_WRLCK as _;
    lock.l_whence = libc::SEEK_SET as _;
    if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_OFD_SETLK, &lock) } == -1 {
        return Err(std::io::Error::last_os_error()).with_context(|| {
            format!(
                "Restore refused: cannot exclusively lock {}",
                path.display()
            )
        });
    }
    let actual = file.metadata()?;
    let current = path.symlink_metadata()?;
    ensure!(
        (actual.dev(), actual.ino()) == (current.dev(), current.ino()),
        "Database changed during restore"
    );
    single_file(dir)?;
    Ok(Some(file))
}

#[derive(Default)]
struct Moves(Vec<(PathBuf, PathBuf)>);

impl Moves {
    fn take(&mut self, from: &Path, to: &Path) -> Result<()> {
        if !from.try_exists()? {
            return Ok(());
        }
        ensure!(!to.try_exists()?, "Restore collision at {}", to.display());
        fs::create_dir_all(to.parent().unwrap())?;
        fs::rename(from, to)?;
        self.0.push((from.to_owned(), to.to_owned()));
        Ok(())
    }

    fn media(&mut self, from: &Path, to: &Path) -> Result<()> {
        self.take(&from.join("artifacts"), &to.join("artifacts"))?;
        let projects = from.join("projects");
        if projects.try_exists()? {
            ensure!(
                projects.symlink_metadata()?.is_dir(),
                "Invalid project directory"
            );
            for entry in fs::read_dir(projects)? {
                let entry = entry?;
                ensure!(entry.file_type()?.is_dir(), "Invalid project folder");
                for part in PROJECT_PARTS {
                    self.take(
                        &entry.path().join(part),
                        &to.join("projects").join(entry.file_name()).join(part),
                    )?;
                }
            }
        }
        Ok(())
    }

    fn rollback(self) -> Result<()> {
        let mut failure = None;
        for (from, to) in self.0.into_iter().rev() {
            if let Err(e) = fs::rename(to, from) {
                failure = Some(e);
            }
        }
        if let Some(e) = failure {
            return Err(e.into());
        }
        Ok(())
    }
}

pub(super) fn install(
    data: &Path,
    pending: &Path,
    keep: &Path,
    settings: &Path,
    sync: bool,
    state: (&Path, &[u8]),
    write_settings: impl FnOnce(&Path) -> Result<()>,
) -> Result<()> {
    check_startup(data)?;
    let stage = tempfile::tempdir_in(data)?;
    let config = tempfile::tempdir_in(settings.parent().context("Missing config directory")?)?;
    let source = pending.join("council.db");
    ensure!(
        pending.symlink_metadata()?.is_dir() && source.symlink_metadata()?.is_file(),
        "Invalid restore database"
    );
    let _source_lock = lock_database(pending)?.context("Missing backup database")?;
    let live = lock_database(data)?;
    let incoming = stage.path().join("incoming.db");
    fs::copy(source, &incoming)?;
    prepare_restore(&incoming)?;
    let new_settings = config.path().join("incoming.toml");
    write_settings(&new_settings)?;

    let old = stage.path().join("previous");
    fs::create_dir(&old)?;
    let db = data.join("council.db");
    if live.is_some() {
        // An interrupted install must not leave the recovery copy sharing
        // an inode with the database that will reopen on the next startup.
        fs::copy(&db, old.join("council.db"))?;
    }
    if settings.try_exists()? {
        fs::copy(settings, old.join("settings.toml"))?;
    }
    let (state_file, bytes) = state;
    let new_state = stage.path().join("incoming-state.json");
    fs::write(&new_state, bytes)?;
    if state_file.try_exists()? {
        fs::copy(state_file, old.join("state.json"))?;
    }
    fs::create_dir_all(state_file.parent().context("Missing state directory")?)?;

    // Publish a complete, exclusive marker before the first rename. The
    // paths are for human inspection only. Never replay a partial install.
    let marker = data.join(RECOVERY);
    let manifest = stage.path().join("recovery.txt");
    fs::write(&manifest, format!(
        "Interrupted restore. Preserve all copies and reconcile manually.\nPrevious data = {}\nData stage = {}\nSettings stage = {}\nPending checkout = {}\n",
        keep.display(), stage.path().display(), config.path().display(), pending.display()
    ))?;
    fs::hard_link(&manifest, &marker)?;
    let mut moves = Moves::default();
    let result: Result<()> = (|| {
        if sync {
            moves.take(keep, &stage.path().join("previous-sync"))?;
        }
        moves.take(&old, keep)?;
        // Claim the complete pending tree before taking any of its media.
        // A process exit must not leave a partial checkout queued for retry.
        let consumed = stage.path().join("consumed");
        moves.take(pending, &consumed)?;
        moves.media(data, keep)?;
        let media = consumed.join("data");
        if media.try_exists()? {
            ensure!(media.symlink_metadata()?.is_dir(), "Invalid backup media");
            moves.media(&media, data)?;
        }
        moves.take(settings, &config.path().join("previous.toml"))?;
        moves.take(&new_settings, settings)?;
        single_file(data)?;
        if live.is_some() {
            fs::rename(&incoming, &db)?;
        } else {
            // Do not overwrite a DB created since preflight.
            fs::hard_link(&incoming, &db)?;
        }
        Ok(())
    })();
    // Once the database is published, rolling back just media/settings
    // would itself mix generations. Keep the marker through sync bookkeeping.
    let clear = || fs::rename(&marker, stage.path().join("finished"));
    let outcome = match result {
        Err(error) => match moves.rollback() {
            Ok(()) => match clear() {
                Ok(()) => return Err(error),
                Err(e) => Err(anyhow::anyhow!(
                    "{error:#}. Cannot retire restore marker: {e}"
                )),
            },
            Err(undo) => Err(anyhow::anyhow!("{error:#}. Rollback failed: {undo}")),
        },
        Ok(()) => fs::rename(new_state, state_file)
            .and_then(|_| clear())
            .context("Cannot finalize restore"),
    };
    if let Err(error) = outcome {
        let files = stage.keep();
        let settings = config.keep();
        anyhow::bail!(
            "{error:#}. Inspect {} and {}",
            files.display(),
            settings.display()
        );
    }
    Ok(())
}
