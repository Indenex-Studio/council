// Test only. Offline regression for the real T257 eligibility_store:
// repeated failure delivery and idempotent acknowledgement. None of these
// modules is registered with Council, and no policy or approval is supplied.
//
// This file adds no manifest. Build it as a library root from a scratch crate
// (outside the repo) that uses the same pinned dev-dependencies as
// scripts/verification/eligibility-review/Cargo.toml (rusqlite bundled,
// serde_json, sha2, uuid v4) with `[lib] path` pointing here, then run
// `cargo test --locked --offline -j1 -- --test-threads=1`.
// Needs a writable /dev/shm. The eligibility-review harness is not modified.
#![cfg(test)]
#![allow(dead_code)]

#[path = "../../../src-tauri/src/optimization/eligibility.rs"]
mod eligibility;
#[path = "../../../src-tauri/src/optimization/eligibility_store.rs"]
mod eligibility_store;

mod regression {
    use super::eligibility::{
        record_failure, Change, Checkpoint, ConfirmedFailure, History, Scope, Storage, Target,
    };
    use super::eligibility_store::{EligibilityStore, SCHEMA};
    use rusqlite::Connection;
    use std::fs;
    use std::path::{Path, PathBuf};
    use uuid::Uuid;

    const EPOCH: u64 = 17;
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
    const OTHER: Target<'static> = Target {
        head_generation: 8,
        ..TARGET
    };

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            let dir = Path::new("/dev/shm").join(format!("eligibility-r6-{}", Uuid::new_v4()));
            fs::create_dir(&dir).unwrap();
            let f = Self(dir);
            let db = Connection::open(f.registry()).unwrap();
            db.execute(
                "ATTACH DATABASE ?1 AS book",
                [f.journal().to_str().unwrap()],
            )
            .unwrap();
            db.execute_batch(SCHEMA).unwrap();
            f
        }
        fn registry(&self) -> PathBuf {
            self.0.join("registry.db")
        }
        fn journal(&self) -> PathBuf {
            self.0.join("journal.db")
        }
        fn store(&self) -> EligibilityStore {
            EligibilityStore::new(&self.registry(), &self.journal()).unwrap()
        }
        fn raw(&self) -> Connection {
            Connection::open(self.registry()).unwrap()
        }
        fn enrolled(&self) -> EligibilityStore {
            let mut s = self.store();
            s.enroll(Checkpoint {
                scope: SCOPE,
                epoch: EPOCH,
                revision: 1,
            })
            .unwrap();
            s
        }
        /// (revision, uncertain, delivery is set, disabled, pending rows, sealed rows)
        fn view(&self) -> (u64, bool, bool, bool, i64, i64) {
            let db = self.raw();
            let (rev, unc, del, dis) = db
                .query_row(
                    "SELECT revision, uncertain, delivery IS NOT NULL, disabled FROM registry",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .unwrap();
            let count = |t: &str| -> i64 {
                db.query_row(&format!("SELECT COUNT(*) FROM {t}"), [], |r| r.get(0))
                    .unwrap()
            };
            (rev, unc, del, dis, count("pending"), count("sealed"))
        }
        fn checkpoint(&self) -> Checkpoint<'static> {
            Checkpoint {
                scope: SCOPE,
                epoch: EPOCH,
                revision: self.view().0,
            }
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn predict(store: &mut EligibilityStore, target: Target<'_>) -> Result<History, ()> {
        let mut seen = None;
        store
            .update(&target, Change::Predict, |s| {
                seen = Some(s.history);
                Ok(match s.history {
                    History::Unseen => History::Predicted,
                    prior => prior,
                })
            })
            .map_err(|_| ())?;
        seen.ok_or(())
    }

    /// Make only the acknowledgement transaction fail: publish sets
    /// uncertain=1 and passes, the acknowledgement clears it and aborts.
    fn lose_acknowledgements(f: &Fixture) {
        f.raw()
            .execute_batch(
                "CREATE TRIGGER lose_ack BEFORE UPDATE ON registry WHEN NEW.uncertain=0
                 BEGIN SELECT RAISE(ABORT,'lost'); END;",
            )
            .unwrap();
    }

    fn restore_acknowledgements(f: &Fixture) {
        f.raw().execute_batch("DROP TRIGGER lose_ack").unwrap();
    }

    #[test]
    fn repeated_failure_for_unseen_target_stays_failed_and_leaves_no_residue() {
        let f = Fixture::new();
        let mut store = f.enrolled();
        let event = ConfirmedFailure(TARGET);
        for round in 1..=4u64 {
            assert_eq!(record_failure(&mut store, event).unwrap(), History::Failed);
            // Each delivery commits once and its acknowledgement fully clears
            // the queue: no duplicate pending key, no stuck uncertainty.
            let (rev, uncertain, delivery, disabled, pending, sealed) = f.view();
            assert_eq!(rev, 1 + round);
            assert!(!uncertain && !delivery && !disabled);
            assert_eq!((pending, sealed), (0, 1));
        }
        // Repeats never promote a failed target; the same one can only read Failed.
        assert_eq!(predict(&mut store, TARGET), Ok(History::Failed));
        // A different target in the scope is unaffected by a plain failure.
        assert_eq!(predict(&mut store, OTHER), Ok(History::Unseen));
    }

    #[test]
    fn repeated_failure_after_prediction_keeps_the_scope_disabled() {
        let f = Fixture::new();
        let mut store = f.enrolled();
        assert_eq!(predict(&mut store, TARGET), Ok(History::Unseen));
        let event = ConfirmedFailure(TARGET);
        for _ in 0..3 {
            assert_eq!(
                record_failure(&mut store, event).unwrap(),
                History::Disabled
            );
            let (_, uncertain, delivery, disabled, pending, sealed) = f.view();
            assert!(!uncertain && !delivery && disabled);
            // The original sealed prediction is neither rewritten nor duplicated.
            assert_eq!((pending, sealed), (0, 1));
            let state: String = f
                .raw()
                .query_row("SELECT state FROM sealed", [], |r| r.get(0))
                .unwrap();
            assert_eq!(state, "predicted");
        }
        // The latch is scope-wide and a fresh handle sees it too.
        assert_eq!(predict(&mut f.store(), OTHER), Ok(History::Disabled));
        assert_eq!(predict(&mut f.store(), TARGET), Ok(History::Disabled));
    }

    #[test]
    fn lost_failure_acknowledgement_holds_until_exact_recovery_then_redelivery() {
        let f = Fixture::new();
        let mut store = f.enrolled();
        assert_eq!(predict(&mut store, TARGET), Ok(History::Unseen));
        lose_acknowledgements(&f);
        let event = ConfirmedFailure(TARGET);
        assert!(record_failure(&mut store, event).is_err());

        // The failure is committed but undelivered: still queued, still uncertain.
        let (rev, uncertain, delivery, disabled, pending, _) = f.view();
        assert!(uncertain && delivery && disabled);
        assert_eq!(pending, 1);
        let stuck = f.checkpoint();

        restore_acknowledgements(&f);
        let mut reopened = f.store();
        // Uncertainty fails closed for both predictions and repeat deliveries.
        assert!(predict(&mut reopened, OTHER).is_err());
        assert!(record_failure(&mut reopened, event).is_err());
        // Recovery needs the exact committed checkpoint, and never twice.
        for bad in [
            Checkpoint {
                revision: rev - 1,
                ..stuck
            },
            Checkpoint {
                revision: rev + 1,
                ..stuck
            },
            Checkpoint {
                epoch: EPOCH + 1,
                ..stuck
            },
        ] {
            assert!(reopened.reconcile(bad).is_err());
        }
        assert_eq!(f.view().4, 1);
        reopened.reconcile(stuck).unwrap();
        assert!(reopened.reconcile(stuck).is_err());

        // Reconciliation clears uncertainty alone: the failure stays queued
        // and nothing may be predicted until it is redelivered.
        let (_, uncertain, delivery, disabled, pending, _) = f.view();
        assert!(!uncertain && !delivery && disabled);
        assert_eq!(pending, 1);
        assert!(predict(&mut reopened, OTHER).is_err());

        // Redelivery acknowledges and dequeues; further redeliveries are no-ops
        // that commit again without growing any table.
        for _ in 0..2 {
            assert_eq!(
                record_failure(&mut reopened, event).unwrap(),
                History::Disabled
            );
            let (_, uncertain, delivery, disabled, pending, sealed) = f.view();
            assert!(!uncertain && !delivery && disabled);
            assert_eq!((pending, sealed), (0, 1));
        }
        assert_eq!(predict(&mut reopened, OTHER), Ok(History::Disabled));
    }

    #[test]
    fn repeated_lost_acknowledgements_do_not_duplicate_or_release_the_failure() {
        let f = Fixture::new();
        let mut store = f.enrolled();
        lose_acknowledgements(&f);
        let event = ConfirmedFailure(TARGET);
        // Delivery fails before acknowledgement the first time. The retry cannot
        // proceed on a stale handle's view: it is fenced until recovery.
        assert!(record_failure(&mut store, event).is_err());
        let first = f.view();
        assert_eq!((first.4, first.5), (1, 1));
        assert!(record_failure(&mut f.store(), event).is_err());
        assert!(record_failure(&mut f.store(), event).is_err());
        // Failed attempts change nothing: same revision, one queued key, one seal.
        assert_eq!(f.view(), first);

        restore_acknowledgements(&f);
        f.store().reconcile(f.checkpoint()).unwrap();
        assert_eq!(
            record_failure(&mut f.store(), event).unwrap(),
            History::Failed
        );
        let end = f.view();
        assert_eq!((end.1, end.2, end.4, end.5), (false, false, 0, 1));
        // Conservative fallback: the failed target is never reported as predicted.
        assert_eq!(predict(&mut f.store(), TARGET), Ok(History::Failed));
    }

    #[test]
    fn a_settled_scope_rejects_stray_recovery_without_changing_state() {
        let f = Fixture::new();
        let mut store = f.enrolled();
        assert_eq!(
            record_failure(&mut store, ConfirmedFailure(TARGET)).unwrap(),
            History::Failed
        );
        let before = f.view();
        let current = f.checkpoint();
        // Acknowledgement/recovery is only valid while uncertain; once settled a
        // replay of the same checkpoint (or any other) is refused and inert.
        for cp in [
            current,
            Checkpoint {
                revision: current.revision - 1,
                ..current
            },
            Checkpoint {
                revision: 1,
                ..current
            },
        ] {
            assert!(store.reconcile(cp).is_err());
        }
        assert_eq!(f.view(), before);
        assert_eq!(predict(&mut store, OTHER), Ok(History::Unseen));
    }
}
