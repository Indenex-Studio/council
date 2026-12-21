//! Hearthwood #5813. Run from the repository root with $scratch set to a private test directory.
//! ```sh
//! rustc --edition=2021 --test scripts/verification/regressions/eligibility_5.rs -o "$scratch/eligibility_5"
//! "$scratch/eligibility_5" --exact protected_policy_changes_on_the_same_revision
//! ```

#![cfg(test)]

#[path = "../../../src-tauri/src/optimization/eligibility.rs"]
mod eligibility;

use eligibility::{Decision::*, *};
use std::{collections::BTreeMap, slice};

const WORKER: Actor<'static> = Actor {
    principal: "author",
    account: "author-account",
    thread: "worker",
    session: "author-session",
    generation: 1,
    provider: Provider::Codex,
};

struct Observation {
    target: Target<'static>,
    policy: Option<Policy<'static>>,
    binding: Binding<'static>,
    receipt: Receipt<'static>,
    review: FormalReview<'static>,
    approval: Approval<'static>,
}

impl Host for Observation {
    fn current(&self) -> Option<Current<'_>> {
        Some(Current {
            target: self.target,
            worker: WORKER,
            now_ms: 50,
            ci: Ci::Existing,
            shadow_enabled: true,
        })
    }

    fn policy(&self) -> Option<Policy<'_>> {
        self.policy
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

fn observation(policy: Policy<'static>) -> Observation {
    static DEPS: BTreeMap<String, String> = BTreeMap::new();
    let target = Target {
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
        head_generation: 1,
        policy_revision: policy.revision,
        plan_binding: policy.plan_binding,
    };
    let binding = Binding {
        target,
        aggregate: "sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
    };
    let record = Record {
        binding,
        worker: WORKER,
        issued_ms: 30,
        valid_until_ms: 100,
    };
    Observation {
        target,
        policy: Some(policy),
        binding,
        receipt: Receipt {
            project: target.scope.project,
            trust_domain: target.scope.trust_domain,
            head_generation: target.head_generation,
            plan_binding: target.plan_binding,
            run: Attestation {
                check_id: "test",
                executor: "host",
                run_id: "run-1",
                result_binding:
                    "sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd",
                dependencies: &DEPS,
            },
            executor_principal: "runner",
            exit_code: 0,
            completed_ms: 10,
            checked_ms: 20,
            valid_until_ms: 100,
        },
        review: FormalReview {
            record,
            reviewer: Actor {
                principal: "reviewer",
                account: "review-account",
                thread: "review",
                session: "review-session",
                generation: 1,
                provider: WORKER.provider,
            },
        },
        approval: Approval {
            record,
            principal: "owner",
        },
    }
}

// Only the two successful controls may write, each for a previously unseen target.
#[derive(Default)]
struct Predictions(Vec<String>);

impl Storage for Predictions {
    fn update<'a>(
        &'a mut self,
        target: &Target<'a>,
        change: Change,
        transition: impl FnOnce(Snapshot<'a>) -> Result<History, Unavailable>,
    ) -> Result<Checkpoint<'a>, Unavailable> {
        assert!(change == Change::Predict);
        assert!(!self.0.iter().any(|p| p == target.policy_revision));
        let host = Checkpoint {
            scope: target.scope,
            epoch: 1,
            revision: self.0.len() as u64 + 1,
        };
        let history = transition(Snapshot {
            host,
            journal: host,
            history: History::Unseen,
        })?;
        assert_eq!(history, History::Predicted);
        self.0.push(target.policy_revision.to_owned());
        Ok(Checkpoint {
            revision: host.revision + 1,
            ..host
        })
    }
}

#[test]
fn protected_policy_changes_on_the_same_revision() {
    let original = Policy {
        revision: "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        plan_binding: "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        required: &["test"],
        minimum_reviews: 1,
        cross_provider: false,
    };
    let stricter = Policy {
        revision: "sha256:eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee",
        cross_provider: true,
        ..original
    };
    let mut log = Predictions::default();
    let mut before = observation(original);
    let proposal = Proposal {
        target: before.target,
        id: WORKER.thread,
        expected_sha: before.target.source_revision,
        passed: true,
    };
    assert_eq!(evaluate(&before, &mut log, Some(proposal)), ShadowReady);

    // A prior prediction cannot stand in for a protected read during rotation.
    before.policy = None;
    assert_eq!(
        evaluate(&before, &mut log, Some(proposal)),
        Blocked(Reason::Policy)
    );
    before.policy = Some(stricter);
    assert_eq!(
        evaluate(&before, &mut log, Some(proposal)),
        Blocked(Reason::Policy)
    );

    // Only the policy pin moves. The old evidence still matches every code pin.
    before.target.policy_revision = stricter.revision;
    let current = Proposal {
        target: before.target,
        ..proposal
    };
    assert_eq!(
        evaluate(&before, &mut log, Some(current)),
        RequireExistingCi(Reason::Evidence)
    );

    // Even a fresh vote from the same provider no longer satisfies the policy.
    let mut after = observation(stricter);
    assert_eq!(
        evaluate(&after, &mut log, Some(current)),
        RequireExistingCi(Reason::Review)
    );

    // With a compliant review, only the old proposal's policy pin is stale.
    after.review.reviewer.provider = Provider::Claude;
    assert_eq!(
        evaluate(&after, &mut log, Some(proposal)),
        RequireExistingCi(Reason::Proposal)
    );
    assert_eq!(log.0, [original.revision]);
    assert_eq!(evaluate(&after, &mut log, Some(current)), ShadowReady);
    assert_eq!(log.0, [original.revision, stricter.revision]);
}
