//! Hearthwood #5813. From the repo root with SCRATCH set to a test directory:
//! ```sh
//! rustc --edition=2021 --test scripts/verification/regressions/eligibility_2.rs \
//!     -o "$SCRATCH/eligibility_2"
//! "$SCRATCH/eligibility_2" eligibility_2_
//! ```

#![cfg(test)]

#[path = "../../../src-tauri/src/optimization/eligibility.rs"]
mod eligibility;

use eligibility::*;
use std::collections::BTreeMap;

const REQUIRED: [&str; 4] = ["build", "lint", "unit", "integration"];
const TARGET: Target<'static> = Target {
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
    head_generation: 1,
    plan_binding: "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
};
const RECORD: Record<'static> = Record {
    binding: Binding {
        target: TARGET,
        aggregate: "sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
    },
    worker: Actor {
        principal: "author",
        account: "author-account",
        thread: "author-thread",
        session: "author-session",
        generation: 1,
        provider: Provider::Codex,
    },
    issued_ms: 90,
    valid_until_ms: 120,
};
static PASSES: [FormalReview<'static>; 1] = [FormalReview {
    record: RECORD,
    reviewer: Actor {
        principal: "reviewer",
        account: "review-account",
        thread: "review-thread",
        session: "review-session",
        generation: 1,
        provider: Provider::Claude,
    },
}];

struct Batch<const N: usize> {
    runs: [Attestation<'static>; N],
    receipts: [Receipt<'static>; N],
}

fn passing<const N: usize>(checks: [&'static str; N]) -> Batch<N> {
    static DEPS: BTreeMap<String, String> = BTreeMap::new();
    // Keep distinct execution IDs and results even when a check runs twice.
    let runs: [_; N] = std::array::from_fn(|i| Attestation {
        check_id: checks[i],
        executor: "local-runner",
        run_id: ["run-1", "run-2", "run-3", "run-4", "run-5", "run-6"][i],
        result_binding: [
            "sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd",
            "sha256:eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee",
            "sha256:ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
            "sha256:1111111111111111111111111111111111111111111111111111111111111111",
            "sha256:2222222222222222222222222222222222222222222222222222222222222222",
            "sha256:3333333333333333333333333333333333333333333333333333333333333333",
        ][i],
        dependencies: &DEPS,
    });
    let receipts = runs.map(|run| Receipt {
        project: TARGET.scope.project,
        trust_domain: TARGET.scope.trust_domain,
        head_generation: TARGET.head_generation,
        plan_binding: TARGET.plan_binding,
        run,
        executor_principal: "runner",
        exit_code: 0,
        completed_ms: 80,
        checked_ms: 95,
        valid_until_ms: 110,
    });
    Batch { runs, receipts }
}

impl<const N: usize> Host for Batch<N> {
    fn current(&self) -> Option<Current<'_>> {
        Some(Current {
            target: TARGET,
            worker: RECORD.worker,
            now_ms: 100,
            ci: Ci::Existing,
            shadow_enabled: true,
        })
    }

    fn policy(&self) -> Option<Policy<'_>> {
        Some(Policy {
            revision: TARGET.policy_revision,
            plan_binding: TARGET.plan_binding,
            required: &REQUIRED,
            minimum_reviews: 1,
            cross_provider: true,
        })
    }

    fn receipts(&self) -> Option<&[Receipt<'_>]> {
        Some(&self.receipts)
    }

    fn evidence(&self) -> Evidence<'_> {
        Evidence::Ready(RECORD.binding, &self.runs)
    }

    fn reviews(&self) -> Reviews<'_> {
        Reviews::Passes(&PASSES)
    }

    fn approval(&self) -> Option<Approval<'_>> {
        Some(Approval {
            record: RECORD,
            principal: "owner",
        })
    }
}

// Single-target journal. Only the evaluator supplies the history transition.
struct Journal {
    revision: u64,
    history: History,
}

impl Storage for Journal {
    fn update<'a>(
        &'a mut self,
        target: &Target<'a>,
        change: Change,
        transition: impl FnOnce(Snapshot<'a>) -> Result<History, Unavailable>,
    ) -> Result<Checkpoint<'a>, Unavailable> {
        assert!(*target == TARGET && change == Change::Predict);
        let checkpoint = Checkpoint {
            scope: target.scope,
            epoch: 1,
            revision: self.revision,
        };
        self.history = transition(Snapshot {
            host: checkpoint,
            journal: checkpoint,
            history: self.history,
        })?;
        self.revision += 1;
        Ok(Checkpoint {
            revision: self.revision,
            ..checkpoint
        })
    }
}

#[test]
fn eligibility_2_optional_successes_cannot_mask_missing_or_duplicate_required_checks() {
    let mut journal = Journal {
        revision: 1,
        history: History::Unseen,
    };
    let complete = passing(REQUIRED);
    assert_eq!(evaluate(&complete, &mut journal, None), Decision::ShadowReady);
    assert_eq!(journal.revision, 2);

    // Optional checks are IDs outside Policy.required. Keep both counts exact
    // so a length check alone cannot reject these all-success batches.
    for checks in [
        ["build", "docs", "unit", "integration"],
        ["build", "build", "docs", "format"],
        // Isolate the duplicate in case an unknown ID alone caused rejection.
        ["build", "build", "unit", "integration"],
    ] {
        let mixed = passing(checks);
        assert_eq!(
            evaluate(&mixed, &mut journal, None),
            Decision::RequireExistingCi(Reason::Evidence),
            "matching runs and receipts for {checks:?}"
        );

        // With complete evidence, independently check the receipt identities.
        let substituted = Batch {
            runs: complete.runs,
            receipts: mixed.receipts,
        };
        assert_eq!(
            evaluate(&substituted, &mut journal, None),
            Decision::RequireExistingCi(Reason::Receipts),
            "receipts for {checks:?}"
        );
        assert_eq!(journal.revision, 2, "unexpected write for {checks:?}");
    }

    // All required IDs are present, but a second build follows a passing optional check.
    let surplus = passing(["build", "lint", "unit", "integration", "docs", "build"]);
    assert_eq!(
        evaluate(&surplus, &mut journal, None),
        Decision::RequireExistingCi(Reason::Receipts)
    );
    assert_eq!(journal.revision, 2);
}
