// The only authority here is a synthetic host assembled inside T217's handoff.
// SQLite persists checkpoints and negative events, never reusable credentials or votes.
use gate::{Change, Checkpoint, History, Unavailable};
use rusqlite::{params, Connection, OpenFlags, TransactionBehavior};
use std::fs;
use std::path::PathBuf;
use uuid::Uuid;

fn scope_key(scope: gate::Scope<'_>) -> String {
    json!([scope.project, scope.trust_domain, scope.repository]).to_string()
}

fn target_key(t: &gate::Target<'_>) -> String {
    json!([t.branch, t.base_branch, t.source_revision, t.base_revision,
           t.integration_candidate, t.policy_revision, t.head_generation, t.plan_binding]).to_string()
}

#[derive(PartialEq)]
enum Fault { None, LoseAck, AbortWrite, Aborted }

struct Disk {
    dir: PathBuf,
    fault: Fault,
}

impl Disk {
    fn enrolled(scope: gate::Scope<'_>) -> Self {
        // A random, exclusive subdirectory of the runner's disposable cwd.
        let dir = PathBuf::from(format!("gate-{}", Uuid::new_v4()));
        fs::create_dir(&dir).unwrap();
        for name in ["registry.db", "journal.db"] {
            fs::File::create_new(dir.join(name)).unwrap();
        }
        let disk = Self { dir, fault: Fault::None };
        let db = disk.attach().unwrap();
        db.execute_batch(include_str!("sqlite_schema.sql")).unwrap();
        let key = scope_key(scope);
        db.execute("INSERT INTO registry(scope,epoch,revision) VALUES (?1,17,1)", [&key]).unwrap();
        db.execute("INSERT INTO book.journal(scope,epoch,revision) VALUES (?1,17,1)", [&key]).unwrap();
        disk
    }

    fn registry(&self) -> rusqlite::Result<Connection> {
        let db = Connection::open_with_flags(
            self.dir.join("registry.db"),
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_URI,
        )?;
        db.busy_timeout(Duration::from_secs(1))?;
        db.pragma_update(None, "synchronous", "FULL")?;
        Ok(db)
    }

    fn attach(&self) -> rusqlite::Result<Connection> {
        let db = self.registry()?;
        // mode=rw prevents ATTACH from manufacturing an empty replacement.
        let uri = format!("file:{}/journal.db?mode=rw", self.dir.display());
        db.execute("ATTACH DATABASE ?1 AS book", [uri])?;
        Ok(db)
    }

    fn open(&self) -> rusqlite::Result<Connection> {
        let db = self.attach()?;
        db.execute_batch(include_str!("sqlite_session.sql"))?;
        Ok(db)
    }

    fn ack(&self, scope: &str, epoch: u64, revision: u64, delivered: Option<&str>)
        -> rusqlite::Result<()> {
        let mut db = self.open()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute("INSERT INTO acknowledge VALUES (?1,?2,?3,?4)",
                   params![scope, epoch, revision, delivered])?;
        tx.commit()
    }

    fn status(&self, key: &str) -> (u64, bool, bool, bool) {
        self.open().unwrap().query_row(
            "SELECT revision,uncertain,queued,disabled FROM verified WHERE scope=?1",
            [key], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        ).unwrap()
    }
}

impl Drop for Disk {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.dir).unwrap();
    }
}

fn storage_error(_: rusqlite::Error) -> Unavailable { Unavailable }

impl gate::Storage for Disk {
    fn update<'a>(
        &'a mut self,
        target: &gate::Target<'a>,
        change: Change,
        transition: impl FnOnce(gate::Snapshot<'a>) -> Result<History, Unavailable>,
    ) -> Result<Checkpoint<'a>, Unavailable> {
        let scope = scope_key(target.scope);
        let key = target_key(target);
        let failure = change == Change::ConfirmFailure;
        if failure {
            // This autocommit precedes even an attempt to open the replaceable journal.
            self.registry().map_err(storage_error)?.execute(
                "INSERT OR IGNORE INTO pending VALUES (?1,?2)", params![scope, key]
            ).map_err(storage_error)?;
        }
        let mut db = self.open().map_err(storage_error)?;
        if self.fault == Fault::AbortWrite {
            db.execute_batch(
                "CREATE TEMP TRIGGER fail_write BEFORE UPDATE ON book.journal
                 BEGIN SELECT RAISE(ABORT,'fixture fault'); END;"
            ).expect("install fixture revocation failure");
        }
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate).map_err(storage_error)?;
        let (host, journal, disabled, row) = tx.query_row(
            "SELECT epoch,revision,journal_epoch,journal_revision,disabled,
                    (SELECT state FROM book.history WHERE scope=?1 AND target=?2)
             FROM verified WHERE scope=?1 AND uncertain=0 AND (queued=0 OR ?3)",
            params![scope, key, failure],
            |r| Ok((
                Checkpoint { scope: target.scope, epoch: r.get(0)?, revision: r.get(1)? },
                Checkpoint { scope: target.scope, epoch: r.get(2)?, revision: r.get(3)? },
                r.get::<_, bool>(4)?, r.get::<_, Option<String>>(5)?,
            )),
        ).map_err(storage_error)?;
        let history = match (disabled, row.as_deref()) {
            (true, _) => History::Disabled,
            (false, None) => History::Unseen,
            (false, Some("predicted")) => History::Predicted,
            (false, Some("failed")) => History::Failed,
            _ => return Err(Unavailable),
        };
        let state = match transition(gate::Snapshot { host, journal, history })? {
            History::Disabled => "disabled",
            History::Predicted => "predicted",
            History::Failed => "failed",
            History::Unseen => return Err(Unavailable),
        };
        let next = host.revision.checked_add(1).ok_or(Unavailable)?;
        let write = tx.execute("INSERT INTO publish VALUES (?1,?2,?3,?4,?5,?6)",
            params![scope, key, host.epoch, host.revision, state, failure]);
        if self.fault == Fault::AbortWrite {
            let error = write.expect_err("revocation trigger must abort");
            assert!(error.to_string().contains("fixture fault"));
            self.fault = Fault::Aborted;
            return Err(Unavailable);
        }
        write.map_err(storage_error)?;
        tx.commit().map_err(storage_error)?;
        drop(db);
        if self.fault == Fault::LoseAck {
            return Err(Unavailable);
        }
        // A new connection must verify the complete commit before releasing the fence.
        self.ack(&scope, host.epoch, next, failure.then_some(key.as_str())).map_err(storage_error)?;
        Ok(Checkpoint { revision: next, ..host })
    }
}

// An unapproved aggregate may never consult durable history for a positive result.
fn observe(host: Snapshot<'_>, expected: Decision) {
    struct NoWrite;
    impl gate::Storage for NoWrite {
        fn update<'a>(
            &'a mut self, _: &gate::Target<'a>, _: Change,
            _: impl FnOnce(gate::Snapshot<'a>) -> Result<History, Unavailable>,
        ) -> Result<Checkpoint<'a>, Unavailable> {
            panic!("unexpected update before complete evidence")
        }
    }
    assert_eq!(gate::evaluate(&host, &mut NoWrite, None), expected);
}

// No host, receipt, approval or decision survives a call to fresh().
fn fresh(check: impl FnOnce(&Snapshot<'_>)) {
    with_observation(Case::Match, |host| check(&host));
}

fn predict(disk: &mut Disk, expected: Decision) {
    fresh(|host| assert_eq!(gate::evaluate(host, disk, None), expected));
}

fn storage_block() -> Decision { Decision::Blocked(Reason::Storage) }

#[test]
fn sqlite_commit_before_lost_ack() {
    let mut disk = Disk::enrolled(fixture_scope());
    let key = scope_key(fixture_scope());
    disk.fault = Fault::LoseAck;
    predict(&mut disk, storage_block());
    assert_eq!(disk.status(&key), (2, true, false, false));
    disk.fault = Fault::None;
    predict(&mut disk, storage_block());
    assert!(disk.ack(&key, 17, 1, None).is_err());
    disk.ack(&key, 17, 2, None).unwrap();
    predict(&mut disk, Decision::ShadowReady);
    assert_eq!(disk.status(&key), (3, false, false, false));
}

fn fixture_scope() -> gate::Scope<'static> {
    gate::Scope { project: "one", trust_domain: "fixture", repository: "example/project" }
}

#[test]
fn sqlite_failed_revocation_redelivery() {
    let mut disk = Disk::enrolled(fixture_scope());
    let key = scope_key(fixture_scope());
    // Retain only the original mock failure's target pins. Each subsequent
    // prediction gets new evidence, even when the target stays unchanged.
    fresh(|host| {
        assert_eq!(gate::evaluate(host, &mut disk, None), Decision::ShadowReady);
        let event = gate::ConfirmedFailure(host.live.target);
        disk.fault = Fault::AbortWrite;
        assert!(gate::record_failure(&mut disk, event).is_err());
        assert!(disk.fault == Fault::Aborted);
        assert_eq!(disk.status(&key), (2, false, true, false));
        disk.fault = Fault::None;
        predict(&mut disk, storage_block());
        disk.fault = Fault::LoseAck;
        assert!(gate::record_failure(&mut disk, event).is_err());
        disk.fault = Fault::None;
        disk.ack(&key, 17, 3, None).unwrap();
        assert_eq!(disk.status(&key), (3, false, true, true));
        predict(&mut disk, storage_block());
        assert_eq!(gate::record_failure(&mut disk, event).unwrap(), History::Disabled);
    });
    predict(&mut disk, Decision::RequireExistingCi(Reason::Disabled));
    assert_eq!(disk.status(&key), (5, false, false, true));
}

#[test]
fn sqlite_missing_and_rewound_journal() {
    let mut disk = Disk::enrolled(fixture_scope());
    let journal = disk.dir.join("journal.db");
    let good = disk.dir.join("intact.db");
    let older = disk.dir.join("older.db");
    fs::copy(&journal, &older).unwrap();
    disk.fault = Fault::LoseAck;
    predict(&mut disk, storage_block());
    disk.fault = Fault::None;
    fs::rename(&journal, &good).unwrap();
    predict(&mut disk, storage_block());
    assert!(!journal.exists());
    fs::rename(older, &journal).unwrap();
    let key = scope_key(fixture_scope());
    assert!(disk.ack(&key, 17, 2, None).is_err());
    predict(&mut disk, storage_block());
    fs::rename(good, journal).unwrap();
    disk.ack(&key, 17, 2, None).unwrap();
    predict(&mut disk, Decision::ShadowReady);
}

#[test]
fn sqlite_foreign_scope_replay() {
    let mut disk = Disk::enrolled(fixture_scope());
    let key = scope_key(fixture_scope());
    let foreign = gate::Scope { trust_domain: "foreign", ..fixture_scope() };
    let other = scope_key(foreign);
    {
        let db = disk.open().unwrap();
        db.execute("INSERT INTO registry(scope,epoch,revision) VALUES (?1,17,1)", [&other]).unwrap();
        db.execute("INSERT INTO book.journal(scope,epoch,revision) VALUES (?1,17,1)", [&other]).unwrap();
    }
    predict(&mut disk, Decision::ShadowReady);
    fresh(|host| {
        let target = gate::Target { scope: foreign, ..host.live.target };
        assert_eq!(gate::record_failure(&mut disk, gate::ConfirmedFailure(target)).unwrap(),
                   History::Failed);
    });
    // Same counters and target pins. Replay only the other scope's journal row.
    {
        let db = disk.open().unwrap();
        db.execute("UPDATE book.history SET state=(SELECT state FROM book.history
                    WHERE scope=?1) WHERE scope=?2", params![other, key]).unwrap();
    }
    predict(&mut disk, storage_block());
    assert_eq!(disk.status(&other), (2, false, false, false));
}
