//! Offline regression for successive observations of one target.
//! Run from the repo root with a writable scratch directory.
//!
//! ```sh
//! rustc --edition=2021 --test scripts/verification/regressions/eligibility_4.rs -o "$scratch/eligibility_4"
//! "$scratch/eligibility_4" --exact rollback_after_shadow_inputs_disappear
//! ```
#![cfg(test)]

#[path = "../../../src-tauri/src/optimization/eligibility.rs"]
mod eligibility;

use eligibility::{Decision::*, *};
use std::collections::BTreeMap;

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

fn actor(id: &'static str, provider: Provider) -> Actor<'static> {
    Actor {
        principal: id,
        account: id,
        thread: id,
        session: id,
        generation: 1,
        provider,
    }
}

#[derive(Clone, Copy)]
struct Observation<'a> {
    live: Current<'a>,
    policy: Option<Policy<'a>>,
    receipts: Option<&'a [Receipt<'a>]>,
    evidence: Evidence<'a>,
    reviews: Reviews<'a>,
    approval: Option<Approval<'a>>,
}

impl Host for Observation<'_> {
    fn current(&self) -> Option<Current<'_>> {
        Some(self.live)
    }
    fn policy(&self) -> Option<Policy<'_>> {
        self.policy
    }
    fn receipts(&self) -> Option<&[Receipt<'_>]> {
        self.receipts
    }
    fn evidence(&self) -> Evidence<'_> {
        self.evidence
    }
    fn reviews(&self) -> Reviews<'_> {
        self.reviews
    }
    fn approval(&self) -> Option<Approval<'_>> {
        self.approval
    }
}

// One enrolled target, with every write acknowledged. Only the evaluator's
// transition computes history. Track writes to catch predictions during fallback.
struct Journal {
    writes: Vec<Change>,
    history: History,
}

impl Storage for Journal {
    fn update<'a>(
        &'a mut self,
        target: &Target<'a>,
        change: Change,
        transition: impl FnOnce(Snapshot<'a>) -> Result<History, Unavailable>,
    ) -> Result<Checkpoint<'a>, Unavailable> {
        assert!(*target == TARGET);
        let mut checkpoint = Checkpoint {
            scope: TARGET.scope,
            epoch: 1,
            revision: 1 + self.writes.len() as u64,
        };
        self.history = transition(Snapshot {
            host: checkpoint,
            journal: checkpoint,
            history: self.history,
        })?;
        self.writes.push(change);
        checkpoint.revision += 1;
        Ok(checkpoint)
    }
}

#[test]
fn rollback_after_shadow_inputs_disappear() {
    let worker = actor("worker", Provider::Codex);
    let binding = Binding {
        target: TARGET,
        aggregate: "sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
    };
    let record = Record {
        binding,
        worker,
        issued_ms: 90,
        valid_until_ms: 200,
    };
    let dependencies = BTreeMap::new();
    let runs = [Attestation {
        check_id: "test",
        executor: "host",
        run_id: "run-1",
        result_binding: "sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd",
        dependencies: &dependencies,
    }];
    let receipts = [Receipt {
        project: TARGET.scope.project,
        trust_domain: TARGET.scope.trust_domain,
        head_generation: TARGET.head_generation,
        plan_binding: TARGET.plan_binding,
        run: runs[0],
        executor_principal: "runner",
        exit_code: 0,
        completed_ms: 80,
        checked_ms: 100,
        valid_until_ms: 200,
    }];
    let passes = [FormalReview {
        record,
        reviewer: actor("reviewer", Provider::Claude),
    }];
    let ready = Observation {
        live: Current {
            target: TARGET,
            worker,
            now_ms: 100,
            ci: Ci::Existing,
            shadow_enabled: true,
        },
        policy: Some(Policy {
            revision: TARGET.policy_revision,
            plan_binding: TARGET.plan_binding,
            required: &["test"],
            minimum_reviews: 1,
            cross_provider: true,
        }),
        receipts: Some(&receipts),
        evidence: Evidence::Ready(binding, &runs),
        reviews: Reviews::Passes(&passes),
        approval: Some(Approval {
            record,
            principal: "owner",
        }),
    };
    let mut journal = Journal {
        writes: Vec::new(),
        history: History::Unseen,
    };
    assert_eq!(evaluate(&ready, &mut journal, None), ShadowReady);
    assert_eq!(journal.history, History::Predicted);

    // Withdraw inputs between snapshots without changing the target or leases.
    let mut view = ready;
    view.receipts = None;
    assert_eq!(
        evaluate(&view, &mut journal, None),
        RequireExistingCi(Reason::Receipts)
    );
    view.evidence = Evidence::RequiresVerification;
    view.reviews = Reviews::Unknown;
    view.approval = None;
    assert_eq!(
        evaluate(&view, &mut journal, None),
        RequireExistingCi(Reason::Evidence)
    );
    view.policy = None;
    assert_eq!(evaluate(&view, &mut journal, None), Blocked(Reason::Policy));

    view.live.shadow_enabled = false;
    assert_eq!(
        evaluate(&view, &mut journal, None),
        RequireExistingCi(Reason::Rollback)
    );
    view.live.ci = Ci::Unavailable;
    assert_eq!(evaluate(&view, &mut journal, None), Blocked(Reason::NoCi));
    assert!(journal.writes == [Change::Predict]);
    assert_eq!(journal.history, History::Predicted);

    // Rollback must still deliver an authoritative contradiction to the
    // original prediction, even with every shadow input missing.
    view.live.ci = Ci::Failed(ConfirmedFailure(TARGET));
    assert_eq!(evaluate(&view, &mut journal, None), Blocked(Reason::Failed));
    assert!(journal.writes == [Change::Predict, Change::ConfirmFailure]);
    assert_eq!(journal.history, History::Disabled);
    assert_eq!(
        evaluate(&ready, &mut journal, None),
        RequireExistingCi(Reason::Disabled)
    );
}
