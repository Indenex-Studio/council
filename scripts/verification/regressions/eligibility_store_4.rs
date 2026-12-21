// Test only. Offline regression for the real eligibility_store: a stale or
// concurrent writer versus newer journal state. Nothing here is registered
// with Council, contacts a network, or supplies approval or policy.
//
// Run with a throwaway crate whose [lib] path is this file and whose
// dev-dependencies match scripts/verification/eligibility-review/Cargo.toml
// (rusqlite bundled, serde_json, sha2, uuid), reusing that Cargo.lock:
//   cargo test --locked --offline -j1 -- --test-threads=1
//
// Existing in-module tests already cover: stale or wrong-epoch reconcile
// right after a lost acknowledgement, rewound or truncated journals, and a
// late failure fencing a prior acknowledgement. This file adds only the
// uncovered cases: a stale writer after a newer commit, a journal that is
// newer than the registry, and real lock contention between writers.
#![cfg(test)]
#![allow(dead_code)]

#[path = "../../../src-tauri/src/optimization/eligibility.rs"]
mod eligibility;
#[path = "../../../src-tauri/src/optimization/eligibility_store.rs"]
mod eligibility_store;

use eligibility::{Change, Checkpoint, History, Scope, Snapshot, Storage, Target, Unavailable};
use eligibility_store::{EligibilityStore, SCHEMA};
use rusqlite::{Connection, OpenFlags};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Barrier};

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

fn cp(epoch: u64, revision: u64) -> Checkpoint<'static> {
    Checkpoint {
        scope: SCOPE,
        epoch,
        revision,
    }
}

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let dir = Path::new("/dev/shm").join(format!("eligibility-stale-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let f = Self(dir);
        let db = Connection::open_with_flags(
            f.registry_path(),
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_URI,
        )
        .unwrap();
        db.execute("ATTACH DATABASE ?1 AS book", [f.journal_uri()])
            .unwrap();
        db.execute_batch(SCHEMA).unwrap();
        f
    }
    fn registry_path(&self) -> PathBuf {
        self.0.join("registry.db")
    }
    fn journal_uri(&self) -> String {
        format!("file:{}?mode=rwc", self.0.join("journal.db").display())
    }
    fn store(&self) -> EligibilityStore {
        EligibilityStore::new(&self.registry_path(), &self.0.join("journal.db")).unwrap()
    }
    fn raw(&self) -> Connection {
        let db = Connection::open(self.registry_path()).unwrap();
        db.execute("ATTACH DATABASE ?1 AS book", [self.journal_uri()])
            .unwrap();
        db
    }
    /// (registry revision, journal revision, registry uncertain flag)
    fn revisions(&self) -> (i64, i64, i64) {
        self.raw()
            .query_row(
                "SELECT r.revision, j.revision, r.uncertain FROM main.registry r, book.journal j",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn predict(s: Snapshot<'_>) -> Result<History, Unavailable> {
    assert!(s.host == s.journal);
    Ok(match s.history {
        History::Unseen => History::Predicted,
        prior => prior,
    })
}

/// Must never run: an unverified read has no business reaching the callback.
fn forbidden(_: Snapshot<'_>) -> Result<History, Unavailable> {
    panic!("transition callback ran on unverified state");
}

#[test]
fn stale_checkpoint_cannot_recover_or_rewind_after_a_newer_commit() {
    let f = Fixture::new();
    let mut a = f.store();
    a.enroll(cp(17, 1)).unwrap();
    let first = a.update(&TARGET, Change::Predict, predict).unwrap();
    assert_eq!(first.revision, 2);
    // A second writer, holding no knowledge of the first, commits newer state.
    let mut b = f.store();
    let second = b.update(&TARGET, Change::Predict, predict).unwrap();
    assert_eq!(second.revision, 3);
    // The first writer's checkpoint is now stale. Recovery with it, or with
    // the enrollment checkpoint, must fail without changing anything.
    for stale in [first, cp(17, 1), cp(18, 3)] {
        assert!(a.reconcile(stale).is_err());
        assert!(b.reconcile(stale).is_err());
    }
    assert!(a.enroll(cp(17, 1)).is_err());
    assert_eq!(f.revisions(), (3, 3, 0));
    // The stale writer's next update advances from the true state, not its own.
    assert_eq!(
        a.update(&TARGET, Change::Predict, predict)
            .unwrap()
            .revision,
        4
    );
    assert_eq!(f.revisions(), (4, 4, 0));
}

#[test]
fn journal_newer_than_registry_is_refused_not_adopted() {
    let f = Fixture::new();
    let mut a = f.store();
    a.enroll(cp(17, 1)).unwrap();
    a.update(&TARGET, Change::Predict, predict).unwrap();
    // Another writer's journal write lands without the registry: the journal
    // is newer than the host checkpoint, and carries a history the registry
    // never sealed.
    f.raw()
        .execute_batch(
            "UPDATE book.journal SET revision=revision+1;
             INSERT INTO book.history VALUES (json_array('one','local','studio/council'),'x','failed');",
        )
        .unwrap();
    let before = f.revisions();
    assert_eq!((before.0 + 1, before.2), (before.1, 0));
    let mut stale = f.store();
    assert!(stale.update(&TARGET, Change::Predict, forbidden).is_err());
    assert!(stale
        .update(&TARGET, Change::ConfirmFailure, forbidden)
        .is_err());
    // Neither checkpoint may be adopted as the other.
    for rev in [before.0 as u64, before.1 as u64] {
        assert!(stale.reconcile(cp(17, rev)).is_err());
    }
    // Refusals must not have advanced or latched either file.
    assert_eq!(f.revisions(), before);
    // Restoring agreement restores service: failure is by verification alone.
    f.raw()
        .execute_batch(
            "UPDATE book.journal SET revision=revision-1; DELETE FROM book.history WHERE target='x';",
        )
        .unwrap();
    assert_eq!(
        stale
            .update(&TARGET, Change::Predict, predict)
            .unwrap()
            .revision,
        3
    );
}

#[test]
fn journal_epoch_or_disable_latch_ahead_of_registry_blocks_all_writers() {
    let f = Fixture::new();
    let mut a = f.store();
    a.enroll(cp(17, 1)).unwrap();
    let raw = f.raw();
    raw.execute("UPDATE book.journal SET disabled=1", [])
        .unwrap();
    assert!(a.update(&TARGET, Change::Predict, forbidden).is_err());
    raw.execute("UPDATE book.journal SET disabled=0, epoch=epoch+1", [])
        .unwrap();
    assert!(a.update(&TARGET, Change::Predict, forbidden).is_err());
    assert!(a.reconcile(cp(18, 1)).is_err());
    assert!(a.reconcile(cp(17, 1)).is_err());
    raw.execute("UPDATE book.journal SET epoch=epoch-1", [])
        .unwrap();
    assert_eq!(f.revisions(), (1, 1, 0));
    assert_eq!(
        a.update(&TARGET, Change::Predict, predict)
            .unwrap()
            .revision,
        2
    );
}

#[test]
fn writer_blocked_by_a_held_lock_fails_closed_and_does_not_double_advance() {
    let f = Fixture::new();
    let mut a = f.store();
    a.enroll(cp(17, 1)).unwrap();
    let holder = f.raw();
    holder.execute_batch("BEGIN IMMEDIATE").unwrap();
    // Blocked writers time out as Err; the callback never runs and a blocked
    // ConfirmFailure cannot be mistaken for a delivered one.
    assert!(a.update(&TARGET, Change::Predict, forbidden).is_err());
    assert!(a
        .update(&TARGET, Change::ConfirmFailure, forbidden)
        .is_err());
    assert!(a.reconcile(cp(17, 1)).is_err());
    holder.execute_batch("ROLLBACK").unwrap();
    drop(holder);
    assert_eq!(f.revisions(), (1, 1, 0));
    assert_eq!(
        f.raw()
            .query_row("SELECT count(*) FROM main.pending", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert_eq!(
        a.update(&TARGET, Change::Predict, predict)
            .unwrap()
            .revision,
        2
    );
}

#[test]
fn concurrent_writers_never_share_a_revision_or_leave_files_diverged() {
    const WRITERS: usize = 4;
    const ROUNDS: usize = 6;
    let f = Fixture::new();
    f.store().enroll(cp(17, 1)).unwrap();
    let barrier = Arc::new(Barrier::new(WRITERS));
    let mut handles = Vec::new();
    for _ in 0..WRITERS {
        let mut store = f.store();
        let barrier = Arc::clone(&barrier);
        handles.push(std::thread::spawn(move || {
            barrier.wait();
            let mut got = Vec::new();
            for _ in 0..ROUNDS {
                if let Ok(c) = store.update(&TARGET, Change::Predict, predict) {
                    got.push(c.revision);
                }
            }
            got
        }));
    }
    let mut seen = BTreeSet::new();
    let mut total = 0;
    for h in handles {
        for r in h.join().unwrap() {
            total += 1;
            // Each committed revision belongs to exactly one writer.
            assert!(seen.insert(r), "revision {r} granted twice");
        }
    }
    let (registry, journal, _uncertain) = f.revisions();
    // The files agree, and no acknowledged revision exceeds what is durable.
    assert_eq!(registry, journal);
    assert!(seen.iter().all(|r| (*r as i64) <= registry));
    assert!(total <= WRITERS * ROUNDS);
    // A late writer sees only true state: it either advances beyond everything
    // acknowledged, or fails closed because a lost acknowledgement is unresolved.
    if let Ok(c) = f.store().update(&TARGET, Change::Predict, predict) {
        assert!(seen.iter().all(|r| *r < c.revision));
    }
}
