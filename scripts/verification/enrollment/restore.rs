// Compiled with the pinned modules inserted by restore.py. Only synthetic
// databases in the runner's private tmpfs directory are opened or replaced.
use anyhow::{ensure, Result};
use rusqlite::{params, Connection};
use std::{fs, path::Path, sync::Mutex};
use store::{schema, Store};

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
        tickets::sanitize_snapshot(path)?;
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

#[derive(Clone, Copy, Debug, PartialEq)]
enum Stop {
    Never,
    Migration,
    Quarantine,
    Sanitation,
    BeforeSwap,
}

// Fixture policy only. An imported "unsent" row could already have run since
// the snapshot. Preserve T208's specific vetoes, then hold every residual
// imported cloud launch for manual reconciliation, including already-v24 DBs.
fn stage(path: &Path, stop: Stop) -> Result<()> {
    {
        let mut db = open(path)?;
        if stop == Stop::Migration {
            db.execute_batch(
                "CREATE TEMP TRIGGER interrupt BEFORE UPDATE OF status ON threads
                WHEN OLD.id='spent' AND NEW.status='failed'
                BEGIN SELECT RAISE(ABORT,'interrupt migration'); END;",
            )?;
        }
        recover(&db)?;
        let tx = db.transaction()?;
        tx.execute(
            "UPDATE threads SET status='failed',cloud_phase='',
                    error='Imported cloud queue. Verify delivery before retrying.'
                    WHERE cloud=1 AND status='queued'",
            [],
        )?;
        ensure!(stop != Stop::Quarantine, "interrupt quarantine");
        tx.commit()?;
        if stop == Stop::Sanitation {
            // Persistent only on this disposable staging copy, because the
            // real sanitizer reopens the file in its own transaction.
            db.execute_batch(
                "CREATE TRIGGER interrupt BEFORE DELETE ON auto_merge_consent
                BEGIN SELECT RAISE(ABORT,'interrupt sanitation'); END;",
            )?;
        }
    }
    tickets::sanitize_snapshot(path)?;
    let db = open(path)?;
    assert_safe(&db)?;
    ensure!(stop != Stop::BeforeSwap, "interrupt swap");
    Ok(())
}

fn restore(backup: &Path, destination: &Path, stop: Stop) -> Result<()> {
    let staged = destination.with_extension("staging");
    fs::copy(backup, &staged)?;
    stage(&staged, stop)?;
    // Only closed, single-file synthetic DBs. No live Council swap is called.
    fs::rename(staged, destination)?;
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
fn staged_restore_strips_all_tickets_and_blocks_imported_launches() -> Result<()> {
    for version in [22, 23, 24] {
        for stripped in [false, true] {
            let file = format!("backup-{version}-{stripped}.db");
            let backup = Path::new(&file);
            snapshot(backup, version)?;
            if stripped {
                tickets::sanitize_snapshot(backup)?;
            }
            let destination = backup.with_extension("restored");
            restore(backup, &destination, Stop::Never)?;
            verify_restored(&destination)?;
        }
    }
    Ok(())
}

#[test]
fn interrupted_restore_rolls_back_without_installing_a_partial_copy() -> Result<()> {
    for stop in [
        Stop::Migration,
        Stop::Quarantine,
        Stop::Sanitation,
        Stop::BeforeSwap,
    ] {
        let file = format!("backup-{stop:?}.db");
        let backup = Path::new(&file);
        snapshot(backup, 23)?;
        let original = fs::read(backup)?;
        let destination = backup.with_extension("destination");
        let old = Connection::open(&destination)?;
        old.execute_batch("CREATE TABLE retained(id INTEGER); INSERT INTO retained VALUES(1);")?;
        drop(old);
        let prior = fs::read(&destination)?;
        let err = restore(backup, &destination, stop).unwrap_err();
        let staged = destination.with_extension("staging");
        {
            let db = open(&staged)?;
            match stop {
                Stop::Migration => {
                    assert!(err.to_string().contains("interrupt migration"));
                    assert_eq!(
                        db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?,
                        23
                    );
                    assert!(!db.query_row(
                        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('threads')
                        WHERE name='cloud_monitor')",
                        [],
                        |r| r.get::<_, bool>(0)
                    )?);
                    assert_eq!(
                        db.query_row(
                            "SELECT count(*) FROM threads WHERE cloud=1 AND status='queued'",
                            [],
                            |r| r.get::<_, i64>(0)
                        )?,
                        QUEUE.len() as i64
                    );
                    untouched_authority(&db)?;
                }
                Stop::Quarantine => {
                    assert!(err.to_string().contains("interrupt quarantine"));
                    assert!(db.query_row(
                        "SELECT status='queued' AND cloud_phase='pending'
                        FROM threads WHERE id='unsent'",
                        [],
                        |r| r.get::<_, bool>(0)
                    )?);
                    untouched_authority(&db)?;
                }
                Stop::Sanitation => {
                    assert!(err.to_string().contains("interrupt sanitation"));
                    untouched_authority(&db)?;
                }
                Stop::BeforeSwap => {
                    assert!(err.to_string().contains("interrupt swap"));
                    assert_safe(&db)?;
                }
                Stop::Never => unreachable!(),
            }
        }
        assert_eq!(fs::read(&destination)?, prior);
        assert_eq!(fs::read(backup)?, original);
        // Retry starts from the immutable backup, never the half-processed copy.
        restore(backup, &destination, Stop::Never)?;
        verify_restored(&destination)?;
    }
    Ok(())
}
