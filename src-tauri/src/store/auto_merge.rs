//! Consent and a single submission per verified new draft. No project JSON
//! (including Remote project updates) can create either record.
use anyhow::{ensure, Result};
use rusqlite::{params, Connection, OptionalExtension};

/// Caller owns the transaction and user_version. Safe to repeat on the
/// original T198 schema or a database that has never had these tables.
pub(crate) fn ensure_schema(db: &Connection) -> Result<()> {
    db.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS auto_merge_consent(
            project TEXT PRIMARY KEY REFERENCES projects(id) ON DELETE CASCADE,
            epoch TEXT UNIQUE NOT NULL
        );
        CREATE TRIGGER IF NOT EXISTS reset_auto_merge AFTER UPDATE OF github_repo, base_branch, repo_path ON projects
        WHEN OLD.github_repo IS NOT NEW.github_repo OR OLD.base_branch IS NOT NEW.base_branch
            OR OLD.repo_path IS NOT NEW.repo_path
        BEGIN DELETE FROM auto_merge_consent WHERE project=NEW.id; END;
        CREATE TABLE IF NOT EXISTS auto_merge_draft(
            worker TEXT PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE,
            epoch TEXT NOT NULL REFERENCES auto_merge_consent(epoch) ON DELETE CASCADE,
            url TEXT NOT NULL, sha TEXT NOT NULL, review TEXT NOT NULL, signoff TEXT,
            attempted INTEGER NOT NULL DEFAULT 0
        );
        "#,
    )?;
    Ok(())
}

/// Strip device-local authority from a staged database before exporting it
/// or replacing the live DB. Older snapshots can contain unused tickets even
/// after the user has submitted or cancelled them on another timeline.
pub(crate) fn sanitize_snapshot(path: &std::path::Path) -> Result<()> {
    use rusqlite::OpenFlags;
    let mut db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    db.pragma_update(None, "trusted_schema", false)?;
    // Only the main file is renamed. Never leave the invalidation in a WAL.
    let mode: String = db.query_row("PRAGMA journal_mode=DELETE", [], |row| row.get(0))?;
    ensure!(
        mode == "delete",
        "Cannot safely sanitize the backup database"
    );
    clear_authorizations(&mut db)
}

/// Run the host's normal upgrade on the private copy, before any live file
/// moves. Imported queues are already held even if a prior export lost drafts.
pub(crate) fn prepare_restore(path: &std::path::Path) -> Result<()> {
    sanitize_snapshot(path)?;
    let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    db.pragma_update(None, "trusted_schema", false)?;
    db.pragma_update(None, "foreign_keys", true)?;
    ensure!(
        db.table_exists(None, "projects")?,
        "Missing Council database"
    );
    super::schema::migrate(&db)?;
    // Standalone monitor v20 occupied the reservation migration's slot.
    // Only a host with the reconciliation migration can restore that layout.
    db.prepare("SELECT cloud, cloud_phase, reserved_repo, reserved_path FROM threads LIMIT 0")?;
    db.close().map_err(|(_, e)| e)?;
    Ok(())
}

fn clear_authorizations(db: &mut Connection) -> Result<()> {
    let tx = db.transaction()?;
    // A snapshot cannot prove delivery didn't happen after capture. Drafts
    // (even spent ones) are also a recovery veto. Hold cloud jobs *before*
    // removing that evidence, including on already-stripped imports.
    let has_column = |column: &str| {
        tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('threads') WHERE name=? COLLATE NOCASE)",
            [column],
            |r| r.get::<_, bool>(0),
        )
    };
    let cloud = has_column("cloud")?;
    if cloud {
        let phase = if has_column("cloud_phase")? {
            ", cloud_phase=''"
        } else {
            ""
        };
        tx.execute(
            &format!(
                "UPDATE threads SET status='failed', error=?{phase}
                      WHERE cloud=1 AND status='queued'"
            ),
            ["Cloud queue from backup. Check provider delivery before retrying."],
        )?;
    }
    let mut tables = Vec::new();
    for table in ["auto_merge_draft", "auto_merge_consent"] {
        if tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name=? COLLATE NOCASE)",
            [table],
            |row| row.get::<_, bool>(0),
        )? {
            tx.execute(&format!("DELETE FROM {table}"), [])?;
            tables.push(table);
        }
    }
    // Check final state after all triggers, including silent RAISE(IGNORE).
    for table in tables {
        ensure!(
            tx.query_row(
                &format!("SELECT NOT EXISTS(SELECT 1 FROM {table})"),
                [],
                |row| row.get::<_, bool>(0)
            )?,
            "Backup contains auto-merge authority"
        );
    }
    if cloud {
        ensure!(
            tx.query_row(
                "SELECT NOT EXISTS(SELECT 1 FROM threads WHERE cloud=1 AND status='queued')",
                [],
                |row| row.get::<_, bool>(0)
            )?,
            "Cannot safely quarantine the backup cloud queue"
        );
    }
    tx.commit()?;
    Ok(())
}

pub(crate) fn consent(c: &Connection, project: &str) -> Result<Option<String>> {
    Ok(c.query_row(
        "SELECT epoch FROM auto_merge_consent WHERE project=?",
        [project],
        |r| r.get(0),
    )
    .optional()?)
}

pub(crate) fn configure(
    c: &Connection,
    project: &str,
    repo: &str,
    base: &str,
    on: bool,
) -> Result<()> {
    if on {
        ensure!(c.execute("INSERT INTO auto_merge_consent(project,epoch)
 SELECT id,hex(randomblob(16)) FROM projects WHERE id=? AND github_repo=? AND coalesce(base_branch,'main')=?",
 params![project,repo,base])?==1,"Project destination changed. Reload project settings.");
    } else {
        c.execute("DELETE FROM auto_merge_consent WHERE project=?", [project])?;
    }
    Ok(())
}

pub(crate) struct Draft<'a> {
    pub epoch: &'a str,
    pub url: &'a str,
    pub sha: &'a str,
    pub review: &'a str,
    pub signoff: Option<&'a str>,
}

impl Draft<'_> {
    pub fn record(&self, c: &Connection, worker: &str, new: bool) -> Result<()> {
        // Updates can refresh an existing pending ticket but never opt in a legacy PR.
        c.execute(
            "INSERT INTO auto_merge_draft(worker,epoch,url,sha,review,signoff)
 SELECT ?1,?2,?3,?4,?5,?6 FROM threads t JOIN auto_merge_consent a ON a.project=t.project_id
 WHERE t.id=?1 AND a.epoch=?2 AND t.pr_url=?3
 AND (?7 OR EXISTS(SELECT 1 FROM auto_merge_draft WHERE worker=?1 AND url=?3 AND attempted=0))
 ON CONFLICT(worker) DO UPDATE SET epoch=?2,url=?3,sha=?4,review=?5,signoff=?6,attempted=0
 WHERE auto_merge_draft.url<>?3 OR auto_merge_draft.attempted=0",
            params![
                worker,
                self.epoch,
                self.url,
                self.sha,
                self.review,
                self.signoff,
                new
            ],
        )?;
        Ok(())
    }
    pub fn matches_pending(&self, c: &Connection, worker: &str) -> Result<bool> {
        Ok(c.query_row(
            "SELECT EXISTS(SELECT 1 FROM auto_merge_draft WHERE worker=? AND epoch=?
                AND url=? AND sha=? AND review=? AND signoff IS ? AND attempted=0)",
            params![
                worker,
                self.epoch,
                self.url,
                self.sha,
                self.review,
                self.signoff
            ],
            |row| row.get(0),
        )?)
    }

    pub fn claim(&self, c: &Connection, worker: &str) -> Result<()> {
        ensure!(c.execute("UPDATE auto_merge_draft SET attempted=1
 WHERE worker=? AND epoch=? AND url=? AND sha=? AND review=? AND signoff IS ? AND attempted=0",
 params![worker,self.epoch,self.url,self.sha,self.review,self.signoff])?==1,
 "Consent or confirmed publication changed, or enrollment already attempted. Check GitHub.");
        Ok(())
    }
}

pub(crate) fn candidate(
    c: &Connection,
    worker: &str,
    url: &str,
) -> Result<Option<(String, String, bool)>> {
    Ok(c.query_row(
        "SELECT epoch,sha,attempted FROM auto_merge_draft WHERE worker=? AND url=?",
        params![worker, url],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )
    .optional()?)
}

pub(crate) fn retire(
    c: &Connection,
    worker: &str,
    epoch: &str,
    url: &str,
    sha: &str,
) -> Result<()> {
    c.execute(
        "UPDATE auto_merge_draft SET attempted=1
        WHERE worker=? AND epoch=? AND url=? AND sha=? AND attempted=0",
        params![worker, epoch, url, sha],
    )?;
    Ok(())
}

pub(crate) fn pending(c: &Connection) -> Result<Vec<String>> {
    let mut q = c.prepare("SELECT worker FROM auto_merge_draft WHERE attempted=0")?;
    let rows = q.query_map([], |r| r.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn worker_db() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch("PRAGMA foreign_keys=ON").unwrap();
        super::super::schema::migrate(&c).unwrap();
        c.execute_batch(
            "INSERT INTO projects(id,name,github_repo,created_at) VALUES('p','test','org/demo',0);
 INSERT INTO threads(id,project_id,title,task,backend,profile,status,created_by,pr_url)
 VALUES('w','p','Worker','Test','codex','read_only','working','user','url');",
        )
        .unwrap();
        c
    }

    #[test]
    fn old_pending_snapshot_cannot_replay_after_submission_or_cancellation() {
        for submitted in [false, true] {
            let mut c = worker_db();
            configure(&c, "p", "org/demo", "main", true).unwrap();
            let epoch = consent(&c, "p").unwrap().unwrap();
            let d = Draft {
                epoch: &epoch,
                url: "url",
                sha: "a",
                review: "r",
                signoff: None,
            };
            d.record(&c, "w", true).unwrap();
            c.execute_batch("SAVEPOINT pending_snapshot").unwrap();
            if submitted {
                d.claim(&c, "w").unwrap();
            } else {
                configure(&c, "p", "", "", false).unwrap();
            }
            assert!(pending(&c).unwrap().is_empty());
            c.execute_batch("ROLLBACK TO pending_snapshot; RELEASE pending_snapshot")
                .unwrap();
            assert!(d.matches_pending(&c, "w").unwrap());
            clear_authorizations(&mut c).unwrap();
            clear_authorizations(&mut c).unwrap();
            assert!(pending(&c).unwrap().is_empty());
            assert!(consent(&c, "p").unwrap().is_none());
            configure(&c, "p", "org/demo", "main", true).unwrap();
            d.record(&c, "w", true).unwrap();
            assert!(d.claim(&c, "w").is_err());
            assert!(candidate(&c, "w", "url").unwrap().is_none());
        }
    }

    #[test]
    fn snapshot_cleanup_accepts_legacy_and_fails_closed_on_refused_deletion() {
        clear_authorizations(&mut Connection::open_in_memory().unwrap()).unwrap();
        let mut c = worker_db();
        configure(&c, "p", "org/demo", "main", true).unwrap();
        c.execute_batch(
            "CREATE TRIGGER deny BEFORE DELETE ON auto_merge_consent
            BEGIN SELECT RAISE(IGNORE); END;",
        )
        .unwrap();
        assert!(clear_authorizations(&mut c).is_err());
    }

    #[test]
    fn future_only_revocable_and_one_shot() {
        let c = worker_db();
        assert!(consent(&c, "p").unwrap().is_none());
        assert!(configure(&c, "p", "other/demo", "main", true).is_err());
        configure(&c, "p", "org/demo", "main", true).unwrap();
        let epoch = consent(&c, "p").unwrap().unwrap();
        let mut d = Draft {
            epoch: &epoch,
            url: "url",
            sha: "a",
            review: "r",
            signoff: Some("v"),
        };
        d.record(&c, "w", false).unwrap();
        assert!(pending(&c).unwrap().is_empty());
        d.record(&c, "w", true).unwrap();
        assert_eq!(pending(&c).unwrap(), ["w"]);
        assert!(d.matches_pending(&c, "w").unwrap());
        d.signoff = None;
        assert!(!d.matches_pending(&c, "w").unwrap());
        assert!(d.claim(&c, "w").is_err());
        d.signoff = Some("v");
        d.review = "other";
        assert!(d.claim(&c, "w").is_err());
        d.review = "r";
        d.sha = "b";
        assert!(d.claim(&c, "w").is_err());
        d.record(&c, "w", false).unwrap();
        d.claim(&c, "w").unwrap();
        d.record(&c, "w", false).unwrap();
        assert!(d.claim(&c, "w").is_err());
        assert!(candidate(&c, "w", "url").unwrap().unwrap().2);
        configure(&c, "p", "", "", false).unwrap();
        configure(&c, "p", "org/demo", "main", true).unwrap();
        d.record(&c, "w", true).unwrap();
        assert!(candidate(&c, "w", "url").unwrap().is_none());
        c.execute_batch("UPDATE projects SET base_branch='other'")
            .unwrap();
        assert!(consent(&c, "p").unwrap().is_none());
    }
}
