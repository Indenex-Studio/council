// Offline regression: logical clock rollback and lost generation checkpoint.
// Test only. Imports the real eligibility modules by path; registers nothing
// with Council and contacts no service. Build it as the root of a throwaway
// crate (rusqlite =0.37.0 bundled, uuid v4) with its lockfile from
// scripts/verification/eligibility-review. Uses only the public store API plus
// raw SQLite edits to simulate lost acknowledgement and file rollback.
#![cfg(test)]
#![allow(dead_code)]

#[path = "../../../src-tauri/src/optimization/eligibility.rs"]
mod eligibility;
#[path = "../../../src-tauri/src/optimization/eligibility_store.rs"]
mod eligibility_store;

use eligibility::{
    record_failure, Change, Checkpoint, ConfirmedFailure, History, Scope, Snapshot, Target,
    Unavailable,
};
use eligibility_store::{EligibilityStore, SCHEMA};
use rusqlite::Connection;
use std::fs;
use std::path::PathBuf;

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
    head_generation: 8,
    plan_binding: "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
};

fn checkpoint(epoch: u64, revision: u64) -> Checkpoint<'static> {
    Checkpoint {
        scope: SCOPE,
        epoch,
        revision,
    }
}

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("eligibility-clock-{}", uuid::Uuid::new_v4()));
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
    fn raw(&self, sql: &str) {
        Connection::open(self.registry())
            .unwrap()
            .execute_batch(sql)
            .unwrap();
    }
    /// Make only the final registry acknowledgement fail, as a lost response would.
    fn lose_acknowledgements(&self) {
        self.raw(
            "CREATE TRIGGER lose_ack BEFORE UPDATE ON registry
             WHEN OLD.uncertain=1 AND NEW.uncertain=0
             BEGIN SELECT RAISE(ABORT,'lost'); END;",
        );
    }
    fn restore_acknowledgements(&self) {
        self.raw("DROP TRIGGER lose_ack");
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn predict(snapshot: Snapshot<'_>) -> Result<History, Unavailable> {
    if snapshot.host != snapshot.journal {
        return Err(Unavailable);
    }
    Ok(match snapshot.history {
        History::Unseen => History::Predicted,
        prior => prior,
    })
}

/// Prior history for a target, or Err when storage withholds a decision.
fn observe(store: &mut EligibilityStore, target: Target<'_>) -> Result<History, Unavailable> {
    let mut seen = None;
    store.update(&target, Change::Predict, |snapshot| {
        seen = Some(snapshot.history);
        predict(snapshot)
    })?;
    seen.ok_or(Unavailable)
}

fn enrolled() -> (Fixture, EligibilityStore) {
    let f = Fixture::new();
    let mut store = f.store();
    store.enroll(checkpoint(17, 1)).unwrap();
    (f, store)
}

#[test]
fn registry_rewound_below_journal_fences_every_path() {
    let (f, mut store) = enrolled();
    let old = f.0.join("registry.old");
    fs::copy(f.registry(), &old).unwrap(); // registry at revision 1
    assert_eq!(observe(&mut store, TARGET).unwrap(), History::Unseen);
    assert_eq!(observe(&mut store, TARGET).unwrap(), History::Predicted);
    let current = fs::read(f.registry()).unwrap(); // revision 3, journal also 3
    fs::copy(&old, f.registry()).unwrap(); // roll the protected clock back

    let other = Target {
        head_generation: 9,
        ..TARGET
    };
    let mut rewound = f.store();
    assert!(observe(&mut rewound, TARGET).is_err());
    assert!(observe(&mut rewound, other).is_err());
    assert!(record_failure(&mut rewound, ConfirmedFailure(TARGET)).is_err());
    // No claimed checkpoint (old, current or invented) may re-bless the pair,
    // and a rewound registry cannot be re-enrolled over surviving history.
    for claim in [
        checkpoint(17, 1),
        checkpoint(17, 2),
        checkpoint(17, 3),
        checkpoint(18, 3),
    ] {
        assert!(rewound.reconcile(claim).is_err());
    }
    assert!(rewound.enroll(checkpoint(17, 1)).is_err());
    assert!(rewound.enroll(checkpoint(99, 1)).is_err());
    assert!(observe(&mut f.store(), TARGET).is_err());

    // Only restoring the genuine registry resumes, with history intact.
    fs::write(f.registry(), current).unwrap();
    assert_eq!(observe(&mut f.store(), TARGET).unwrap(), History::Predicted);
}

#[test]
fn journal_rewound_below_registry_never_recreates_unseen() {
    let (f, mut store) = enrolled();
    let old = f.0.join("journal.old");
    fs::copy(f.journal(), &old).unwrap(); // empty history at revision 1
    assert_eq!(observe(&mut store, TARGET).unwrap(), History::Unseen);
    fs::copy(&old, f.journal()).unwrap();
    let mut rewound = f.store();
    // The registry still seals the prediction, so the stale journal must not
    // present the target as unseen, for it or any later generation.
    assert!(observe(&mut rewound, TARGET).is_err());
    let next = Target {
        head_generation: 9,
        ..TARGET
    };
    assert!(observe(&mut rewound, next).is_err());
    assert!(rewound.reconcile(checkpoint(17, 2)).is_err());
}

#[test]
fn lost_acknowledgement_needs_the_exact_checkpoint_and_never_rolls_back() {
    let (f, mut store) = enrolled();
    f.lose_acknowledgements();
    assert!(observe(&mut store, TARGET).is_err()); // committed at (17, 2), ack lost
    f.restore_acknowledgements();

    let mut reopened = f.store();
    // Uncertain: no prediction, no failure, no re-enrollment.
    assert!(observe(&mut reopened, TARGET).is_err());
    assert!(record_failure(&mut reopened, ConfirmedFailure(TARGET)).is_err());
    assert!(reopened.enroll(checkpoint(17, 1)).is_err());
    // Stale, future, foreign-epoch and zero claims are refused and change nothing.
    for claim in [
        checkpoint(17, 1),
        checkpoint(17, 3),
        checkpoint(18, 2),
        checkpoint(0, 0),
    ] {
        assert!(reopened.reconcile(claim).is_err());
    }
    assert!(observe(&mut reopened, TARGET).is_err());
    reopened.reconcile(checkpoint(17, 2)).unwrap();
    assert!(reopened.reconcile(checkpoint(17, 2)).is_err()); // not replayable
                                                             // The clock moves forward from the committed value; the lost write persists.
    let ack = reopened.update(&TARGET, Change::Predict, predict).unwrap();
    assert_eq!((ack.epoch, ack.revision), (17, 3));
    assert_eq!(observe(&mut f.store(), TARGET).unwrap(), History::Predicted);
}

#[test]
fn lost_failure_checkpoint_stays_disabled_across_generations() {
    let (f, mut store) = enrolled();
    assert_eq!(observe(&mut store, TARGET).unwrap(), History::Unseen);
    f.lose_acknowledgements();
    // Failure for a predicted target commits the scope latch, but the
    // delivery acknowledgement (checkpoint (17, 3)) is lost.
    assert!(record_failure(&mut store, ConfirmedFailure(TARGET)).is_err());
    f.restore_acknowledgements();

    let older = Target {
        head_generation: 7,
        ..TARGET
    };
    let newer = Target {
        head_generation: 9,
        ..TARGET
    };
    let mut reopened = f.store();
    for target in [TARGET, older, newer] {
        assert!(observe(&mut reopened, target).is_err());
    }
    // Reconciliation clears uncertainty only; the failure stays queued.
    reopened.reconcile(checkpoint(17, 3)).unwrap();
    for target in [TARGET, older, newer] {
        assert!(observe(&mut reopened, target).is_err());
    }
    assert_eq!(
        record_failure(&mut reopened, ConfirmedFailure(TARGET)).unwrap(),
        History::Disabled
    );
    // The latch covers a rewound generation as well as a later one.
    for target in [older, newer, TARGET] {
        assert_eq!(observe(&mut f.store(), target).unwrap(), History::Disabled);
    }
}
