//! Offline from the repository root with a writable scratch directory:
//! ```sh
//! scratch=/run/media/system/NVME2TB/WAR/council-test
//! rustc --edition=2021 --test scripts/verification/regressions/eligibility_3.rs -o "$scratch/eligibility_3"
//! "$scratch/eligibility_3" eligibility_3_
//! ```

#![cfg(test)]

#[allow(dead_code)]
#[path = "../../../src-tauri/src/optimization/eligibility.rs"]
mod eligibility;

use eligibility::*;
use std::collections::BTreeMap;
use std::slice;

const TARGET: Target<'static> = Target {
    scope: Scope {
        project: "clock-test",
        trust_domain: "local",
        repository: "example/project",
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
const WORKER: Actor<'static> = Actor {
    principal: "author",
    account: "author-account",
    thread: "worker",
    session: "worker-session",
    generation: 1,
    provider: Provider::Codex,
};
const BINDING: Binding<'static> = Binding {
    target: TARGET,
    aggregate: "sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
};
static DEPS: BTreeMap<String, String> = BTreeMap::new();
static RUN: Attestation<'static> = Attestation {
    check_id: "lint",
    executor: "local",
    run_id: "lint-1",
    result_binding: "sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd",
    dependencies: &DEPS,
};

const CHECKED: u64 = 90;
const EXPIRY: u64 = 100;
const LATER: u64 = 120;

struct Observation {
    now_ms: Option<u64>,
    receipt: Receipt<'static>,
    review: FormalReview<'static>,
    approval: Approval<'static>,
}

fn fixture(receipt_until: u64, review_until: u64, approval_until: u64) -> Observation {
    let record = Record {
        binding: BINDING,
        worker: WORKER,
        issued_ms: 80,
        valid_until_ms: review_until,
    };
    Observation {
        now_ms: Some(EXPIRY - 1),
        receipt: Receipt {
            project: TARGET.scope.project,
            trust_domain: TARGET.scope.trust_domain,
            head_generation: TARGET.head_generation,
            plan_binding: TARGET.plan_binding,
            run: RUN,
            executor_principal: "runner",
            exit_code: 0,
            completed_ms: 70,
            checked_ms: CHECKED,
            valid_until_ms: receipt_until,
        },
        review: FormalReview {
            record,
            reviewer: Actor {
                principal: "reader",
                account: "reader-account",
                thread: "review",
                session: "review-session",
                generation: 1,
                provider: Provider::Claude,
            },
        },
        approval: Approval {
            record: Record {
                valid_until_ms: approval_until,
                ..record
            },
            principal: "owner",
        },
    }
}

impl Host for Observation {
    fn current(&self) -> Option<Current<'_>> {
        Some(Current {
            target: TARGET,
            worker: WORKER,
            // The host cannot supply a current snapshot without reliable time.
            now_ms: self.now_ms?,
            ci: Ci::Existing,
            shadow_enabled: true,
        })
    }

    fn policy(&self) -> Option<Policy<'_>> {
        Some(Policy {
            revision: TARGET.policy_revision,
            plan_binding: TARGET.plan_binding,
            required: &["lint"],
            minimum_reviews: 1,
            cross_provider: true,
        })
    }

    fn receipts(&self) -> Option<&[Receipt<'_>]> {
        Some(slice::from_ref(&self.receipt))
    }

    fn evidence(&self) -> Evidence<'_> {
        Evidence::Ready(BINDING, slice::from_ref(&RUN))
    }

    fn reviews(&self) -> Reviews<'_> {
        Reviews::Passes(slice::from_ref(&self.review))
    }

    fn approval(&self) -> Option<Approval<'_>> {
        Some(self.approval)
    }
}

// Single-target storage. Only the initial, fresh observation may write.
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
        let host = Checkpoint {
            scope: target.scope,
            epoch: 1,
            revision: self.revision,
        };
        self.history = transition(Snapshot {
            host,
            journal: host,
            history: self.history,
        })?;
        self.revision += 1;
        Ok(Checkpoint {
            revision: self.revision,
            ..host
        })
    }
}

fn predict_once(host: &Observation) -> Journal {
    let mut journal = Journal {
        revision: 1,
        history: History::Unseen,
    };
    assert_eq!(evaluate(host, &mut journal, None), Decision::ShadowReady);
    assert_eq!(journal.history, History::Predicted);
    assert_eq!(journal.revision, 2);
    journal
}

#[test]
fn eligibility_3_unchanged_evidence_expires_at_the_first_deadline() {
    for (mut host, reason) in [
        (fixture(EXPIRY, LATER, LATER), Reason::Receipts),
        (fixture(LATER, EXPIRY, LATER), Reason::Review),
        (fixture(LATER, LATER, EXPIRY), Reason::Approval),
    ] {
        let mut journal = predict_once(&host);
        for now in [EXPIRY, EXPIRY + 1] {
            host.now_ms = Some(now);
            assert_eq!(
                evaluate(&host, &mut journal, None),
                Decision::RequireExistingCi(reason),
                "{reason:?} at {now} ms"
            );
            assert_eq!(journal.revision, 2);
        }
    }
}

#[test]
fn eligibility_3_uncertain_clock_cannot_reuse_a_prediction() {
    let mut host = fixture(EXPIRY, LATER, LATER);
    host.now_ms = Some(CHECKED);
    let mut journal = predict_once(&host);

    // The review and approval remain present even when the clock is lost.
    host.now_ms = None;
    assert_eq!(
        evaluate(&host, &mut journal, None),
        Decision::Blocked(Reason::UnknownTarget)
    );

    // The receipt check now lies in the future, but neither record does.
    host.now_ms = Some(CHECKED - 1);
    assert_eq!(
        evaluate(&host, &mut journal, None),
        Decision::RequireExistingCi(Reason::Receipts)
    );
    assert_eq!(journal.revision, 2);
}
