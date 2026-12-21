// Test only. Offline regression for the cloud review bridge: review results
// arriving out of order across updates. The real optimization modules are
// compiled by path, unmodified. Nothing here is registered with Council.
//
// Run from a scratch crate whose [lib] path is this file and whose
// dev-dependencies match scripts/verification/eligibility-review/Cargo.toml
// (rusqlite bundled, serde_json, sha2, uuid v4), e.g.
//   cargo test --locked --offline -j1 -- --test-threads=1 out_of_order
//
// The sibling cannot mint an AuthenticatedReview, so a late result can only be
// presented as the stale handoff the bridge is asked to evaluate. The property
// under test is conservative: an old, reordered or superseded delivery never
// yields a prediction, never touches the eligibility store, and never retires
// the registration that replaced it.
#![cfg(test)]
#![allow(dead_code)]

#[path = "../../../src-tauri/src/optimization/cloud_review.rs"]
mod cloud_review;
#[path = "../../../src-tauri/src/optimization/cloud_review_bridge.rs"]
mod cloud_review_bridge;
#[path = "../../../src-tauri/src/optimization/eligibility.rs"]
mod eligibility;
#[path = "../../../src-tauri/src/optimization/eligibility_store.rs"]
mod eligibility_store;

mod out_of_order {
    use super::cloud_review as review;
    use super::cloud_review_bridge::{evaluate, Registry};
    use super::eligibility as gate;
    use gate::{Decision, Reason};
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
    const FALLBACK: Decision = Decision::RequireExistingCi(Reason::Proposal);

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

    /// Every scenario here is a stale or reordered delivery. Any touch of the
    /// eligibility store (a prediction or a failure record) is a regression.
    #[derive(Default)]
    struct Untouchable;

    impl gate::Storage for Untouchable {
        fn update<'a>(
            &'a mut self,
            _: &gate::Target<'a>,
            _: gate::Change,
            _: impl FnOnce(gate::Snapshot<'a>) -> Result<gate::History, gate::Unavailable>,
        ) -> Result<gate::Checkpoint<'a>, gate::Unavailable> {
            panic!("a stale or reordered review delivery reached the eligibility store");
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

    fn issue(journal: &mut review::ReviewHost<'_>, a: &review::Assignment) -> review::Handoff {
        let deadline = Instant::now() + Duration::from_secs(60);
        let request = journal.reserve(&a.worker, &a.reviewer, deadline).unwrap();
        journal.issue(request, Some(a.clone())).unwrap()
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
        let first = issue(&mut journal, &assignment);
        let f = Fixture {
            registered: first.clone(),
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
        (journal, f, first)
    }

    /// Whichever order the older and newer results arrive in, and however
    /// often the older one is repeated, nothing is predicted and the current
    /// registration survives every stale delivery.
    #[test]
    fn either_arrival_order_falls_back_and_keeps_the_newer_registration() {
        for newer_first in [true, false] {
            let mut db = Connection::open_in_memory().unwrap();
            let (mut journal, mut f, older) = fixture(&mut db);
            f.registered = issue(&mut journal, &f.assignment);
            let newer = f.registered.clone();
            assert_ne!(older.nonce, newer.nonce);

            let order = if newer_first { [&newer, &older] } else { [&older, &newer] };
            for handoff in order.into_iter().chain([&older, &older]) {
                assert_eq!(evaluate(&f, &mut Untouchable, Some(&mut journal), handoff), FALLBACK);
            }
            // The newer handoff is still live and still the only one.
            journal.observe(Some(&f.assignment)).unwrap();
            assert_eq!(evaluate(&f, &mut Untouchable, Some(&mut journal), &newer), FALLBACK);
            journal.observe(Some(&f.assignment)).unwrap();
        }
    }

    /// An old result lands while its replacement is reserved but not yet
    /// issued. It must not cancel the reservation, and must not be accepted
    /// once the replacement completes.
    #[test]
    fn late_result_during_replacement_does_not_cancel_or_survive_it() {
        let mut db = Connection::open_in_memory().unwrap();
        let (mut journal, mut f, older) = fixture(&mut db);
        let deadline = Instant::now() + Duration::from_secs(60);
        let request = journal.reserve(&f.assignment.worker, &f.assignment.reviewer, deadline).unwrap();

        assert_eq!(evaluate(&f, &mut Untouchable, Some(&mut journal), &older), FALLBACK);

        let newer = journal.issue(request, Some(f.assignment.clone())).unwrap();
        assert_ne!(older.nonce, newer.nonce);
        f.registered = newer.clone();
        assert_eq!(evaluate(&f, &mut Untouchable, Some(&mut journal), &older), FALLBACK);
        journal.observe(Some(&f.assignment)).unwrap();
    }

    /// A review for the pre-update head arrives after the head moved to a new
    /// generation and a new review was issued. The stale result neither
    /// predicts nor revokes the review for the new head.
    #[test]
    fn result_for_an_older_head_after_the_head_moved_is_ignored() {
        let mut db = Connection::open_in_memory().unwrap();
        let (mut journal, mut f, older) = fixture(&mut db);

        journal.retire_head(f.assignment.head_generation).unwrap();
        f.assignment.head_generation += 1;
        f.current.target.head_generation += 1;
        f.registered = issue(&mut journal, &f.assignment);
        let newer = f.registered.clone();

        for _ in 0..2 {
            assert_eq!(evaluate(&f, &mut Untouchable, Some(&mut journal), &older), FALLBACK);
        }
        journal.observe(Some(&f.assignment)).unwrap();

        // Redelivering the retired head's result after the new one was
        // evaluated changes nothing either.
        assert_eq!(evaluate(&f, &mut Untouchable, Some(&mut journal), &newer), FALLBACK);
        assert_eq!(evaluate(&f, &mut Untouchable, Some(&mut journal), &older), FALLBACK);
    }

    /// With no journal to order deliveries against, any result is held back
    /// and the missing journal is reported as storage loss, never a prediction.
    #[test]
    fn unorderable_delivery_without_a_journal_blocks_on_storage() {
        let mut db = Connection::open_in_memory().unwrap();
        let (_, f, older) = fixture(&mut db);
        assert_eq!(
            evaluate(&f, &mut Untouchable, None, &older),
            Decision::Blocked(Reason::Storage)
        );
    }
}
