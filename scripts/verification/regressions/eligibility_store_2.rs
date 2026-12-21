// Test only. Offline regression for the real eligibility_store: repositories
// that share a project, trust domain, branch name and every revision pin must
// keep separate history, failure latches and integrity checks.
//
// Existing coverage (eligibility_store.rs) isolates different *projects* only.
// This file covers the distinct repository axis. It adds no shared harness and
// registers nothing with Council; it is its own crate root. To run it, point a
// scratch lib crate at this file with the dependencies pinned in
// scripts/verification/eligibility-review/Cargo.toml, then:
//   cargo test --locked --offline -j1 -- --test-threads=1
#![cfg(test)]
#![allow(dead_code)]

#[path = "../../../src-tauri/src/optimization/eligibility.rs"]
mod eligibility;
#[path = "../../../src-tauri/src/optimization/eligibility_store.rs"]
mod eligibility_store;

use eligibility::{
    record_failure, Change, Checkpoint, ConfirmedFailure, History, Scope, Snapshot, Storage,
    Target, Unavailable,
};
use eligibility_store::{EligibilityStore, SCHEMA};
use rusqlite::{Connection, OpenFlags};
use std::fs;
use std::path::{Path, PathBuf};
use uuid::Uuid;

const REPO_A: Scope<'static> = Scope {
    project: "one",
    trust_domain: "local",
    repository: "studio/council",
};
const REPO_B: Scope<'static> = Scope {
    repository: "studio/council-fork",
    ..REPO_A
};
const TARGET_A: Target<'static> = Target {
    scope: REPO_A,
    branch: "topic",
    base_branch: "main",
    source_revision: "1111111111111111111111111111111111111111",
    base_revision: "2222222222222222222222222222222222222222",
    integration_candidate: "3333333333333333333333333333333333333333",
    policy_revision: "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    head_generation: 7,
    plan_binding: "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
};
// Identical in every field except the repository.
const TARGET_B: Target<'static> = Target {
    scope: REPO_B,
    ..TARGET_A
};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let dir = Path::new("/dev/shm").join(format!("eligibility-repos-{}", Uuid::new_v4()));
        fs::create_dir(&dir).unwrap();
        let f = Self(dir);
        let db = Connection::open_with_flags(
            f.registry(),
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_URI,
        )
        .unwrap();
        db.execute(
            "ATTACH DATABASE ?1 AS book",
            [format!("file:{}?mode=rwc", f.journal().to_str().unwrap())],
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

    fn enrolled(&self) -> EligibilityStore {
        let mut store = self.store();
        for scope in [REPO_A, REPO_B] {
            store
                .enroll(Checkpoint {
                    scope,
                    epoch: 17,
                    revision: 1,
                })
                .unwrap();
        }
        store
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

// Synthetic prediction: only checks storage isolation, never readiness.
fn observe(store: &mut EligibilityStore, target: Target<'_>) -> Result<History, Unavailable> {
    let mut seen = None;
    store.update(&target, Change::Predict, |snapshot: Snapshot<'_>| {
        assert!(snapshot.host == snapshot.journal);
        seen = Some(snapshot.history);
        Ok(match snapshot.history {
            History::Unseen => History::Predicted,
            prior => prior,
        })
    })?;
    seen.ok_or(Unavailable)
}

fn scope_key(scope: Scope<'_>) -> String {
    serde_json::json!([scope.project, scope.trust_domain, scope.repository]).to_string()
}

#[test]
fn same_branch_and_revisions_keep_separate_history_per_repository() {
    let f = Fixture::new();
    let mut store = f.enrolled();
    assert_eq!(observe(&mut store, TARGET_A).unwrap(), History::Unseen);
    // B has never been seen even though every pin matches A's.
    assert_eq!(observe(&mut store, TARGET_B).unwrap(), History::Unseen);
    assert_eq!(observe(&mut f.store(), TARGET_A).unwrap(), History::Predicted);
    assert_eq!(observe(&mut f.store(), TARGET_B).unwrap(), History::Predicted);
}

#[test]
fn confirmed_failure_in_one_repository_never_latches_the_other() {
    let f = Fixture::new();
    let mut store = f.enrolled();
    assert_eq!(observe(&mut store, TARGET_A).unwrap(), History::Unseen);
    assert_eq!(
        record_failure(&mut store, ConfirmedFailure(TARGET_A)).unwrap(),
        History::Disabled
    );
    // A is latched, including for a later head generation.
    let next_a = Target {
        head_generation: 8,
        ..TARGET_A
    };
    assert_eq!(observe(&mut f.store(), next_a).unwrap(), History::Disabled);
    // B is untouched by A's failure on the identical target key.
    assert_eq!(observe(&mut f.store(), TARGET_B).unwrap(), History::Unseen);
    assert_eq!(observe(&mut f.store(), TARGET_B).unwrap(), History::Predicted);
    assert_eq!(
        record_failure(&mut f.store(), ConfirmedFailure(TARGET_B)).unwrap(),
        History::Disabled
    );
}

#[test]
fn failure_for_one_repository_does_not_clear_or_flip_the_other_prediction() {
    let f = Fixture::new();
    let mut store = f.enrolled();
    assert_eq!(observe(&mut store, TARGET_A).unwrap(), History::Unseen);
    assert_eq!(
        record_failure(&mut store, ConfirmedFailure(TARGET_B)).unwrap(),
        History::Failed
    );
    // A keeps its own prediction; B keeps its own failure, same target key.
    assert_eq!(observe(&mut store, TARGET_A).unwrap(), History::Predicted);
    assert_eq!(observe(&mut store, TARGET_B).unwrap(), History::Failed);
}

#[test]
fn tampered_history_for_one_repository_fails_closed_without_trusting_the_other() {
    let f = Fixture::new();
    let mut store = f.enrolled();
    assert_eq!(observe(&mut store, TARGET_A).unwrap(), History::Unseen);
    // Forge a failure for A in the replaceable journal only. The registry does
    // not seal it, so A is unavailable rather than guessed.
    {
        let journal = Connection::open(f.journal()).unwrap();
        journal
            .execute(
                "INSERT INTO history(scope,target,state) VALUES (?1,'forged','failed')",
                [scope_key(REPO_A)],
            )
            .unwrap();
    }
    assert!(observe(&mut store, TARGET_A).is_err());
    assert!(record_failure(&mut f.store(), ConfirmedFailure(TARGET_A)).is_err());
    // B's rows still verify independently and stay usable.
    assert_eq!(observe(&mut f.store(), TARGET_B).unwrap(), History::Unseen);
}

#[test]
fn repository_must_be_enrolled_explicitly_and_is_not_inherited_from_a_sibling() {
    let f = Fixture::new();
    let mut store = f.store();
    store
        .enroll(Checkpoint {
            scope: REPO_A,
            epoch: 17,
            revision: 1,
        })
        .unwrap();
    // Same project and trust domain are not enough for B to use A's enrollment.
    assert!(observe(&mut store, TARGET_B).is_err());
    assert!(record_failure(&mut store, ConfirmedFailure(TARGET_B)).is_err());
    assert_eq!(observe(&mut store, TARGET_A).unwrap(), History::Unseen);
}
