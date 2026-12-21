//! Offline regression 5 for the T216 -> T225 cloud review bridge (Hearthwood
//! #5813): cancellation or transport loss BEFORE a review acknowledgement.
//!
//! Test only. Nothing here is registered with Council, contacts GitHub or a
//! provider, starts a worker, or changes policy. The real, unmodified modules
//! under src-tauri/src/optimization are included by path.
//!
//! Gap covered. The bridge's own tests and the eligibility-review harness
//! cover revoked or superseded nonces, changed targets, lost storage and
//! restarts of journals that were already received or consumed. They do not
//! cover a handoff that was issued but never acknowledged, then lost to a
//! Stop, a deadline, an unreadable registration or assignment, an unreadable
//! current state, a missing journal or a restart. Required result in every
//! case: no prediction, no vote, the existing formal review and CI path
//! (RequireExistingCi) or a block, and no resurrection of the lost handoff.
//! Authenticated failures that arrive independently are still delivered.
//!
//! Limits. AuthenticatedReview has no public constructor, so the received
//! phase cannot be built from outside cloud_review and is not exercised here
//! (see cloud_review.rs journal tests). Fixtures are synthetic. This does not
//! show that a live coordinator supplies reliable change notifications.
//!
//! Run by compiling this file as the lib of a scratch crate that uses the
//! dependency pins in scripts/verification/eligibility-review/Cargo.toml
//! (rusqlite bundled, sha2, uuid v4), offline, with --test-threads=1.
#![cfg(test)]
#![allow(dead_code)]

#[path = "../../../src-tauri/src/optimization/cloud_review.rs"]
mod cloud_review;
#[path = "../../../src-tauri/src/optimization/cloud_review_bridge.rs"]
mod cloud_review_bridge;
#[path = "../../../src-tauri/src/optimization/eligibility.rs"]
mod eligibility;

mod regression {
    use crate::cloud_review as review;
    use crate::cloud_review_bridge::{evaluate, Registry};
    use crate::eligibility as gate;
    use gate::{Decision, Reason};
    use rusqlite::Connection;
    use std::collections::BTreeMap;
    use std::thread::sleep;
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

    /// Host whose reads can each be made unavailable, as after transport loss.
    struct Host {
        registered: Option<review::Handoff>,
        assignment: Option<review::Assignment>,
        current: Option<gate::Current<'static>>,
        runs: [gate::Attestation<'static>; 1],
        receipts: [gate::Receipt<'static>; 1],
    }

    impl Registry for Host {
        fn registered(&self) -> Option<&review::Handoff> {
            self.registered.as_ref()
        }
        fn assignment(&self) -> Option<&review::Assignment> {
            self.assignment.as_ref()
        }
    }

    impl gate::Host for Host {
        fn current(&self) -> Option<gate::Current<'_>> {
            self.current
        }
        fn policy(&self) -> Option<gate::Policy<'_>> {
            Some(gate::Policy {
                revision: POLICY,
                plan_binding: PLAN,
                required: &["lint"],
                minimum_reviews: 1,
                cross_provider: true,
            })
        }
        fn evidence(&self) -> gate::Evidence<'_> {
            gate::Evidence::Ready(gate::Binding { target: TARGET, aggregate: POLICY }, &self.runs)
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

    /// Only confirmed failures may be written. Any prediction fails the test.
    #[derive(Default)]
    struct Store {
        failures: usize,
    }

    impl gate::Storage for Store {
        fn update<'a>(
            &'a mut self,
            target: &gate::Target<'a>,
            change: gate::Change,
            transition: impl FnOnce(gate::Snapshot<'a>) -> Result<gate::History, gate::Unavailable>,
        ) -> Result<gate::Checkpoint<'a>, gate::Unavailable> {
            assert!(change == gate::Change::ConfirmFailure, "prediction attempted");
            assert!(*target == TARGET);
            self.failures += 1;
            let at = gate::Checkpoint { scope: target.scope, epoch: 1, revision: 3 };
            let history = transition(gate::Snapshot {
                host: at,
                journal: at,
                history: gate::History::Unseen,
            })?;
            assert_eq!(history, gate::History::Failed);
            Ok(gate::Checkpoint { revision: 4, ..at })
        }
    }

    fn run(id: u128, provider: review::Provider) -> review::Run {
        review::Run {
            project_id: Uuid::from_u128(1),
            thread_id: Uuid::from_u128(id),
            principal: format!("principal-{id}"),
            account_id: format!("account-{id}"),
            session_id: format!("session-{id}"),
            generation: 7,
            provider,
        }
    }

    fn assignment() -> review::Assignment {
        review::Assignment {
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
        }
    }

    fn scope() -> review::Scope {
        review::Scope {
            project: Uuid::from_u128(1),
            trust_domain: "local".into(),
            repository: "example/project".into(),
            worker: Uuid::from_u128(2),
        }
    }

    fn host(a: review::Assignment, h: review::Handoff) -> Host {
        Host {
            registered: Some(h),
            assignment: Some(a),
            current: Some(gate::Current {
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
            }),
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
        }
    }

    fn open() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(review::JOURNAL_V1).unwrap();
        db
    }

    /// Reserve and issue, never acknowledging. Returns the issued handoff.
    fn issue_for(
        journal: &mut review::ReviewHost<'_>,
        a: &review::Assignment,
        ttl: Duration,
    ) -> review::Handoff {
        let request = journal.reserve(&a.worker, &a.reviewer, Instant::now() + ttl).unwrap();
        journal.issue(request, Some(a.clone())).unwrap()
    }

    fn phases(db: &Connection) -> Vec<String> {
        let mut stmt = db.prepare("SELECT phase FROM shadow_review_nonce_v1").unwrap();
        let rows = stmt.query_map([], |r| r.get::<_, String>(0)).unwrap();
        rows.map(|r| r.unwrap()).collect()
    }

    const FALLBACK: Decision = Decision::RequireExistingCi(Reason::Proposal);
    const MINUTE: Duration = Duration::from_secs(60);

    #[test]
    fn unacknowledged_handoff_never_predicts_and_stays_unconsumed() {
        let mut db = open();
        let a = assignment();
        let mut journal = review::ReviewHost::recover(&mut db, scope()).unwrap();
        let h = issue_for(&mut journal, &a, MINUTE);
        let f = host(a.clone(), h.clone());
        let mut store = Store::default();
        for _ in 0..3 {
            assert_eq!(evaluate(&f, &mut store, Some(&mut journal), &h), FALLBACK);
        }
        assert_eq!(store.failures, 0);
        // Waiting is not consumption: only an authenticated review can end it.
        assert_eq!(journal.observe(Some(&a)), Ok(()));
        // An unauthenticated provider message is no acknowledgement either.
        assert_eq!(
            journal.receive(Some(&a), review::Event::Advisory),
            Err(review::Reject::FormalReviewRequired)
        );
        assert_eq!(evaluate(&f, &mut store, Some(&mut journal), &h), FALLBACK);
        drop(journal);
        assert_eq!(phases(&db), ["issued"]);
    }

    #[test]
    fn stop_before_acknowledgement_retires_the_handoff_even_if_tracking_returns() {
        for stopped_worker in [false, true] {
            let mut db = open();
            let a = assignment();
            let mut journal = review::ReviewHost::recover(&mut db, scope()).unwrap();
            let h = issue_for(&mut journal, &a, MINUTE);
            let f = host(a.clone(), h.clone());
            let target = if stopped_worker { &a.worker } else { &a.reviewer };
            journal.stop(target).unwrap();
            let mut store = Store::default();
            for _ in 0..2 {
                assert_eq!(evaluate(&f, &mut store, Some(&mut journal), &h), FALLBACK);
            }
            assert_eq!(journal.observe(Some(&a)), Err(review::Reject::Revoked));
            assert_eq!(store.failures, 0);
            drop(journal);
            assert_eq!(phases(&db), ["revoked"]);
        }
    }

    #[test]
    fn lost_registration_or_assignment_revokes_and_does_not_come_back() {
        let losses: &[fn(&mut Host)] = &[
            |f| f.registered = None,
            |f| f.assignment = None,
            |f| {
                f.registered = None;
                f.assignment = None;
            },
        ];
        for lose in losses {
            let mut db = open();
            let a = assignment();
            let mut journal = review::ReviewHost::recover(&mut db, scope()).unwrap();
            let h = issue_for(&mut journal, &a, MINUTE);
            let mut f = host(a.clone(), h.clone());
            let mut store = Store::default();
            lose(&mut f);
            assert_eq!(evaluate(&f, &mut store, Some(&mut journal), &h), FALLBACK);
            // Reads recover afterwards. The lost handoff must stay lost.
            let back = host(a.clone(), h.clone());
            assert_eq!(evaluate(&back, &mut store, Some(&mut journal), &h), FALLBACK);
            assert_eq!(journal.observe(Some(&a)), Err(review::Reject::Revoked));
            assert_eq!(store.failures, 0);
            drop(journal);
            assert_eq!(phases(&db), ["revoked"]);
        }
    }

    #[test]
    fn deadline_passing_before_acknowledgement_revokes() {
        let mut db = open();
        let a = assignment();
        let mut journal = review::ReviewHost::recover(&mut db, scope()).unwrap();
        let h = issue_for(&mut journal, &a, Duration::from_millis(300));
        let f = host(a.clone(), h.clone());
        sleep(Duration::from_millis(600));
        let mut store = Store::default();
        assert_eq!(evaluate(&f, &mut store, Some(&mut journal), &h), FALLBACK);
        assert_eq!(journal.observe(Some(&a)), Err(review::Reject::Revoked));
        assert_eq!(store.failures, 0);
        drop(journal);
        assert_eq!(phases(&db), ["revoked"]);
    }

    #[test]
    fn restart_before_acknowledgement_never_resumes_the_old_handoff() {
        let mut db = open();
        let a = assignment();
        let mut journal = review::ReviewHost::recover(&mut db, scope()).unwrap();
        let h = issue_for(&mut journal, &a, MINUTE);
        drop(journal);
        let mut restarted = review::ReviewHost::recover(&mut db, scope()).unwrap();
        let f = host(a.clone(), h.clone());
        let mut store = Store::default();
        for _ in 0..2 {
            assert_eq!(evaluate(&f, &mut store, Some(&mut restarted), &h), FALLBACK);
        }
        assert_eq!(store.failures, 0);
        // A new reservation gets a different nonce; the old echo cannot use it.
        let fresh = issue_for(&mut restarted, &a, MINUTE);
        assert!(fresh.nonce != h.nonce);
        let f = host(a.clone(), fresh.clone());
        assert_eq!(evaluate(&f, &mut store, Some(&mut restarted), &h), FALLBACK);
        assert_eq!(restarted.observe(Some(&a)), Ok(()));
        assert_eq!(store.failures, 0);
    }

    #[test]
    fn missing_journal_or_unreadable_current_state_is_conservative() {
        let a = assignment();
        let mut db = open();
        let mut journal = review::ReviewHost::recover(&mut db, scope()).unwrap();
        let h = issue_for(&mut journal, &a, MINUTE);
        let mut store = Store::default();

        // Journal handle lost with the transport: block on storage.
        let f = host(a.clone(), h.clone());
        assert_eq!(evaluate(&f, &mut store, None, &h), Decision::Blocked(Reason::Storage));

        // Current state unreadable: unknown target, never a prediction.
        let mut f = host(a.clone(), h.clone());
        f.current = None;
        assert_eq!(
            evaluate(&f, &mut store, Some(&mut journal), &h),
            Decision::Blocked(Reason::UnknownTarget)
        );
        assert_eq!(store.failures, 0);
    }

    #[test]
    fn confirmed_failure_is_still_delivered_when_the_acknowledgement_is_lost() {
        let mut db = open();
        let a = assignment();
        let mut journal = review::ReviewHost::recover(&mut db, scope()).unwrap();
        let h = issue_for(&mut journal, &a, MINUTE);
        let mut f = host(a.clone(), h.clone());
        f.current.as_mut().unwrap().ci = gate::Ci::Failed(gate::ConfirmedFailure(TARGET));
        f.registered = None;
        let mut store = Store::default();
        assert_eq!(
            evaluate(&f, &mut store, Some(&mut journal), &h),
            Decision::Blocked(Reason::Failed)
        );
        assert_eq!(store.failures, 1);
    }
}
