//! Shadow-only T216 -> T225 adapter. Compile as a sibling of the unmodified
//! cloud_review.rs at c0110adb78f91c03802d4dcd7e27e3bae02203df and
//! eligibility.rs at 1ef457e53618244563b11cb239f9a64f2848966b.
//! The isolated Rust 2021 test crate needs T216's sha2, uuid (v4) and
//! rusqlite dependencies. Filter tests to cloud_review_bridge::tests.
//!
//! Hold the coordinator's registry lock throughout evaluate, after all external
//! waits. Use the exclusive ReviewHost for this worker and the independent T225
//! Storage for its scope. Never recreate a lost journal. Reconcile uncertain
//! writes, redeliver Stops and retire changed heads before admitting work.
//! On rollback, stop forwarding proposals and retain both journals. Continue
//! delivery of authenticated failures to T225. The host must revoke on loss of
//! tracking even when the current scope is unavailable to this bridge.

use super::{cloud_review as review, eligibility as gate};
use gate::{Decision, Reason};

/// Protected, synchronous host reads. Neither source may be derived from the
/// callback, the requested handoff, worker text or a previous shadow decision.
pub trait Registry: gate::Host {
    /// Latest unrevoked registration, including its original nonce. Verify T216
    /// journal continuity independently. Missing history, an uncertain write,
    /// Stop or supersession (even a failed replacement) must return None.
    /// Keep this independent registration readable through the consume callback.
    /// T216 alone checks and consumes the nonce in its private journal.
    fn registered(&self) -> Option<&review::Handoff>;

    /// Rebuild both runs, effective review policy, refs, plan and complete
    /// verified artifact manifest from live state. Require the actual branch
    /// reservation and independent, currently eligible read-only reviewer.
    fn assignment(&self) -> Option<&review::Assignment>;
}

// Compare a projection of the registered target, never relabel an old review
// with a freshly observed head or plan. UUIDs use Council's canonical text.
fn matches_current(
    a: &review::Assignment,
    current: gate::Current<'_>,
    policy: gate::Policy<'_>,
) -> bool {
    let project = a.worker.project_id.to_string();
    let worker = a.worker.thread_id.to_string();
    let target = gate::Target {
        scope: gate::Scope {
            project: &project,
            trust_domain: &a.trust_domain,
            repository: &a.repository,
        },
        branch: &a.branch,
        base_branch: &a.base_branch,
        source_revision: &a.source_revision,
        base_revision: &a.base_revision,
        integration_candidate: &a.integration_candidate,
        policy_revision: &a.policy_revision,
        head_generation: a.head_generation,
        plan_binding: &a.plan_binding,
    };
    let actor = gate::Actor {
        principal: &a.worker.principal,
        account: &a.worker.account_id,
        thread: &worker,
        session: &a.worker.session_id,
        generation: a.worker.generation,
        provider: match a.worker.provider {
            review::Provider::Claude => gate::Provider::Claude,
            review::Provider::Codex => gate::Provider::Codex,
        },
    };
    target == current.target
        && actor == current.worker
        && a.reviewer.project_id == a.worker.project_id
        && a.review_of == a.worker.thread_id
        && a.reviewer_profile == "read_only"
        && policy.revision == target.policy_revision
        && policy.plan_binding == target.plan_binding
        && policy.cross_provider == a.require_cross_provider
        && (!policy.cross_provider || a.worker.provider != a.reviewer.provider)
}

fn live<'a>(
    host: &'a impl Registry,
    requested: &review::Handoff,
    current: Option<gate::Current<'_>>,
    policy: Option<gate::Policy<'_>>,
) -> Option<&'a review::Assignment> {
    let assignment = host.assignment()?;
    (host.registered()? == requested
        && assignment == &requested.assignment
        && matches_current(assignment, current?, policy?))
    .then_some(assignment)
}

/// Pin the readings used for projection through the T225 evaluation. The host
/// remains the only source of formal reviews, evidence and separate approval.
struct View<'a, H> {
    host: &'a H,
    current: Option<gate::Current<'a>>,
    policy: Option<gate::Policy<'a>>,
}

impl<H: Registry> gate::Host for View<'_, H> {
    fn current(&self) -> Option<gate::Current<'_>> {
        self.current
    }

    fn policy(&self) -> Option<gate::Policy<'_>> {
        self.policy
    }

    fn evidence(&self) -> gate::Evidence<'_> {
        self.host.evidence()
    }

    fn receipts(&self) -> Option<&[gate::Receipt<'_>]> {
        self.host.receipts()
    }

    fn reviews(&self) -> gate::Reviews<'_> {
        self.host.reviews()
    }

    fn approval(&self) -> Option<gate::Approval<'_>> {
        self.host.approval()
    }
}

// Private because Advisory has public fields. The only production caller
// supplying one runs inside T216's post-commit, one-use callback.
fn decide(
    host: &impl Registry,
    store: &mut impl gate::Storage,
    requested: &review::Handoff,
    delivery: Result<review::Advisory<'_>, review::Reject>,
) -> Decision {
    let mut view = View {
        host,
        current: host.current(),
        policy: host.policy(),
    };
    if let (Ok(advisory), Some(current)) = (&delivery, view.current) {
        if live(host, requested, view.current, view.policy) == Some(advisory.target)
            && advisory.id == current.worker.thread
            && advisory.expected_sha == current.target.source_revision
        {
            let proposal = gate::Proposal {
                target: current.target,
                id: advisory.id,
                expected_sha: advisory.expected_sha,
                passed: advisory.passed,
            };
            return gate::evaluate(&view, store, Some(proposal));
        }
    }

    // T225 can predict without any proposal. Suppress predictions on rejection
    // while still delivering every independently authenticated failure, even
    // one for an older target. Never convert an advisory failure into one.
    if let Some(current) = &mut view.current {
        current.shadow_enabled = false;
    }
    match gate::evaluate(&view, store, None) {
        Decision::Blocked(reason) => Decision::Blocked(reason),
        _ if matches!(delivery, Err(review::Reject::Storage)) => Decision::Blocked(Reason::Storage),
        _ => Decision::RequireExistingCi(Reason::Proposal),
    }
}

/// Evaluate a specific registered handoff, never a raw verdict. On a mismatch
/// T216 checks the nonce before acting on None, so a late delivery cannot
/// invalidate the next registration. Recheck after the consume transaction.
pub fn evaluate(
    host: &impl Registry,
    store: &mut impl gate::Storage,
    journal: Option<&mut review::ReviewHost<'_>>,
    requested: &review::Handoff,
) -> Decision {
    let Some(journal) = journal else {
        return decide(host, store, requested, Err(review::Reject::Storage));
    };
    let Some(current) = host.current() else {
        return decide(host, store, requested, Err(review::Reject::InvalidTarget));
    };
    let a = &requested.assignment;
    if current.target.scope.project != a.worker.project_id.to_string()
        || current.target.scope.trust_domain != a.trust_domain
        || current.target.scope.repository != a.repository
        || current.worker.thread != a.worker.thread_id.to_string()
    {
        // Never consume or retire a different worker's journal entry.
        return decide(host, store, requested, Err(review::Reject::WrongHandoff));
    }
    let assignment = live(host, requested, Some(current), host.policy());
    let mut decision = None;
    let result = journal.with_eligibility(assignment, requested, |advisory| {
        decision = Some(decide(host, store, requested, Ok(advisory)));
    });
    match (result, decision) {
        (Ok(()), Some(decision)) => decision,
        (Err(reason), _) => decide(host, store, requested, Err(reason)),
        (Ok(()), None) => Decision::Blocked(Reason::Storage),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use std::collections::BTreeMap;
    use std::time::{Duration, Instant};
    use uuid::Uuid;

    const PROJECT: &str = "00000000-0000-0000-0000-000000000001";
    const WORKER: &str = "00000000-0000-0000-0000-000000000002";
    const POLICY: &str = "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const PLAN: &str = "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const TARGET: gate::Target<'static> = gate::Target {
        scope: gate::Scope {
            project: PROJECT,
            trust_domain: "local",
            repository: "example/project",
        },
        branch: "topic",
        base_branch: "main",
        source_revision: "1111111111111111111111111111111111111111",
        base_revision: "2222222222222222222222222222222222222222",
        integration_candidate: "3333333333333333333333333333333333333333",
        policy_revision: POLICY,
        head_generation: 4,
        plan_binding: PLAN,
    };

    static DEPS: BTreeMap<String, String> = BTreeMap::new();
    static RUN: gate::Attestation<'static> = gate::Attestation {
        check_id: "lint",
        executor: "machine",
        run_id: "one",
        result_binding: "sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
        dependencies: &DEPS,
    };

    struct Fixture {
        registered: review::Handoff,
        assignment: review::Assignment,
        current: gate::Current<'static>,
        cross_provider: bool,
        receipts: [gate::Receipt<'static>; 1],
        runs: [gate::Attestation<'static>; 1],
    }

    impl Registry for Fixture {
        fn registered(&self) -> Option<&review::Handoff> {
            Some(&self.registered)
        }
        fn assignment(&self) -> Option<&review::Assignment> {
            Some(&self.assignment)
        }
    }

    impl gate::Host for Fixture {
        fn current(&self) -> Option<gate::Current<'_>> {
            Some(self.current)
        }
        fn policy(&self) -> Option<gate::Policy<'_>> {
            Some(gate::Policy {
                revision: POLICY,
                plan_binding: PLAN,
                required: &["lint"],
                minimum_reviews: 1,
                cross_provider: self.cross_provider,
            })
        }
        fn evidence(&self) -> gate::Evidence<'_> {
            gate::Evidence::Ready(
                gate::Binding { target: TARGET, aggregate: POLICY },
                &self.runs,
            )
        }
        fn receipts(&self) -> Option<&[gate::Receipt<'_>]> {
            Some(&self.receipts)
        }
        fn reviews(&self) -> gate::Reviews<'_> {
            gate::Reviews::Unknown
        }
        fn approval(&self) -> Option<gate::Approval<'_>> {
            None
        }
    }

    // No fixture has a formal vote. Any attempted prediction fails the test.
    #[derive(Default)]
    struct Store {
        failures: usize,
        lost: bool,
    }

    impl gate::Storage for Store {
        fn update<'a>(
            &'a mut self,
            target: &gate::Target<'a>,
            change: gate::Change,
            transition: impl FnOnce(gate::Snapshot<'a>) -> Result<gate::History, gate::Unavailable>,
        ) -> Result<gate::Checkpoint<'a>, gate::Unavailable> {
            assert!(change == gate::Change::ConfirmFailure);
            assert!(*target == TARGET);
            self.failures += 1;
            let host = gate::Checkpoint {
                scope: target.scope,
                epoch: 1,
                revision: 3,
            };
            let journal = gate::Checkpoint {
                revision: if self.lost { 1 } else { 3 },
                ..host
            };
            let history = transition(gate::Snapshot {
                host,
                journal,
                history: gate::History::Unseen,
            })?;
            assert_eq!(history, gate::History::Failed);
            Ok(gate::Checkpoint { revision: 4, ..host })
        }
    }

    fn issue(journal: &mut review::ReviewHost<'_>, a: &review::Assignment) -> review::Handoff {
        let deadline = Instant::now() + Duration::from_secs(60);
        let request = journal.reserve(&a.worker, &a.reviewer, deadline).unwrap();
        journal.issue(request, Some(a.clone())).unwrap()
    }

    fn scope() -> review::Scope {
        review::Scope {
            project: Uuid::from_u128(1),
            trust_domain: "local".into(),
            repository: "example/project".into(),
            worker: Uuid::from_u128(2),
        }
    }

    fn fixture(db: &mut Connection) -> (review::ReviewHost<'_>, Fixture, review::Handoff) {
        db.execute_batch(review::JOURNAL_V1).unwrap();
        let mut journal = review::ReviewHost::recover(db, scope()).unwrap();
        let run = |id, provider| review::Run {
            project_id: Uuid::from_u128(1),
            thread_id: Uuid::from_u128(id),
            principal: format!("principal-{id}"),
            account_id: format!("account-{id}"),
            session_id: format!("session-{id}"),
            generation: 7,
            provider,
        };
        let assignment = review::Assignment {
            worker: run(2, review::Provider::Codex),
            reviewer: run(3, review::Provider::Claude),
            review_of: Uuid::from_u128(2),
            reviewer_profile: "read_only".into(),
            require_cross_provider: true,
            repository: TARGET.scope.repository.into(),
            trust_domain: TARGET.scope.trust_domain.into(),
            head_generation: TARGET.head_generation,
            plan_binding: PLAN.into(),
            branch: TARGET.branch.into(),
            base_branch: TARGET.base_branch.into(),
            source_revision: TARGET.source_revision.into(),
            base_revision: TARGET.base_revision.into(),
            integration_candidate: TARGET.integration_candidate.into(),
            policy_revision: POLICY.into(),
            artifacts: vec![],
        };
        let handoff = issue(&mut journal, &assignment);
        let f = Fixture {
            registered: handoff.clone(),
            assignment,
            current: gate::Current {
                target: TARGET,
                worker: gate::Actor {
                    principal: "principal-2",
                    account: "account-2",
                    thread: WORKER,
                    session: "session-2",
                    generation: 7,
                    provider: gate::Provider::Codex,
                },
                now_ms: 100,
                ci: gate::Ci::Existing,
                shadow_enabled: true,
            },
            cross_provider: true,
            runs: [RUN],
            receipts: [gate::Receipt {
                project: PROJECT,
                trust_domain: "local",
                head_generation: TARGET.head_generation,
                plan_binding: PLAN,
                run: RUN,
                executor_principal: "executor",
                exit_code: 0,
                completed_ms: 80,
                checked_ms: 90,
                valid_until_ms: 110,
            }],
        };
        (journal, f, handoff)
    }

    const FALLBACK: Decision = Decision::RequireExistingCi(Reason::Proposal);

    #[test]
    fn revoked_nonce_and_replay_never_predict() {
        let mut db = Connection::open_in_memory().unwrap();
        let (mut journal, f, h) = fixture(&mut db);
        let mut store = Store::default();
        journal.stop(&f.assignment.reviewer).unwrap();
        for _ in 0..2 {
            assert_eq!(evaluate(&f, &mut store, Some(&mut journal), &h), FALLBACK);
        }
        assert_eq!(store.failures, 0);
    }

    #[test]
    fn superseded_callback_cannot_retire_replacement_even_on_same_head() {
        let mut db = Connection::open_in_memory().unwrap();
        let (mut journal, mut f, old) = fixture(&mut db);
        f.registered = issue(&mut journal, &f.assignment);
        assert_ne!(old.nonce, f.registered.nonce);
        assert_eq!(evaluate(&f, &mut Store::default(), Some(&mut journal), &old), FALLBACK);
        journal.observe(Some(&f.assignment)).unwrap();
    }

    #[test]
    fn changed_target_or_stale_registration_retires_the_matching_nonce() {
        let changes: &[fn(&mut Fixture)] = &[
            |f| f.current.target.head_generation += 1,
            |f| f.current.target.source_revision = TARGET.base_revision,
            |f| f.current.target.base_revision = TARGET.source_revision,
            |f| f.current.target.integration_candidate = TARGET.source_revision,
            |f| f.current.target.plan_binding = POLICY,
            |f| f.current.target.policy_revision = PLAN,
            |f| f.current.target.branch = "different",
            |f| f.current.target.base_branch = "release",
            |f| f.current.worker.session = "new",
            |f| f.current.worker.account = "new",
            |f| f.current.worker.principal = "new",
            |f| f.current.worker.generation += 1,
            |f| f.current.worker.provider = gate::Provider::Claude,
            |f| f.assignment.reviewer.generation += 1,
            |f| f.assignment.reviewer.session_id.push('x'),
            |f| f.assignment.reviewer.project_id = Uuid::from_u128(4),
            |f| f.registered.nonce = Uuid::from_u128(4),
            |f| f.cross_provider = false,
        ];
        for change in changes {
            let mut db = Connection::open_in_memory().unwrap();
            let (mut journal, mut f, h) = fixture(&mut db);
            change(&mut f);
            assert_eq!(evaluate(&f, &mut Store::default(), Some(&mut journal), &h), FALLBACK);
            assert_eq!(journal.observe(Some(&h.assignment)), Err(review::Reject::Revoked));
        }
    }

    #[test]
    fn no_cross_project_or_worker_consumption() {
        let changes: &[fn(&mut Fixture)] = &[
            |f| f.current.target.scope.project = "other",
            |f| f.current.target.scope.trust_domain = "other",
            |f| f.current.target.scope.repository = "example/other",
            |f| f.current.worker.thread = "other",
        ];
        for change in changes {
            let mut db = Connection::open_in_memory().unwrap();
            let (mut journal, mut f, h) = fixture(&mut db);
            change(&mut f);
            assert_eq!(evaluate(&f, &mut Store::default(), Some(&mut journal), &h), FALLBACK);
            journal.observe(Some(&f.assignment)).unwrap();
        }
    }

    #[test]
    fn lost_review_journal_blocks_and_quarantines() {
        let mut db = Connection::open_in_memory().unwrap();
        assert_eq!(
            review::ReviewHost::recover(&mut db, scope()).err(),
            Some(review::Reject::Storage)
        );
        // Lose the synthetic mark after issue. T216 must notice the missing
        // row on the next compare-and-set, even before a verdict is available.
        let (journal, mut f, _) = fixture(&mut db);
        drop(journal);
        db.execute_batch(
            "CREATE TEMP TRIGGER lose_mark AFTER INSERT ON shadow_review_nonce_v1
             WHEN NEW.phase='issued' BEGIN
             DELETE FROM shadow_review_nonce_v1 WHERE nonce=NEW.nonce; END;"
        )
        .unwrap();
        let mut journal = review::ReviewHost::recover(&mut db, scope()).unwrap();
        f.registered = issue(&mut journal, &f.assignment);
        let result = evaluate(&f, &mut Store::default(), Some(&mut journal), &f.registered);
        assert_eq!(result, Decision::Blocked(Reason::Storage));
        assert_eq!(journal.observe(Some(&f.assignment)), Err(review::Reject::Storage));
    }

    #[test]
    fn rejected_handoff_still_delivers_confirmed_failure_and_detects_journal_rollback() {
        let mut db = Connection::open_in_memory().unwrap();
        let (_, mut f, h) = fixture(&mut db);
        f.current.ci = gate::Ci::Failed(gate::ConfirmedFailure(TARGET));
        for lost in [false, true] {
            let mut store = Store { lost, failures: 0 };
            let expected = if lost { Reason::Storage } else { Reason::Failed };
            assert_eq!(evaluate(&f, &mut store, None, &h), Decision::Blocked(expected));
            assert_eq!(store.failures, 1);
        }
    }

    #[test]
    fn projection_rechecks_registration_and_an_advisory_pass_is_not_a_vote() {
        // The sibling cannot issue AuthenticatedReview. Test only the private
        // projection with synthetic callback fields, using T225's real gates.
        let mut db = Connection::open_in_memory().unwrap();
        let (_, mut f, h) = fixture(&mut db);
        let project = |host: &Fixture, passed| {
            let advisory = review::Advisory {
                target: &h.assignment,
                id: WORKER,
                expected_sha: TARGET.source_revision,
                passed,
            };
            decide(host, &mut Store::default(), &h, Ok(advisory))
        };
        assert_eq!(project(&f, true), Decision::RequireExistingCi(Reason::Review));
        assert_eq!(project(&f, false), FALLBACK);
        f.assignment.reviewer.session_id.push('x');
        assert_eq!(project(&f, true), FALLBACK);
    }
}
