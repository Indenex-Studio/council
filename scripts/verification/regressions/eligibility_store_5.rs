//! Offline regression for the real eligibility_store: corrupt or truncated
//! durable rows and files must fall back to refusal (Err) before the
//! evaluator callback runs. Nothing here is a production decision, and no
//! module is registered with Council.
//!
//! Gap covered, beyond the in-module tests (deleted history, missing or
//! rewound journal, cross-project rows): byte-level truncation or garbage in
//! either file, single-row disagreement between registry and journal, and
//! loss of the registry rows. Refusal must also leave both files byte-identical,
//! so a damaged store is never repaired, re-enrolled or reset implicitly.
//!
//! Standalone: this file is its own crate root (a lib or test target).
//! Dev-dependencies must match scripts/verification/eligibility-review
//! (rusqlite =0.37.0 bundled, uuid =1.29.3 v4, serde_json, sha2 =0.10.9).
//! Point a manifest's [lib] path at this file and run with
//! `cargo test --locked --offline -j1 -- --test-threads=1 corrupt_durable_rows`.
//! The embedded store tests also compile in and run; the filter skips them.
#![cfg(test)]
#![allow(dead_code, unused_imports)]

#[path = "../../../src-tauri/src/optimization/eligibility.rs"]
mod eligibility;
#[path = "../../../src-tauri/src/optimization/eligibility_store.rs"]
mod eligibility_store;

mod corrupt_durable_rows {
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
    // Never recorded, so an intact store reports it as Unseen.
    const OTHER: Target<'static> = Target {
        head_generation: 8,
        ..TARGET
    };

    /// Intact store after enrollment (revision 1) and one prediction for
    /// TARGET (revision 2). Pristine copies of both files allow exact restore.
    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            let base = if Path::new("/dev/shm").is_dir() {
                PathBuf::from("/dev/shm")
            } else {
                std::env::temp_dir()
            };
            let dir = base.join(format!("eligibility-corrupt-{}", Uuid::new_v4()));
            fs::create_dir(&dir).unwrap();
            let f = Self(dir);
            let db = Connection::open(f.registry()).unwrap();
            db.execute(
                "ATTACH DATABASE ?1 AS book",
                [f.journal().to_str().unwrap()],
            )
            .unwrap();
            db.execute_batch(SCHEMA).unwrap();
            drop(db);
            let mut store = f.store();
            store.enroll(Self::checkpoint(1)).unwrap();
            assert_eq!(attempt(&mut store, TARGET).0, Some(History::Unseen));
            drop(store);
            fs::copy(f.registry(), f.0.join("registry.pristine")).unwrap();
            fs::copy(f.journal(), f.0.join("journal.pristine")).unwrap();
            f
        }

        fn checkpoint(revision: u64) -> Checkpoint<'static> {
            Checkpoint {
                scope: SCOPE,
                epoch: 17,
                revision,
            }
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

        fn restore(&self) {
            fs::copy(self.0.join("registry.pristine"), self.registry()).unwrap();
            fs::copy(self.0.join("journal.pristine"), self.journal()).unwrap();
        }

        fn sql(&self, statements: &str) {
            let db = Connection::open(self.registry()).unwrap();
            db.execute(
                "ATTACH DATABASE ?1 AS book",
                [self.journal().to_str().unwrap()],
            )
            .unwrap();
            db.execute_batch(statements).unwrap();
        }

        fn count(&self, table: &str) -> i64 {
            let db = Connection::open(self.registry()).unwrap();
            db.execute(
                "ATTACH DATABASE ?1 AS book",
                [self.journal().to_str().unwrap()],
            )
            .unwrap();
            db.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
                .unwrap()
        }

        fn bytes(&self) -> (Vec<u8>, Vec<u8>) {
            (
                fs::read(self.registry()).unwrap(),
                fs::read(self.journal()).unwrap(),
            )
        }

        fn truncate(path: &Path, len: u64) {
            fs::OpenOptions::new()
                .write(true)
                .open(path)
                .unwrap()
                .set_len(len)
                .unwrap();
        }

        /// Uncertainty means refusal: the evaluator callback never runs (so it
        /// never sees Unseen or Predicted), every entry point errs, and the
        /// damaged files are left exactly as found.
        fn assert_refused(&self, what: &str) {
            let before = self.bytes();
            for target in [TARGET, OTHER] {
                let (seen, result) = attempt(&mut self.store(), target);
                assert!(seen.is_none(), "{what}: callback ran with {seen:?}");
                assert!(result.is_err(), "{what}: prediction was accepted");
            }
            assert!(
                self.store().reconcile(Self::checkpoint(2)).is_err(),
                "{what}: reconcile"
            );
            let fresh = Checkpoint {
                epoch: 99,
                revision: 1,
                ..Self::checkpoint(1)
            };
            assert!(self.store().enroll(fresh).is_err(), "{what}: re-enrolled");
            assert!(
                self.bytes() == before,
                "{what}: refusal rewrote durable files"
            );
        }

        fn assert_healthy(&self, what: &str) {
            assert_eq!(
                attempt(&mut self.store(), TARGET).0,
                Some(History::Predicted),
                "{what}"
            );
            assert_eq!(
                attempt(&mut self.store(), OTHER).0,
                Some(History::Unseen),
                "{what}"
            );
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    /// Returns the history the callback saw (None if it never ran) and whether
    /// the real store accepted the synthetic prediction.
    fn attempt(
        store: &mut EligibilityStore,
        target: Target<'_>,
    ) -> (Option<History>, Result<(), Unavailable>) {
        let mut seen = None;
        let result = store
            .update(&target, Change::Predict, |snapshot| {
                seen = Some(snapshot.history);
                Ok(match snapshot.history {
                    History::Unseen => History::Predicted,
                    prior => prior,
                })
            })
            .map(|_| ());
        (seen, result)
    }

    #[test]
    fn empty_or_garbage_files_are_refused_and_never_reinitialized() {
        let f = Fixture::new();
        f.assert_healthy("setup");
        for (name, garbage) in [("empty", false), ("garbage", true)] {
            for which in ["registry", "journal"] {
                f.restore();
                let path = if which == "registry" {
                    f.registry()
                } else {
                    f.journal()
                };
                if garbage {
                    fs::write(&path, vec![0xA5u8; 8192]).unwrap();
                } else {
                    Fixture::truncate(&path, 0);
                }
                f.assert_refused(&format!("{name} {which}"));
                f.restore();
                f.assert_healthy(&format!("{name} {which} restored"));
            }
        }
    }

    #[test]
    fn truncation_never_yields_a_more_permissive_answer_than_the_intact_store() {
        let f = Fixture::new();
        let len = |p: &Path| fs::metadata(p).unwrap().len();
        for which in ["registry", "journal"] {
            let path = if which == "registry" {
                f.registry()
            } else {
                f.journal()
            };
            let full = len(&path);
            let mut cuts = vec![1, 16, 100, 512, full / 2];
            if full > 4096 {
                cuts.push(full - full % 4096 - 4096);
            }
            for cut in cuts {
                for (target, expected) in [(TARGET, History::Predicted), (OTHER, History::Unseen)] {
                    f.restore();
                    Fixture::truncate(&path, cut);
                    // Either refused before the callback, or exactly the intact
                    // answer. Never a different history for the same target.
                    match attempt(&mut f.store(), target) {
                        (None, Err(_)) => {}
                        (Some(seen), _) => assert_eq!(
                            seen, expected,
                            "{which} cut to {cut} bytes changed the answer"
                        ),
                        (None, Ok(())) => unreachable!("accepted without evaluation"),
                    }
                }
            }
        }
    }

    #[test]
    fn disagreeing_rows_between_registry_and_journal_are_refused() {
        let f = Fixture::new();
        let cases = [
            (
                "journal rewound",
                "UPDATE book.journal SET revision=revision-1",
            ),
            (
                "journal ahead",
                "UPDATE book.journal SET revision=revision+1",
            ),
            ("journal epoch", "UPDATE book.journal SET epoch=epoch+1"),
            ("registry epoch", "UPDATE main.registry SET epoch=epoch+1"),
            (
                "journal disabled only",
                "UPDATE book.journal SET disabled=1",
            ),
            (
                "registry disabled only",
                "UPDATE main.registry SET disabled=1",
            ),
            ("history flipped", "UPDATE book.history SET state='failed'"),
            ("sealed flipped", "UPDATE main.sealed SET state='failed'"),
            ("sealed row lost", "DELETE FROM main.sealed"),
            (
                "extra history row",
                "INSERT INTO book.history SELECT scope,'[\"ghost\"]','predicted' FROM book.journal",
            ),
            (
                "extra sealed row",
                "INSERT INTO main.sealed SELECT scope,'[\"ghost\"]','predicted' FROM book.journal",
            ),
            (
                "delivery without queued failure",
                "UPDATE main.registry SET uncertain=1, delivery='ghost'",
            ),
        ];
        for (name, statement) in cases {
            f.restore();
            f.sql(statement);
            f.assert_refused(name);
            f.restore();
            f.assert_healthy(&format!("{name} restored"));
        }
    }

    #[test]
    fn lost_registry_rows_cannot_be_replaced_by_a_fresh_enrollment() {
        let f = Fixture::new();
        f.sql("DELETE FROM main.registry; DELETE FROM book.journal;");
        assert_eq!(f.count("main.sealed"), 1);
        assert_eq!(f.count("book.history"), 1);
        f.assert_refused("registry and journal rows lost");
    }

    #[test]
    fn failure_queued_before_a_truncated_journal_is_kept_and_still_disables() {
        let f = Fixture::new();
        Fixture::truncate(&f.journal(), 0);
        assert!(record_failure(&mut f.store(), ConfirmedFailure(TARGET)).is_err());
        // The durable queue entry survives the refused write.
        assert_eq!(f.count("main.pending"), 1);
        // Repair only the journal. The queued failure still blocks predictions.
        fs::copy(f.0.join("journal.pristine"), f.journal()).unwrap();
        let (seen, result) = attempt(&mut f.store(), OTHER);
        assert!(seen.is_none() && result.is_err());
        assert_eq!(
            record_failure(&mut f.store(), ConfirmedFailure(TARGET)).unwrap(),
            History::Disabled
        );
        assert_eq!(attempt(&mut f.store(), OTHER).0, Some(History::Disabled));
        assert_eq!(f.count("main.pending"), 0);
    }
}
