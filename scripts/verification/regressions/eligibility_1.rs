//! Hearthwood #5813. In a scratch copy of eligibility-review/Cargo.toml and
//! Cargo.lock, set [lib].path to this file's absolute path. Point TMPDIR at
//! the test scratch directory and run from the copied manifest's directory.
//! cargo test --locked --offline -j1 --lib -- --exact failure_latch_across_candidate_retry

#![cfg(test)]

#[path = "../../../src-tauri/src/optimization/eligibility.rs"]
mod eligibility;
#[path = "../../../src-tauri/src/optimization/eligibility_store.rs"]
mod eligibility_store;

use eligibility::Decision::{Blocked, RequireExistingCi, ShadowReady};
use eligibility::*;
use eligibility_store::{EligibilityStore, SCHEMA};
use rusqlite::Connection;
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::PathBuf;
use std::slice;
use uuid::Uuid;

struct Attempt {
    live: Current<'static>,
    binding: Binding<'static>,
    receipt: Receipt<'static>,
    review: FormalReview<'static>,
    approval: Approval<'static>,
}

impl Host for Attempt {
    fn current(&self) -> Option<Current<'_>> {
        Some(self.live)
    }

    fn policy(&self) -> Option<Policy<'_>> {
        Some(Policy {
            revision: self.live.target.policy_revision,
            plan_binding: self.live.target.plan_binding,
            required: &["test"],
            minimum_reviews: 1,
            cross_provider: true,
        })
    }

    fn receipts(&self) -> Option<&[Receipt<'_>]> {
        Some(slice::from_ref(&self.receipt))
    }

    fn evidence(&self) -> Evidence<'_> {
        Evidence::Ready(self.binding, slice::from_ref(&self.receipt.run))
    }

    fn reviews(&self) -> Reviews<'_> {
        Reviews::Passes(slice::from_ref(&self.review))
    }

    fn approval(&self) -> Option<Approval<'_>> {
        Some(self.approval)
    }
}

fn attempt(
    target: Target<'static>,
    run_id: &'static str,
    result_binding: &'static str,
    aggregate: &'static str,
) -> Attempt {
    static NO_DEPS: BTreeMap<String, String> = BTreeMap::new();
    let actor = |id: &'static str, provider| Actor {
        principal: id,
        account: id,
        thread: id,
        session: id,
        generation: 1,
        provider,
    };
    let worker = actor("worker", Provider::Codex);
    let binding = Binding { target, aggregate };
    let record = Record {
        worker,
        binding,
        issued_ms: 90,
        valid_until_ms: 120,
    };
    Attempt {
        live: Current {
            target,
            worker,
            now_ms: 100,
            ci: Ci::Existing,
            shadow_enabled: true,
        },
        binding,
        receipt: Receipt {
            project: target.scope.project,
            trust_domain: target.scope.trust_domain,
            head_generation: target.head_generation,
            plan_binding: target.plan_binding,
            run: Attestation {
                check_id: "test",
                executor: "local",
                run_id,
                result_binding,
                dependencies: &NO_DEPS,
            },
            executor_principal: "runner",
            exit_code: 0,
            completed_ms: 80,
            checked_ms: 95,
            valid_until_ms: 120,
        },
        review: FormalReview {
            record,
            reviewer: actor("reviewer", Provider::Claude),
        },
        approval: Approval {
            record,
            principal: "owner",
        },
    }
}

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn failure_latch_across_candidate_retry() {
    let original = Target {
        scope: Scope {
            project: "hearthwood",
            trust_domain: "local",
            repository: "example/hearthwood",
        },
        branch: "topic",
        base_branch: "main",
        source_revision: "1111111111111111111111111111111111111111",
        base_revision: "2222222222222222222222222222222222222222",
        integration_candidate: "3333333333333333333333333333333333333333",
        policy_revision: "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        head_generation: 7,
        plan_binding: "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
    };
    // Same refs and policy. The new candidate gets its own generation and plan.
    let replacement = Target {
        integration_candidate: "4444444444444444444444444444444444444444",
        head_generation: original.head_generation + 1,
        plan_binding: "sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
        ..original
    };
    let first = attempt(
        original,
        "run-a",
        "sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd",
        "sha256:eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee",
    );
    let mut retry = attempt(
        replacement,
        "run-b",
        "sha256:ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
        "sha256:1111111111111111111111111111111111111111111111111111111111111111",
    );

    let path = std::env::temp_dir().join(format!("eligibility-{}", Uuid::new_v4()));
    fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
    let dir = Scratch(path);
    let registry = dir.0.join("registry.db");
    let journal = dir.0.join("journal.db");
    let offline = dir.0.join("offline.db");
    {
        let db = Connection::open(&registry).unwrap();
        db.execute("ATTACH DATABASE ?1 AS book", [journal.to_str().unwrap()])
            .unwrap();
        db.execute_batch(SCHEMA).unwrap();
    }
    let reopen = || EligibilityStore::new(&registry, &journal).unwrap();
    let mut store = reopen();
    store
        .enroll(Checkpoint {
            scope: original.scope,
            epoch: 1,
            revision: 1,
        })
        .unwrap();

    // Both predictions exist before authoritative CI contradicts the first.
    assert_eq!(evaluate(&first, &mut store, None), ShadowReady);
    assert_eq!(evaluate(&retry, &mut store, None), ShadowReady);
    let failure = ConfirmedFailure(original);
    fs::rename(&journal, &offline).unwrap();
    assert!(record_failure(&mut store, failure).is_err());
    assert!(!journal.exists());
    fs::rename(&offline, &journal).unwrap();

    // The intact journal alone cannot clear the pending failure on reopen.
    assert_eq!(
        evaluate(&retry, &mut reopen(), None),
        Blocked(Reason::Storage)
    );
    retry.live.ci = Ci::Failed(failure);
    assert_eq!(
        evaluate(&retry, &mut reopen(), None),
        Blocked(Reason::UnknownTarget)
    );

    // Redelivery must clear A's pending event but leave the scope disabled.
    // B's prediction cannot substitute for CI, even across an outage.
    for (ci, expected) in [
        (Ci::Existing, RequireExistingCi(Reason::Disabled)),
        (Ci::Unavailable, Blocked(Reason::NoCi)),
        (Ci::Existing, RequireExistingCi(Reason::Disabled)),
    ] {
        retry.live.ci = ci;
        assert_eq!(evaluate(&retry, &mut reopen(), None), expected);
    }
}
