// Test only. Offline regression for the real eligibility_store: durable reopen
// after partial acknowledgement and interrupted persistence. Nothing here is
// registered with Council, contacts a network or supplies an approval.
//
// Only the public store API is used (new, enroll, reconcile, Storage::update,
// record_failure). Faults are injected as SQLite triggers on throwaway files
// in /dev/shm, never by editing or copying the evaluator. Expected crate
// layout is the eligibility-review one (same dev-dependencies: rusqlite,
// uuid) with this file as the library root. The existing in-module tests
// reach private helpers; this file deliberately covers the same invariants
// from the outside, across a full reopen, after update() itself returns Err.
#![cfg(test)]
#![allow(dead_code)]

#[path = "../../../src-tauri/src/optimization/eligibility.rs"]
mod eligibility;
#[path = "../../../src-tauri/src/optimization/eligibility_store.rs"]
mod eligibility_store;

mod regression {
    use super::eligibility::{
        record_failure, Change, Checkpoint, ConfirmedFailure, History, Scope, Storage, Target,
        Unavailable,
    };
    use super::eligibility_store::{EligibilityStore, SCHEMA};
    use rusqlite::Connection;
    use std::fs;
    use std::path::{Path, PathBuf};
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
    const EPOCH: u64 = 17;

    fn sibling() -> Target<'static> {
        Target {
            head_generation: 8,
            ..TARGET
        }
    }

    fn cp(revision: u64) -> Checkpoint<'static> {
        Checkpoint {
            scope: SCOPE,
            epoch: EPOCH,
            revision,
        }
    }

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            let dir = Path::new("/dev/shm").join(format!("eligibility-reg-{}", Uuid::new_v4()));
            fs::create_dir(&dir).unwrap();
            let f = Self(dir);
            fs::File::create_new(f.registry_path()).unwrap();
            fs::File::create_new(f.journal_path()).unwrap();
            let db = f.raw();
            db.execute_batch(SCHEMA).unwrap();
            f
        }

        fn registry_path(&self) -> PathBuf {
            self.0.join("registry.db")
        }

        fn journal_path(&self) -> PathBuf {
            self.0.join("journal.db")
        }

        // A fresh host-side store on every call models a process restart.
        fn reopen(&self) -> EligibilityStore {
            EligibilityStore::new(&self.registry_path(), &self.journal_path()).unwrap()
        }

        // Fault-injection and inspection handle: registry as main, journal as book.
        fn raw(&self) -> Connection {
            let db = Connection::open(self.registry_path()).unwrap();
            db.execute("ATTACH DATABASE ?1 AS book", [self.journal_path().to_str().unwrap()])
                .unwrap();
            db
        }

        fn count(&self, sql: &str) -> i64 {
            self.raw().query_row(sql, [], |r| r.get(0)).unwrap()
        }

        fn pending(&self) -> i64 {
            self.count("SELECT COUNT(*) FROM main.pending")
        }

        fn uncertain(&self) -> i64 {
            self.count("SELECT uncertain FROM main.registry")
        }

        fn revision(&self) -> i64 {
            self.count("SELECT revision FROM main.registry")
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    // Synthetic prediction: the storage layer is under test, not readiness.
    fn observe(store: &mut EligibilityStore, target: Target<'_>) -> Result<History, Unavailable> {
        let mut seen = None;
        store.update(&target, Change::Predict, |snapshot| {
            assert!(snapshot.host == snapshot.journal);
            seen = Some(snapshot.history);
            Ok(match snapshot.history {
                History::Unseen => History::Predicted,
                prior => prior,
            })
        })?;
        seen.ok_or(Unavailable)
    }

    fn enrolled() -> Fixture {
        let f = Fixture::new();
        f.reopen()
            .enroll(Checkpoint {
                scope: SCOPE,
                epoch: EPOCH,
                revision: 1,
            })
            .unwrap();
        f
    }

    #[test]
    fn interrupted_prediction_ack_stays_uncertain_across_reopen_until_exact_reconcile() {
        let f = enrolled();
        f.raw()
            .execute_batch(
                "CREATE TRIGGER main.block_ack BEFORE UPDATE ON registry
                 WHEN OLD.uncertain=1 AND NEW.uncertain=0
                 BEGIN SELECT RAISE(ABORT,'interrupted'); END;",
            )
            .unwrap();
        // The write commits, the acknowledgement does not: the caller gets Err.
        assert!(observe(&mut f.reopen(), TARGET).is_err());
        assert_eq!((f.revision(), f.uncertain()), (2, 1));

        // After a restart nothing is predicted, enrolled or recovered by guesswork.
        let mut reopened = f.reopen();
        assert!(observe(&mut reopened, TARGET).is_err());
        assert!(observe(&mut reopened, sibling()).is_err());
        assert!(reopened.enroll(cp(1)).is_err());
        for wrong in [
            cp(1),
            cp(3),
            Checkpoint {
                epoch: EPOCH + 1,
                ..cp(2)
            },
        ] {
            assert!(reopened.reconcile(wrong).is_err());
        }
        // Even the exact checkpoint cannot clear uncertainty while persistence fails.
        assert!(reopened.reconcile(cp(2)).is_err());
        assert_eq!((f.revision(), f.uncertain()), (2, 1));
        assert!(observe(&mut f.reopen(), TARGET).is_err());

        f.raw().execute_batch("DROP TRIGGER main.block_ack").unwrap();
        let mut recovered = f.reopen();
        recovered.reconcile(cp(2)).unwrap();
        assert!(recovered.reconcile(cp(2)).is_err());
        assert_eq!(f.uncertain(), 0);
        // The committed prediction survived the interruption and is not re-derived.
        assert_eq!(observe(&mut recovered, TARGET).unwrap(), History::Predicted);
        assert_eq!(f.revision(), 3);
    }

    #[test]
    fn interrupted_failure_ack_keeps_failure_queued_and_scope_fenced_until_redelivery() {
        let f = enrolled();
        assert_eq!(observe(&mut f.reopen(), TARGET).unwrap(), History::Unseen);
        assert_eq!(f.revision(), 2);
        f.raw()
            .execute_batch(
                "CREATE TRIGGER main.keep_pending BEFORE DELETE ON pending
                 BEGIN SELECT RAISE(ABORT,'interrupted'); END;",
            )
            .unwrap();
        let event = ConfirmedFailure(TARGET);
        // The disable latch commits at revision 3, but delivery is not acknowledged.
        assert!(record_failure(&mut f.reopen(), event).is_err());
        assert_eq!((f.revision(), f.uncertain(), f.pending()), (3, 1, 1));

        let mut reopened = f.reopen();
        assert!(observe(&mut reopened, TARGET).is_err());
        assert!(observe(&mut reopened, sibling()).is_err());
        assert!(reopened.reconcile(cp(2)).is_err());

        f.raw().execute_batch("DROP TRIGGER main.keep_pending").unwrap();
        let mut recovered = f.reopen();
        recovered.reconcile(cp(3)).unwrap();
        // Reconciliation clears uncertainty only. The failure is still undelivered,
        // so predictions for the whole scope remain blocked.
        assert_eq!((f.uncertain(), f.pending()), (0, 1));
        assert!(observe(&mut recovered, TARGET).is_err());
        assert!(observe(&mut recovered, sibling()).is_err());

        assert_eq!(record_failure(&mut recovered, event).unwrap(), History::Disabled);
        assert_eq!(f.pending(), 0);
        assert_eq!(observe(&mut f.reopen(), TARGET).unwrap(), History::Disabled);
        assert_eq!(observe(&mut f.reopen(), sibling()).unwrap(), History::Disabled);
    }

    #[test]
    fn aborted_prediction_write_leaves_no_phantom_state_and_retry_is_exact() {
        let f = enrolled();
        f.raw()
            .execute_batch(
                "CREATE TRIGGER book.interrupt BEFORE UPDATE ON journal
                 BEGIN SELECT RAISE(ABORT,'interrupted'); END;",
            )
            .unwrap();
        assert!(observe(&mut f.reopen(), TARGET).is_err());
        // Nothing advanced, nothing sealed, nothing uncertain: the abort rolled back.
        assert_eq!((f.revision(), f.uncertain(), f.pending()), (1, 0, 0));
        assert_eq!(f.count("SELECT COUNT(*) FROM main.sealed"), 0);
        assert_eq!(f.count("SELECT COUNT(*) FROM book.history"), 0);

        f.raw().execute_batch("DROP TRIGGER book.interrupt").unwrap();
        let mut retry = f.reopen();
        assert_eq!(observe(&mut retry, TARGET).unwrap(), History::Unseen);
        assert_eq!(f.revision(), 2);
        assert_eq!(observe(&mut retry, TARGET).unwrap(), History::Predicted);
        assert_eq!(f.revision(), 3);
    }

    #[test]
    fn interrupted_ack_after_prior_prediction_cannot_be_bypassed_by_new_failure() {
        let f = enrolled();
        assert_eq!(observe(&mut f.reopen(), TARGET).unwrap(), History::Unseen);
        f.raw()
            .execute_batch(
                "CREATE TRIGGER main.block_ack BEFORE UPDATE ON registry
                 WHEN OLD.uncertain=1 AND NEW.uncertain=0
                 BEGIN SELECT RAISE(ABORT,'interrupted'); END;",
            )
            .unwrap();
        // A repeat prediction commits at revision 3 but is never acknowledged.
        assert!(observe(&mut f.reopen(), TARGET).is_err());
        assert_eq!((f.revision(), f.uncertain()), (3, 1));
        // A failure arriving while uncertain is queued durably yet cannot commit.
        let event = ConfirmedFailure(TARGET);
        assert!(record_failure(&mut f.reopen(), event).is_err());
        assert_eq!((f.revision(), f.uncertain(), f.pending()), (3, 1, 1));

        f.raw().execute_batch("DROP TRIGGER main.block_ack").unwrap();
        let mut recovered = f.reopen();
        recovered.reconcile(cp(3)).unwrap();
        assert!(observe(&mut recovered, sibling()).is_err());
        assert_eq!(record_failure(&mut recovered, event).unwrap(), History::Disabled);
        assert_eq!(f.pending(), 0);
        assert_eq!(observe(&mut f.reopen(), sibling()).unwrap(), History::Disabled);
    }
}
