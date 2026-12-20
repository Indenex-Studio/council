//! Startup only, before opening SQLite. Publish the main file last.
use super::PROJECT_PARTS;
use crate::store::auto_merge::prepare_restore;
use anyhow::{ensure, Context, Result};
use std::fs;
use std::path::{Path, PathBuf};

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
    write_settings: impl FnOnce(&Path) -> Result<()>,
) -> Result<()> {
    let stage = tempfile::tempdir_in(data)?;
    let config = tempfile::tempdir_in(settings.parent().context("Missing config directory")?)?;
    let source = pending.join("council.db");
    ensure!(
        pending.symlink_metadata()?.is_dir() && source.symlink_metadata()?.is_file(),
        "Invalid restore database"
    );
    let sidecars = ["council.db-wal", "council.db-shm", "council.db-journal"];
    for name in sidecars {
        ensure!(
            !pending.join(name).try_exists()?,
            "Expected a single-file backup"
        );
    }
    let incoming = stage.path().join("incoming.db");
    fs::copy(source, &incoming)?;
    prepare_restore(&incoming)?;
    let new_settings = config.path().join("incoming.toml");
    write_settings(&new_settings)?;

    let old = stage.path().join("previous");
    fs::create_dir(&old)?;
    let db = data.join("council.db");
    if db.try_exists()? {
        fs::hard_link(&db, old.join("council.db"))?;
    }
    if settings.try_exists()? {
        fs::copy(settings, old.join("settings.toml"))?;
    }
    let mut moves = Moves::default();
    let result: Result<()> = (|| {
        if sync {
            moves.take(keep, &stage.path().join("previous-sync"))?;
        }
        moves.take(&old, keep)?;
        moves.media(data, keep)?;
        let media = pending.join("data");
        if media.try_exists()? {
            ensure!(media.symlink_metadata()?.is_dir(), "Invalid backup media");
            moves.media(&media, data)?;
        }
        moves.take(settings, &config.path().join("previous.toml"))?;
        moves.take(&new_settings, settings)?;
        moves.take(pending, &stage.path().join("consumed"))?;
        for name in sidecars {
            moves.take(&data.join(name), &keep.join(name))?;
        }
        fs::rename(&incoming, &db)?;
        Ok(())
    })();
    if let Err(error) = result {
        if let Err(undo) = moves.rollback() {
            // Never let tempdir cleanup destroy the only remaining originals.
            let files = stage.keep();
            let settings = config.keep();
            anyhow::bail!(
                "{error:#}. Rollback failed ({undo}). Inspect {} and {}",
                files.display(),
                settings.display()
            );
        }
        return Err(error);
    }
    Ok(())
}
