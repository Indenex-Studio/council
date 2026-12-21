//! Shadow storage for eligibility 1ef457e5. Based on the isolated SQLite
//! fixture in T219 653f34c6. No app registration, migration or authority.
//!
//! The host owns two distinct, private local files and serializes access
//! through acknowledgement. Protect the registry independently of the
//! replaceable journal, including against rollback. Restoring both files
//! together cannot be detected here. Never accept paths, enrollment or
//! recovery checkpoints from a worker. Use a fresh authenticated host view
//! for every evaluation. A stored prediction supplies no evidence or vote.
//!
//! SQLite must support atomic attached transactions (file-backed main,
//! DELETE journals, FULL synchronization). Do not replace files while open.
//! Keep every authenticated failure at the host until acknowledged. Pending
//! keys carry no authentication. If enqueue itself fails, fence the scope
//! externally. On lost responses independently establish the committed
//! checkpoint before reconciliation and redeliver unresolved failures.
//! Never evict unresolved history. Rollback leaves these files intact.

use super::eligibility::{Change, Checkpoint, History, Scope, Snapshot, Storage, Target, Unavailable};
use rusqlite::{params, Connection, OpenFlags, TransactionBehavior};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Layout for a new, dedicated pair only (registry as main, journal as book).
/// Provisioning belongs to the trusted host. Opening never applies this DDL.
pub const SCHEMA: &str = r#"
-- Explicit enrollment only. The registry is outside the replaceable journal.
CREATE TABLE registry (
    scope TEXT PRIMARY KEY, epoch INTEGER NOT NULL CHECK(epoch > 0),
    revision INTEGER NOT NULL CHECK(revision > 0),
    disabled INTEGER NOT NULL DEFAULT 0 CHECK(disabled IN (0,1)),
    delivery TEXT,
    uncertain INTEGER NOT NULL DEFAULT 0 CHECK(uncertain IN (0,1)),
    CHECK(uncertain=1 OR delivery IS NULL)
) STRICT;
CREATE TABLE sealed (
    scope TEXT, target TEXT, state TEXT NOT NULL CHECK(state IN ('predicted','failed')),
    PRIMARY KEY(scope, target)
) STRICT;
CREATE TABLE pending (
    scope TEXT, target TEXT, PRIMARY KEY(scope, target)
) STRICT;
CREATE TABLE book.journal (
    scope TEXT PRIMARY KEY, epoch INTEGER NOT NULL CHECK(epoch > 0),
    revision INTEGER NOT NULL CHECK(revision > 0),
    disabled INTEGER NOT NULL DEFAULT 0 CHECK(disabled IN (0,1))
) STRICT;
CREATE TABLE book.history (
    scope TEXT, target TEXT, state TEXT NOT NULL CHECK(state IN ('predicted','failed')),
    PRIMARY KEY(scope, target)
) STRICT;
"#;

const SESSION: &str = r#"
-- These objects last for one open connection. Neither database is initialized here.
PRAGMA book.synchronous=FULL;

-- The protected registry seals the full set of (target, state) pairs.
-- A missing row is only meaningful after checking the entire namespace.
CREATE TEMP VIEW verified AS
SELECT r.scope, r.epoch, r.revision, j.epoch AS journal_epoch,
       j.revision AS journal_revision, r.disabled, r.uncertain, r.delivery,
       EXISTS (SELECT 1 FROM main.pending WHERE scope=r.scope) AS queued
FROM main.registry r JOIN book.journal j ON j.scope=r.scope
WHERE r.epoch=j.epoch AND r.revision=j.revision AND r.disabled=j.disabled
AND (r.delivery IS NULL OR (r.uncertain=1 AND EXISTS (
    SELECT 1 FROM main.pending WHERE scope=r.scope AND target=r.delivery
)))
AND NOT EXISTS (
    SELECT target, state FROM main.sealed WHERE scope=r.scope
    EXCEPT SELECT target, state FROM book.history WHERE scope=r.scope
)
AND NOT EXISTS (
    SELECT target, state FROM book.history WHERE scope=r.scope
    EXCEPT SELECT target, state FROM main.sealed WHERE scope=r.scope
);

-- The eligibility callback selects the next state. An existing prediction
-- or failure is immutable. A false green latches the whole scope.
CREATE TEMP TABLE publish (
    scope TEXT, target TEXT, epoch INTEGER, revision INTEGER,
    state TEXT NOT NULL CHECK(state IN ('predicted','failed','disabled')),
    failure INTEGER NOT NULL CHECK(failure IN (0,1))
) STRICT;
CREATE TEMP TRIGGER commit_transition AFTER INSERT ON publish BEGIN
    SELECT CASE WHEN NOT EXISTS (
        SELECT 1 FROM verified
        WHERE scope=NEW.scope AND epoch=NEW.epoch AND revision=NEW.revision
          AND uncertain=0 AND (disabled=0 OR NEW.state='disabled')
          AND (NEW.state='disabled' OR NOT EXISTS (
              SELECT 1 FROM main.sealed WHERE scope=NEW.scope
                  AND target=NEW.target AND state!=NEW.state
          ))
          AND (NEW.failure=0 OR NEW.state!='predicted')
          AND ((NEW.failure=0 AND queued=0) OR (NEW.failure=1 AND EXISTS (
              SELECT 1 FROM main.pending WHERE scope=NEW.scope AND target=NEW.target
          )))
    ) THEN RAISE(ABORT, 'unverified transition') END;
    UPDATE registry SET revision=revision+1, uncertain=1,
        delivery=CASE WHEN NEW.failure=1 THEN NEW.target END, disabled=(NEW.state='disabled')
        WHERE scope=NEW.scope;
    UPDATE journal SET revision=revision+1, disabled=(NEW.state='disabled')
        WHERE scope=NEW.scope;
    INSERT INTO sealed SELECT NEW.scope, NEW.target, NEW.state WHERE NEW.state!='disabled'
        ON CONFLICT(scope,target) DO NOTHING;
    INSERT INTO history SELECT NEW.scope, NEW.target, NEW.state WHERE NEW.state!='disabled'
        ON CONFLICT(scope,target) DO NOTHING;
END;

-- Acknowledgement is a second transaction after reopening both files.
-- Reconciliation alone must never dequeue an undelivered failure.
CREATE TEMP TABLE acknowledge (
    scope TEXT, epoch INTEGER, revision INTEGER, delivered TEXT,
    recovery INTEGER NOT NULL CHECK(recovery IN (0,1))
) STRICT;
CREATE TEMP TRIGGER confirm_commit AFTER INSERT ON acknowledge BEGIN
    SELECT CASE WHEN NOT EXISTS (
        SELECT 1 FROM verified WHERE scope=NEW.scope AND epoch=NEW.epoch
          AND revision=NEW.revision AND uncertain=1
          AND ((NEW.recovery=1 AND NEW.delivered IS NULL)
            OR (NEW.recovery=0 AND delivery IS NEW.delivered
                AND (queued=0 OR NEW.delivered IS NOT NULL)))
    ) THEN RAISE(ABORT, 'unverified acknowledgement') END;
    UPDATE registry SET uncertain=0, delivery=NULL WHERE scope=NEW.scope;
    DELETE FROM pending WHERE scope=NEW.scope AND target=NEW.delivered;
END;
"#;

const ENQUEUE: &str = "INSERT INTO main.pending(scope,target) VALUES (?1,?2)
                      ON CONFLICT(scope,target) DO NOTHING";
const READ: &str = "SELECT epoch, revision, journal_epoch, journal_revision, disabled,
                          (SELECT state FROM main.sealed WHERE scope=?1 AND target=?2)
                   FROM verified WHERE scope=?1 AND uncertain=0 AND (queued=0 OR ?3)";
const PUBLISH: &str = "INSERT INTO publish VALUES (?1,?2,?3,?4,?5,?6)";

// A failure could have arrived between commit and reopen. In that case
// releasing a prediction requires explicit reconciliation and redelivery.
const ACK: &str = "INSERT INTO acknowledge VALUES (?1,?2,?3,?4,0)";
const RECONCILE: &str = "INSERT INTO acknowledge VALUES (?1,?2,?3,NULL,1)";

fn scope_key(scope: Scope<'_>) -> String {
    json!([scope.project, scope.trust_domain, scope.repository]).to_string()
}

fn target_key(t: &Target<'_>) -> String {
    json!([
        t.branch,
        t.base_branch,
        t.source_revision,
        t.base_revision,
        t.integration_candidate,
        t.policy_revision,
        t.head_generation,
        t.plan_binding
    ])
    .to_string()
}

fn db_error(_: rusqlite::Error) -> Unavailable {
    Unavailable
}

fn one(count: rusqlite::Result<usize>) -> Result<(), Unavailable> {
    match count {
        Ok(1) => Ok(()),
        _ => Err(Unavailable),
    }
}

pub struct EligibilityStore {
    registry: PathBuf,
    journal_uri: String,
}

impl EligibilityStore {
    /// Only host-selected absolute paths. No connection or implicit creation.
    pub fn new(registry: &Path, journal: &Path) -> Result<Self, Unavailable> {
        if !registry.is_absolute() || !journal.is_absolute() || registry == journal {
            return Err(Unavailable);
        }
        let path = journal
            .to_str()
            .ok_or(Unavailable)?
            .replace('%', "%25")
            .replace('?', "%3F")
            .replace('#', "%23");
        Ok(Self {
            registry: registry.to_owned(),
            journal_uri: format!("file:{path}?mode=rw"),
        })
    }

    fn registry(&self) -> Result<Connection, Unavailable> {
        let db = Connection::open_with_flags(
            &self.registry,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_URI,
        )
        .map_err(db_error)?;
        db.busy_timeout(Duration::from_secs(1)).map_err(db_error)?;
        db.execute_batch("PRAGMA main.synchronous=FULL; PRAGMA trusted_schema=OFF;")
            .map_err(db_error)?;
        check_mode(&db, "PRAGMA main.journal_mode", "PRAGMA main.synchronous")?;
        Ok(db)
    }

    fn open(&self) -> Result<Connection, Unavailable> {
        let db = self.registry()?;
        db.execute("ATTACH DATABASE ?1 AS book", [&self.journal_uri])
            .map_err(db_error)?;
        db.execute_batch(SESSION).map_err(db_error)?;
        check_mode(&db, "PRAGMA book.journal_mode", "PRAGMA book.synchronous")?;
        Ok(db)
    }

    /// One-time, independently authorized first enrollment. Do not use for
    /// recovery. Refuse partial history, pending events or an existing scope.
    pub fn enroll(&mut self, initial: Checkpoint<'_>) -> Result<(), Unavailable> {
        let scope = initial.scope;
        if initial.epoch == 0
            || initial.revision != 1
            || [scope.project, scope.trust_domain, scope.repository]
                .iter()
                .any(|s| s.is_empty() || s.len() > 256 || !s.bytes().all(|b| b.is_ascii_graphic()))
        {
            return Err(Unavailable);
        }
        let key = scope_key(initial.scope);
        let mut db = self.open()?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_error)?;
        one(tx.execute(
            "INSERT INTO main.registry(scope,epoch,revision)
             SELECT ?1,?2,1 WHERE NOT EXISTS (SELECT 1 FROM main.sealed WHERE scope=?1)
             AND NOT EXISTS (SELECT 1 FROM main.pending WHERE scope=?1)
             AND NOT EXISTS (SELECT 1 FROM book.history WHERE scope=?1)",
            params![key, initial.epoch],
        ))?;
        one(tx.execute(
            "INSERT INTO book.journal(scope,epoch,revision) VALUES (?1,?2,1)",
            params![key, initial.epoch],
        ))?;
        tx.commit().map_err(db_error)
    }

    /// Only after the host independently establishes the exact committed
    /// checkpoint. This clears uncertainty alone. Redeliver any remaining
    /// authenticated failure via eligibility::record_failure before predicting.
    pub fn reconcile(&mut self, trusted: Checkpoint<'_>) -> Result<(), Unavailable> {
        let mut db = self.open()?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_error)?;
        one(tx.execute(
            RECONCILE,
            params![scope_key(trusted.scope), trusted.epoch, trusted.revision],
        ))?;
        tx.commit().map_err(db_error)
    }

    // Separate autocommit before attempting to open even a missing journal.
    fn enqueue(&self, scope: &str, key: &str) -> Result<(), Unavailable> {
        self.registry()?
            .execute(ENQUEUE, params![scope, key])
            .map_err(db_error)?;
        Ok(())
    }

    fn publish<'a>(
        &self,
        target: &Target<'a>,
        change: Change,
        transition: impl FnOnce(Snapshot<'a>) -> Result<History, Unavailable>,
    ) -> Result<Checkpoint<'a>, Unavailable> {
        let scope = scope_key(target.scope);
        let key = target_key(target);
        let failure = change == Change::ConfirmFailure;
        if failure {
            self.enqueue(&scope, &key)?;
        }
        let mut db = self.open()?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_error)?;
        let (host, journal, disabled, row) = tx
            .query_row(READ, params![scope, key, failure], |r| {
                Ok((
                    Checkpoint {
                        scope: target.scope,
                        epoch: r.get(0)?,
                        revision: r.get(1)?,
                    },
                    Checkpoint {
                        scope: target.scope,
                        epoch: r.get(2)?,
                        revision: r.get(3)?,
                    },
                    r.get::<_, bool>(4)?,
                    r.get::<_, Option<String>>(5)?,
                ))
            })
            .map_err(db_error)?;
        let history = match (disabled, row.as_deref()) {
            (true, _) => History::Disabled,
            (false, None) => History::Unseen,
            (false, Some("predicted")) => History::Predicted,
            (false, Some("failed")) => History::Failed,
            _ => return Err(Unavailable),
        };
        // SQLite INTEGER is signed. Reject exhaustion before the callback.
        if host.epoch == 0 || host.revision == 0 || host.revision >= i64::MAX as u64 {
            return Err(Unavailable);
        }
        let state = match transition(Snapshot {
            host,
            journal,
            history,
        })? {
            History::Predicted => "predicted",
            History::Failed => "failed",
            History::Disabled => "disabled",
            History::Unseen => return Err(Unavailable),
        };
        one(tx.execute(
            PUBLISH,
            params![scope, key, host.epoch, host.revision, state, failure],
        ))?;
        tx.commit().map_err(db_error)?;
        Ok(Checkpoint {
            revision: host.revision + 1,
            ..host
        })
    }

    fn acknowledge(
        &self,
        committed: Checkpoint<'_>,
        delivered: Option<&str>,
    ) -> Result<(), Unavailable> {
        let mut db = self.open()?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_error)?;
        one(tx.execute(
            ACK,
            params![
                scope_key(committed.scope),
                committed.epoch,
                committed.revision,
                delivered
            ],
        ))?;
        tx.commit().map_err(db_error)
    }
}

fn check_mode(db: &Connection, journal: &str, sync: &str) -> Result<(), Unavailable> {
    let mode: String = db.query_row(journal, [], |r| r.get(0)).map_err(db_error)?;
    let level: i64 = db.query_row(sync, [], |r| r.get(0)).map_err(db_error)?;
    if mode != "delete" || level != 2 {
        return Err(Unavailable);
    }
    Ok(())
}

impl Storage for EligibilityStore {
    fn update<'a>(
        &'a mut self,
        target: &Target<'a>,
        change: Change,
        transition: impl FnOnce(Snapshot<'a>) -> Result<History, Unavailable>,
    ) -> Result<Checkpoint<'a>, Unavailable> {
        let committed = self.publish(target, change, transition)?;
        let delivered = (change == Change::ConfirmFailure).then(|| target_key(target));
        self.acknowledge(committed, delivered.as_deref())?;
        Ok(committed)
    }
}

#[cfg(test)]
mod tests {
    use super::super::eligibility::{record_failure, ConfirmedFailure};
    use super::*;
    use std::fs;
    use uuid::Uuid;

    const SCOPE: Scope<'static> = Scope {
        project: "one",
        trust_domain: "local",
        repository: "studio/council",
    };
    const TARGET: Target<'static> = Target {
        scope: SCOPE,
        branch: "topic",
        base_branch: "main",
        source_revision: "1111111111111111111111111111111111111111",
        base_revision: "2222222222222222222222222222222222222222",
        integration_candidate: "3333333333333333333333333333333333333333",
        policy_revision: "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        head_generation: 7,
        plan_binding: "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
    };

    fn initial(scope: Scope<'_>) -> Checkpoint<'_> {
        Checkpoint {
            scope,
            epoch: 17,
            revision: 1,
        }
    }

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            let dir = Path::new("/dev/shm").join(format!("eligibility-{}", Uuid::new_v4()));
            fs::create_dir(&dir).unwrap();
            let f = Self(dir);
            fs::File::create_new(f.0.join("registry.db")).unwrap();
            fs::File::create_new(f.0.join("journal.db")).unwrap();
            let store = f.reopen();
            let db = store.registry().unwrap();
            db.execute("ATTACH DATABASE ?1 AS book", [&store.journal_uri])
                .unwrap();
            db.execute_batch(SCHEMA).unwrap();
            f
        }

        fn reopen(&self) -> EligibilityStore {
            EligibilityStore::new(&self.0.join("registry.db"), &self.0.join("journal.db")).unwrap()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    // Storage tests submit a synthetic prediction. Only the real evaluator
    // may decide readiness. Failures below use its record_failure entry point.
    fn prediction(snapshot: Snapshot<'_>) -> Result<History, Unavailable> {
        assert!(snapshot.host == snapshot.journal);
        Ok(match snapshot.history {
            History::Unseen => History::Predicted,
            prior => prior,
        })
    }

    fn observe(store: &mut EligibilityStore, target: Target<'_>) -> Result<History, Unavailable> {
        let mut seen = None;
        store.update(&target, Change::Predict, |snapshot| {
            seen = Some(snapshot.history);
            prediction(snapshot)
        })?;
        seen.ok_or(Unavailable)
    }

    #[test]
    fn lost_ack_requires_exact_recovery_and_advances_on_repeat() {
        let f = Fixture::new();
        let mut store = f.reopen();
        assert!(observe(&mut store, TARGET).is_err());
        store.enroll(initial(SCOPE)).unwrap();
        let committed = store.publish(&TARGET, Change::Predict, prediction).unwrap();
        assert_eq!(committed.revision, 2);
        let mut reopened = f.reopen();
        assert!(observe(&mut reopened, TARGET).is_err());
        assert!(reopened.enroll(initial(SCOPE)).is_err());
        assert!(reopened.reconcile(initial(SCOPE)).is_err());
        assert!(reopened
            .reconcile(Checkpoint {
                epoch: 18,
                ..committed
            })
            .is_err());
        reopened.reconcile(committed).unwrap();
        assert!(reopened.reconcile(committed).is_err());
        let ack = reopened.update(&TARGET, Change::Predict, prediction).unwrap();
        assert_eq!(ack.revision, 3);
    }

    #[test]
    fn failure_queued_before_aborted_write_survives_reopen() {
        let f = Fixture::new();
        let mut store = f.reopen();
        store.enroll(initial(SCOPE)).unwrap();
        assert_eq!(observe(&mut store, TARGET).unwrap(), History::Unseen);
        store
            .open()
            .unwrap()
            .execute_batch(
                "CREATE TRIGGER book.interrupt BEFORE UPDATE ON journal
                 BEGIN SELECT RAISE(ABORT,'interrupted'); END;",
            )
            .unwrap();
        let event = ConfirmedFailure(TARGET);
        assert!(record_failure(&mut store, event).is_err());
        let mut reopened = f.reopen();
        reopened
            .open()
            .unwrap()
            .execute_batch("DROP TRIGGER book.interrupt")
            .unwrap();
        assert!(observe(&mut reopened, TARGET).is_err());
        assert_eq!(
            record_failure(&mut reopened, event).unwrap(),
            History::Disabled
        );
        let next = Target {
            head_generation: 8,
            ..TARGET
        };
        assert_eq!(observe(&mut f.reopen(), next).unwrap(), History::Disabled);
    }

    #[test]
    fn late_failure_fences_prediction_ack_and_recovery_never_dequeues() {
        let f = Fixture::new();
        let mut store = f.reopen();
        store.enroll(initial(SCOPE)).unwrap();
        let committed = store.publish(&TARGET, Change::Predict, prediction).unwrap();
        let event = ConfirmedFailure(TARGET);
        assert!(record_failure(&mut f.reopen(), event).is_err());
        assert!(store.acknowledge(committed, None).is_err());
        store.reconcile(committed).unwrap();
        assert!(observe(&mut store, TARGET).is_err());

        // Interrupt again after both disable latches commit but before delivery ack.
        let disabled = store
            .publish(&TARGET, Change::ConfirmFailure, |snapshot| {
                assert_eq!(snapshot.history, History::Predicted);
                Ok(History::Disabled)
            })
            .unwrap();
        let mut reopened = f.reopen();
        assert!(reopened.acknowledge(disabled, Some("other")).is_err());
        reopened.reconcile(disabled).unwrap();
        assert!(observe(&mut reopened, TARGET).is_err());
        assert_eq!(
            record_failure(&mut reopened, event).unwrap(),
            History::Disabled
        );
        assert_eq!(observe(&mut f.reopen(), TARGET).unwrap(), History::Disabled);
    }

    #[test]
    fn missing_rewound_or_truncated_history_never_clears_quarantine() {
        let f = Fixture::new();
        let mut store = f.reopen();
        store.enroll(initial(SCOPE)).unwrap();
        let path = f.0.join("journal.db");
        let old = f.0.join("old.db");
        let good = f.0.join("good.db");
        fs::copy(&path, &old).unwrap();
        let committed = store.publish(&TARGET, Change::Predict, prediction).unwrap();
        fs::rename(&path, &good).unwrap();
        assert!(store.reconcile(committed).is_err());
        assert!(!path.exists());
        fs::rename(old, &path).unwrap();
        assert!(store.reconcile(committed).is_err());
        fs::copy(&good, &path).unwrap();
        store
            .open()
            .unwrap()
            .execute("DELETE FROM book.history", [])
            .unwrap();
        assert!(store.reconcile(committed).is_err());
        fs::rename(good, path).unwrap();
        store.reconcile(committed).unwrap();
        assert_eq!(observe(&mut store, TARGET).unwrap(), History::Predicted);
    }

    #[test]
    fn missing_journal_does_not_lose_or_export_a_pending_failure() {
        let f = Fixture::new();
        let mut store = f.reopen();
        let other = Scope {
            project: "two",
            ..SCOPE
        };
        let foreign = Target {
            scope: other,
            ..TARGET
        };
        store.enroll(initial(SCOPE)).unwrap();
        store.enroll(initial(other)).unwrap();
        assert_eq!(observe(&mut store, TARGET).unwrap(), History::Unseen);
        let path = f.0.join("journal.db");
        let saved = f.0.join("intact.db");
        fs::rename(&path, &saved).unwrap();
        let event = ConfirmedFailure(TARGET);
        assert!(record_failure(&mut store, event).is_err());
        assert!(!path.exists());
        fs::rename(saved, path).unwrap();
        let mut reopened = f.reopen();
        assert!(observe(&mut reopened, TARGET).is_err());
        assert_eq!(observe(&mut reopened, foreign).unwrap(), History::Unseen);
        assert_eq!(
            record_failure(&mut reopened, event).unwrap(),
            History::Disabled
        );
        assert_eq!(observe(&mut reopened, foreign).unwrap(), History::Predicted);
        assert_eq!(observe(&mut reopened, TARGET).unwrap(), History::Disabled);
    }

    #[test]
    fn identical_target_pins_do_not_share_failures_between_projects() {
        let f = Fixture::new();
        let mut store = f.reopen();
        let other = Scope {
            project: "two",
            ..SCOPE
        };
        let foreign = Target {
            scope: other,
            ..TARGET
        };
        store.enroll(initial(SCOPE)).unwrap();
        store.enroll(initial(other)).unwrap();
        assert_eq!(observe(&mut store, TARGET).unwrap(), History::Unseen);
        assert_eq!(
            record_failure(&mut store, ConfirmedFailure(foreign)).unwrap(),
            History::Failed
        );
        // Same checkpoint numbers and target key, but the protected rows differ.
        store
            .open()
            .unwrap()
            .execute(
                "UPDATE book.history SET state='failed' WHERE scope=?1",
                [scope_key(SCOPE)],
            )
            .unwrap();
        assert!(observe(&mut store, TARGET).is_err());
        assert_eq!(observe(&mut store, foreign).unwrap(), History::Failed);
    }
}
