// Compiled with the pinned modules inserted by restore.py. Only synthetic
// databases in the runner's private tmpfs directory are opened or replaced.
use anyhow::{ensure, Result};
use rusqlite::{params, Connection};
use std::{fs, path::Path, sync::Mutex};
use store::{schema, Store};

mod old {
    // PIN: old
}

// The same production sanitizer compiled against each host migration.
mod standalone {
    pub mod auto_merge {
        // PIN: standalone_tickets
    }
    pub mod schema {
        // PIN: standalone_schema
        pub fn legacy(db: &Connection, version: usize) -> Result<()> {
            for sql in &MIGRATIONS[..version] {
                db.execute_batch(sql)?;
            }
            db.pragma_update(None, "user_version", version as i64)?;
            Ok(())
        }
    }
    use anyhow::{Context, Result};
    pub struct Export {
        pub conn: std::sync::Mutex<rusqlite::Connection>,
    }
    impl Export {
        // PIN: snapshot
    }
}

const PROJECT_PARTS: &[&str] = &["files", "visuals", "artifacts"];
mod restore {
    // PIN: install
}

mod orchestration {
    use anyhow::Result;
    // PIN: orchestration
}

const DRAFTS: [&str; 2] = ["pending", "spent"];
const QUEUE: [&str; 6] = ["pending", "spent", "unsent", "web", "run", "outbox"];

fn snapshot(path: &Path, version: i64) -> Result<()> {
    let db = Connection::open_in_memory()?;
    db.pragma_update(None, "foreign_keys", true)?;
    match version {
        22 | 23 => {
            // Original standalone T198 shipped the consent layout at 23.
            // Its replacement has the same layout with user_version still 22.
            schema::base_22(&db)?;
            db.pragma_update(None, "user_version", version)?;
        }
        24 => schema::migrate(&db)?,
        _ => unreachable!(),
    }
    orchestration::init(&db)?;
    tickets::ensure_schema(&db)?;
    db.execute_batch("
        INSERT INTO projects(id,name,github_repo,created_at) VALUES('p','Fixture','org/demo',1);
        INSERT INTO accounts(id,kind,name,created_at) VALUES
            ('c','codex','Code',1),('a','claude','Web',1);
        INSERT INTO threads(id,project_id,title,task,backend,account_id,profile,status,
                            created_by,branch,base,cloud,reserved_repo,started_at)
            SELECT value,'p','T','test','codex','c','edit_in_worktree','queued',
                   'user',value,'main',1,'org/demo',1
            FROM json_each(json_array('pending','spent','unsent','web','run','outbox','published','local'));
        UPDATE threads SET backend='claude',account_id='a',started_at=NULL,cloud_phase='pending'
            WHERE id='web';
        UPDATE threads SET cloud=0 WHERE id='local';
        UPDATE threads SET status='idle',cloud_phase='sent',generation=3,session_id='fixture',
            pr_url='historical-url' WHERE id='published';
        INSERT INTO orchestration_runs(id,generation) VALUES('run',1);
        INSERT INTO thread_items(id,thread_id,kind,status,created_at)
            VALUES('message','outbox','user','cloud_uncertain',1);
    ")?;
    if version == 24 {
        db.execute(
            "UPDATE threads SET cloud_phase='pending' WHERE cloud=1 AND status='queued'",
            [],
        )?;
    }
    tickets::configure(&db, "p", "org/demo", "main", true)?;
    let epoch = tickets::consent(&db, "p")?.unwrap();
    for (worker, attempted) in [("pending", 0), ("spent", 1), ("published", 1)] {
        db.execute(
            "INSERT INTO auto_merge_draft(worker,epoch,url,sha,review,attempted)
                    VALUES(?1,?2,?1||'-url','legacy-head','legacy-review',?3)",
            params![worker, epoch, attempted],
        )?;
    }
    assert_eq!(tickets::pending(&db)?, ["pending"]);
    assert!(tickets::candidate(&db, "spent", "spent-url")?.unwrap().2);
    db.execute("VACUUM INTO ?", [path.to_str().unwrap()])?;
    // The snapshot now predates both consumption and revocation.
    tickets::retire(&db, "pending", &epoch, "pending-url", "legacy-head")?;
    assert!(tickets::pending(&db)?.is_empty());
    tickets::configure(&db, "p", "", "", false)?;
    assert!(tickets::consent(&db, "p")?.is_none());
    Ok(())
}

fn open(path: &Path) -> Result<Connection> {
    let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    db.pragma_update(None, "foreign_keys", true)?;
    db.pragma_update(None, "trusted_schema", false)?;
    Ok(db)
}

fn recover(db: &Connection) -> Result<()> {
    schema::migrate(db)?;
    orchestration::init(db)?;
    ensure!(db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? == 24);
    Ok(())
}

fn untouched_authority(db: &Connection) -> Result<()> {
    assert!(tickets::consent(db, "p")?.is_some());
    assert_eq!(tickets::pending(db)?, ["pending"]);
    for id in ["spent", "published"] {
        assert!(tickets::candidate(db, id, &format!("{id}-url"))?.unwrap().2);
    }
    Ok(())
}

fn assert_safe(db: &Connection) -> Result<()> {
    ensure!(db.query_row(
        "SELECT NOT EXISTS(SELECT 1 FROM auto_merge_consent)
        AND NOT EXISTS(SELECT 1 FROM auto_merge_draft)
        AND NOT EXISTS(SELECT 1 FROM threads WHERE cloud=1 AND status='queued')
        AND NOT EXISTS(SELECT 1 FROM pragma_foreign_key_check)",
        [],
        |r| r.get::<_, bool>(0)
    )?);
    Ok(())
}

#[test]
fn real_recovery_veto_depends_on_prior_draft_evidence() -> Result<()> {
    for version in [22, 23] {
        let path = format!("recovery-{version}.db");
        snapshot(Path::new(&path), version)?;
        let db = open(Path::new(&path))?;
        recover(&db)?;
        untouched_authority(&db)?;
        let s = Store(Mutex::new(db));
        for id in DRAFTS {
            let t = s.thread(id)?;
            assert_eq!(t.status, "failed");
            assert!(t.error.unwrap().contains("Prior draft"));
            assert!(s.claim_cloud_queue(id)?.is_none());
        }
        assert!(s.claim_cloud_queue("run")?.is_none());
        assert!(s.claim_cloud_queue("outbox")?.is_none());
        // Positive control: no process is involved in this SQLite-only CAS.
        assert!(s.claim_cloud_queue("unsent")?.is_some());
        assert!(s.claim_cloud_queue("unsent")?.is_none());
    }
    Ok(())
}

#[test]
fn sanitation_alone_loses_the_veto() -> Result<()> {
    for version in [23, 24] {
        let path = format!("unsafe-{version}.db");
        let path = Path::new(&path);
        snapshot(path, version)?;
        old::sanitize_snapshot(path)?;
        let db = open(path)?;
        recover(&db)?;
        assert!(tickets::pending(&db)?.is_empty());
        let s = Store(Mutex::new(db));
        // Negative control: migration cannot see deleted evidence. At v24
        // the migration does not run at all. Both rows pass the real claim.
        for id in DRAFTS {
            assert!(s.claim_cloud_queue(id)?.is_some(), "{version} {id}");
        }
    }
    Ok(())
}

fn verify_restored(path: &Path) -> Result<()> {
    let db = open(path)?;
    recover(&db)?;
    assert_safe(&db)?;
    let s = Store(Mutex::new(db));
    assert!(s.mark_threads_interrupted()?.is_empty());
    let queue = s.queued_threads()?;
    assert_eq!(
        queue.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
        ["local"]
    );
    for id in QUEUE {
        assert_eq!(s.thread(id)?.status, "failed", "{id}");
        assert!(s.claim_cloud_queue(id)?.is_none(), "{id}");
    }
    let published = s.thread("published")?;
    assert_eq!(published.pr_url.as_deref(), Some("historical-url"));
    assert_eq!(published.session_id.as_deref(), Some("fixture"));
    assert_eq!(s.items("outbox", None)?.len(), 1);
    let db = s.conn();
    assert_safe(&db)?;
    tickets::configure(&db, "p", "org/demo", "main", true)?;
    for id in DRAFTS {
        assert!(tickets::candidate(&db, id, &format!("{id}-url"))?.is_none());
    }
    assert!(tickets::pending(&db)?.is_empty());
    Ok(())
}

#[test]
fn actual_export_leaves_source_intact_and_holds_queue() -> Result<()> {
    for version in [22, 23, 24] {
        let source = format!("export-{version}");
        snapshot(Path::new(&source), version)?;
        let export = standalone::Export {
            conn: Mutex::new(open(Path::new(&source))?),
        };
        let output = format!("clean-{version}");
        export.snapshot_to(Path::new(&output))?;
        let live = export.conn.lock().unwrap();
        untouched_authority(&live)?;
        assert_eq!(
            live.query_row(
                "SELECT count(*) FROM threads WHERE cloud=1 AND status='queued'",
                [],
                |r| r.get::<_, i64>(0)
            )?,
            6
        );
        assert_safe(&open(Path::new(&output))?)?;
        verify_restored(Path::new(&output))?;
    }
    Ok(())
}

#[test]
fn staged_restore_with_both_hosts_and_legacy_layouts() -> Result<()> {
    for version in [22, 23, 24] {
        for layout in ["tickets", "stripped", "absent", "monitor"] {
            for combined in [false, true] {
                let file = format!("backup-{version}-{layout}-{combined}.db");
                let backup = Path::new(&file);
                snapshot(backup, version)?;
                if layout != "tickets" {
                    old::sanitize_snapshot(backup)?;
                }
                if matches!(layout, "absent" | "monitor") {
                    let db = open(backup)?;
                    db.execute_batch("DROP TRIGGER reset_auto_merge; DROP TABLE auto_merge_draft; DROP TABLE auto_merge_consent;")?;
                    if version < 24 && layout == "monitor" {
                        db.execute_batch("ALTER TABLE threads ADD COLUMN cloud_monitor TEXT;")?;
                    }
                    if version == 23 && layout == "absent" {
                        db.execute_batch("UPDATE threads SET cloud_phase='pending' WHERE cloud=1 AND status='queued'")?;
                    }
                }
                let original = fs::read(backup)?;
                let staged = backup.with_extension("stage");
                fs::copy(backup, &staged)?;
                for _ in 0..2 {
                    if combined {
                        tickets::prepare_restore(&staged)?;
                    } else {
                        standalone::auto_merge::prepare_restore(&staged)?;
                    }
                    let db = open(&staged)?;
                    assert_eq!(
                        db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?,
                        if combined { 24 } else { version }
                    );
                    assert_eq!(db.query_row("SELECT count(*) FROM threads WHERE cloud=1 AND status='failed' AND cloud_phase='' AND error LIKE 'Cloud queue from backup%'", [], |r| r.get::<_,i64>(0))?, 6);
                }
                // Combined host appends enrollment only after T208's upgrade.
                tickets::ensure_schema(&open(&staged)?)?;
                verify_restored(&staged)?;
                assert_eq!(fs::read(backup)?, original);
            }
        }
    }
    Ok(())
}

#[test]
fn old_snapshots_before_cloud_or_phase_columns() -> Result<()> {
    for version in [8, 19, 20] {
        let file = format!("legacy-{version}");
        let path = Path::new(&file);
        let db = Connection::open(path)?;
        standalone::schema::legacy(&db, version.min(19))?;
        if version >= 19 {
            db.execute_batch("INSERT INTO projects(id,name,created_at) VALUES('p','Project',1);
                INSERT INTO threads(id,project_id,title,task,backend,profile,status,created_by,cloud)
                VALUES('w','p','worker','task','codex','edit_in_worktree','queued','user',1)")?;
        }
        if version == 20 {
            db.execute_batch(
                "ALTER TABLE threads ADD COLUMN cloud_monitor TEXT; PRAGMA user_version=20;",
            )?;
        }
        drop(db);
        if version == 20 {
            let copy = path.with_extension("standalone");
            fs::copy(path, &copy)?;
            assert!(standalone::auto_merge::prepare_restore(&copy).is_err());
            // T208 owns standalone monitor recovery.
            tickets::prepare_restore(path)?;
        } else {
            standalone::auto_merge::prepare_restore(path)?;
        }
        let db = open(path)?;
        recover(&db)?;
        tickets::ensure_schema(&db)?;
        assert_safe(&db)?;
        if version >= 19 {
            assert_eq!(
                db.query_row("SELECT status FROM threads WHERE id='w'", [], |r| r
                    .get::<_, String>(0))?,
                "failed"
            );
        }
    }
    Ok(())
}

#[test]
fn t208_interrupted_migration_is_discardable() -> Result<()> {
    let source = Path::new("migration-source");
    snapshot(source, 23)?;
    // T208 also repairs prior-run evidence outside the queued population.
    open(source)?.execute_batch(
        "UPDATE threads SET status='idle',cloud_phase='pending' WHERE id='run';
        CREATE TRIGGER interrupt BEFORE UPDATE OF status ON threads
        WHEN OLD.id='run' BEGIN SELECT RAISE(ABORT,'interrupt migration'); END;",
    )?;
    let original = fs::read(source)?;
    let stage = source.with_extension("stage");
    fs::copy(source, &stage)?;
    assert!(tickets::prepare_restore(&stage)
        .unwrap_err()
        .to_string()
        .contains("interrupt migration"));
    let db = open(&stage)?;
    assert_eq!(
        db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?,
        23
    );
    assert!(!db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('threads') WHERE name='cloud_monitor')",
        [],
        |r| r.get::<_, bool>(0)
    )?);
    assert_safe(&db)?;
    assert_eq!(fs::read(source)?, original);
    untouched_authority(&open(source)?)?;
    Ok(())
}

#[test]
fn rollback_of_quarantine_and_both_deletions() -> Result<()> {
    for (i, event) in [
        "UPDATE OF status ON threads",
        "DELETE ON auto_merge_draft",
        "DELETE ON auto_merge_consent",
    ]
    .iter()
    .enumerate()
    {
        let file = format!("transaction-{i}");
        let path = Path::new(&file);
        snapshot(path, 24)?;
        open(path)?.execute_batch(&format!(
            "CREATE TRIGGER interrupt BEFORE {event} BEGIN SELECT RAISE(IGNORE); END;"
        ))?;
        assert!(tickets::sanitize_snapshot(path).is_err());
        let db = open(path)?;
        untouched_authority(&db)?;
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM threads WHERE status='queued' AND cloud_phase='pending'",
                [],
                |r| r.get::<_, i64>(0)
            )?,
            6
        );
    }
    Ok(())
}

#[test]
fn interrupted_install_preserves_originals_then_retries() -> Result<()> {
    for stop in [
        "quarantine",
        "sanitation",
        "migration",
        "settings",
        "media",
        "swap",
    ] {
        for sync in [false, true] {
            let root = tempfile::tempdir_in(".")?;
            let data = root.path();
            let pending = data.join("restore-pending");
            let backup = pending.join("council.db");
            let destination = data.join("council.db");
            let settings = data.join("settings.toml");
            let keep = data.join(if sync {
                "before-sync"
            } else {
                "before-restore"
            });
            let media = pending.join("data/projects/p/files");
            fs::create_dir_all(&media)?;
            fs::write(media.join("file"), "new")?;
            fs::create_dir_all(data.join("projects/p/files"))?;
            fs::create_dir_all(data.join("projects/p/worktrees"))?;
            fs::write(data.join("projects/p/files/file"), "original")?;
            fs::write(&settings, "old settings")?;
            if sync {
                fs::create_dir(&keep)?;
                fs::write(keep.join("sentinel"), "previous")?;
            }
            snapshot(&backup, 23)?;
            snapshot(&destination, 22)?;
            for suffix in ["-wal", "-shm", "-journal"] {
                fs::write(data.join(format!("council.db{suffix}")), suffix)?;
            }
            match stop {
                "quarantine" => open(&backup)?.execute_batch("CREATE TRIGGER interrupt BEFORE UPDATE OF status ON threads BEGIN SELECT RAISE(ABORT,'interrupt quarantine'); END;")?,
                "sanitation" => open(&backup)?.execute_batch("CREATE TRIGGER interrupt BEFORE DELETE ON auto_merge_consent BEGIN SELECT RAISE(ABORT,'interrupt sanitation'); END;")?,
                "migration" => open(&backup)?.execute_batch("PRAGMA user_version=21")?, // duplicate v22 column
                "media" => fs::write(pending.join("data/projects/invalid"),"invalid")?,
                _ => {}
            }
            let original = fs::read(&backup)?;
            let prior = fs::read(&destination)?;
            let install = |fault: bool| {
                restore::install(data, &pending, &keep, &settings, sync, |file| {
                    if fault && stop == "settings" {
                        anyhow::bail!("interrupt settings");
                    }
                    if fault && stop == "swap" {
                        // Remove only the private synthetic incoming file to fail the last rename.
                        for entry in fs::read_dir(data)? {
                            let incoming = entry?.path().join("incoming.db");
                            if incoming.is_file() {
                                fs::remove_file(incoming)?;
                            }
                        }
                    }
                    fs::write(file, "new settings")?;
                    Ok(())
                })
            };
            let err = install(true).unwrap_err().to_string();
            assert!(
                err.contains(match stop {
                    "quarantine" => "interrupt quarantine",
                    "sanitation" => "interrupt sanitation",
                    "migration" => "duplicate column",
                    "settings" => "interrupt settings",
                    "media" => "Invalid project folder",
                    _ => "No such file",
                }),
                "{stop}: {err}"
            );
            assert_eq!(fs::read(&destination)?, prior);
            assert_eq!(fs::read(&backup)?, original);
            assert_eq!(fs::read_to_string(&settings)?, "old settings");
            assert_eq!(
                fs::read_to_string(data.join("projects/p/files/file"))?,
                "original"
            );
            assert_eq!(fs::read_to_string(media.join("file"))?, "new");
            if sync {
                assert_eq!(fs::read_to_string(keep.join("sentinel"))?, "previous");
            }
            for suffix in ["-wal", "-shm", "-journal"] {
                assert_eq!(
                    fs::read_to_string(data.join(format!("council.db{suffix}")))?,
                    suffix
                );
            }
            match stop {
                "quarantine" | "sanitation" => {
                    open(&backup)?.execute_batch("DROP TRIGGER interrupt")?
                }
                "migration" => open(&backup)?.execute_batch("PRAGMA user_version=23")?,
                "media" => fs::remove_file(pending.join("data/projects/invalid"))?,
                _ => {}
            }
            install(false)?;
            assert!(!pending.exists());
            assert_eq!(fs::read(keep.join("council.db"))?, prior);
            assert_eq!(fs::read_to_string(&settings)?, "new settings");
            assert_eq!(
                fs::read_to_string(keep.join("settings.toml"))?,
                "old settings"
            );
            assert_eq!(
                fs::read_to_string(data.join("projects/p/files/file"))?,
                "new"
            );
            assert!(data.join("projects/p/worktrees").is_dir());
            for suffix in ["-wal", "-shm", "-journal"] {
                assert_eq!(
                    fs::read_to_string(keep.join(format!("council.db{suffix}")))?,
                    suffix
                );
            }
            verify_restored(&destination)?;
        }
    }
    Ok(())
}
