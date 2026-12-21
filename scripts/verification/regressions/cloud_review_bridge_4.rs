//! Offline regression: cross-repository review replay with identical commit
//! identities. Imports the real optimization modules by path; no evaluator
//! code is copied. Test only: none of these modules is registered with Council.
//!
//! Not a Cargo target by itself. Build it as the lib root of a throwaway crate
//! with the same dependency pins as scripts/verification/eligibility-review
//! (rusqlite bundled, serde_json, sha2, uuid v4), then run:
//!   cargo test --locked --offline -j1 -- --test-threads=1 cross_repo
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

mod cross_repo {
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
    const REPO_A: &str = "example/alpha";
    const REPO_B: &str = "example/beta";
    const FALLBACK: Decision = Decision::RequireExistingCi(Reason::Proposal);
    // Without a journal the bridge reports the storage block, never a prediction.
    const NO_JOURNAL: Decision = Decision::Blocked(Reason::Storage);

    // Every commit, branch, plan, policy, generation and actor is identical
    // across the two repositories; only the repository name differs.
    fn target(repository: &'static str) -> gate::Target<'static> {
        gate::Target {
            scope: gate::Scope { project: PROJECT, trust_domain: "local", repository },
            branch: "topic",
            base_branch: "main",
            source_revision: "1111111111111111111111111111111111111111",
            base_revision: "2222222222222222222222222222222222222222",
            integration_candidate: "3333333333333333333333333333333333333333",
            policy_revision: POLICY,
            head_generation: 4,
            plan_binding: PLAN,
        }
    }

    static DEPS: BTreeMap<String, String> = BTreeMap::new();
    static RUN: gate::Attestation<'static> = gate::Attestation {
        check_id: "lint",
        executor: "machine",
        run_id: "one",
        result_binding: "sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
        dependencies: &DEPS,
    };

    struct Repo {
        target: gate::Target<'static>,
        registered: review::Handoff,
        assignment: review::Assignment,
        runs: [gate::Attestation<'static>; 1],
        receipts: [gate::Receipt<'static>; 1],
        current: gate::Current<'static>,
    }

    impl Registry for Repo {
        fn registered(&self) -> Option<&review::Handoff> {
            Some(&self.registered)
        }
        fn assignment(&self) -> Option<&review::Assignment> {
            Some(&self.assignment)
        }
    }

    impl gate::Host for Repo {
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
            gate::Evidence::Ready(
                gate::Binding { target: self.target, aggregate: POLICY },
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

    // Records the repository of every failure delivered to T225 storage.
    #[derive(Default)]
    struct Store {
        failed_repositories: Vec<String>,
    }

    impl gate::Storage for Store {
        fn update<'a>(
            &'a mut self,
            target: &gate::Target<'a>,
            change: gate::Change,
            transition: impl FnOnce(gate::Snapshot<'a>) -> Result<gate::History, gate::Unavailable>,
        ) -> Result<gate::Checkpoint<'a>, gate::Unavailable> {
            assert!(change == gate::Change::ConfirmFailure, "no prediction may be stored");
            self.failed_repositories.push(target.scope.repository.to_string());
            let host = gate::Checkpoint { scope: target.scope, epoch: 1, revision: 3 };
            let journal = gate::Checkpoint { revision: 3, ..host };
            let history = transition(gate::Snapshot {
                host,
                journal,
                history: gate::History::Unseen,
            })?;
            assert_eq!(history, gate::History::Failed);
            Ok(gate::Checkpoint { revision: 4, ..host })
        }
    }

    fn scope(repository: &str) -> review::Scope {
        review::Scope {
            project: Uuid::from_u128(1),
            trust_domain: "local".into(),
            repository: repository.into(),
            worker: Uuid::from_u128(2),
        }
    }

    fn open() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(review::JOURNAL_V1).unwrap();
        db
    }

    fn assignment(repository: &'static str) -> review::Assignment {
        let run = |id, provider| review::Run {
            project_id: Uuid::from_u128(1),
            thread_id: Uuid::from_u128(id),
            principal: format!("principal-{id}"),
            account_id: format!("account-{id}"),
            session_id: format!("session-{id}"),
            generation: 7,
            provider,
        };
        let t = target(repository);
        review::Assignment {
            worker: run(2, review::Provider::Codex),
            reviewer: run(3, review::Provider::Claude),
            review_of: Uuid::from_u128(2),
            reviewer_profile: "read_only".into(),
            require_cross_provider: true,
            repository: repository.into(),
            trust_domain: t.scope.trust_domain.into(),
            head_generation: t.head_generation,
            plan_binding: PLAN.into(),
            branch: t.branch.into(),
            base_branch: t.base_branch.into(),
            source_revision: t.source_revision.into(),
            base_revision: t.base_revision.into(),
            integration_candidate: t.integration_candidate.into(),
            policy_revision: POLICY.into(),
            artifacts: vec![],
        }
    }

    fn issue(journal: &mut review::ReviewHost<'_>, a: &review::Assignment) -> review::Handoff {
        let deadline = Instant::now() + Duration::from_secs(60);
        let request = journal.reserve(&a.worker, &a.reviewer, deadline).unwrap();
        journal.issue(request, Some(a.clone())).unwrap()
    }

    fn repo(
        repository: &'static str,
        journal: &mut review::ReviewHost<'_>,
    ) -> (Repo, review::Handoff) {
        let a = assignment(repository);
        let handoff = issue(journal, &a);
        let t = target(repository);
        let repo = Repo {
            target: t,
            registered: handoff.clone(),
            assignment: a,
            runs: [RUN],
            receipts: [gate::Receipt {
                project: PROJECT,
                trust_domain: "local",
                head_generation: t.head_generation,
                plan_binding: PLAN,
                run: RUN,
                executor_principal: "executor",
                exit_code: 0,
                completed_ms: 80,
                checked_ms: 90,
                valid_until_ms: 110,
            }],
            current: gate::Current {
                target: t,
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
        };
        (repo, handoff)
    }

    #[test]
    fn identical_commit_identities_in_two_repositories_differ_only_by_repository() {
        let (a, b) = (target(REPO_A), target(REPO_B));
        assert_ne!(a, b);
        assert_eq!(
            (a.branch, a.base_branch, a.source_revision, a.base_revision, a.integration_candidate),
            (b.branch, b.base_branch, b.source_revision, b.base_revision, b.integration_candidate)
        );
        assert_eq!((a.policy_revision, a.plan_binding, a.head_generation),
            (b.policy_revision, b.plan_binding, b.head_generation));
    }

    #[test]
    fn replay_of_one_repositorys_handoff_never_consumes_or_predicts_in_the_other() {
        let (mut db_a, mut db_b) = (open(), open());
        let mut journal_a = review::ReviewHost::recover(&mut db_a, scope(REPO_A)).unwrap();
        let mut journal_b = review::ReviewHost::recover(&mut db_b, scope(REPO_B)).unwrap();
        let (host_a, handoff_a) = repo(REPO_A, &mut journal_a);
        let (mut host_b, handoff_b) = repo(REPO_B, &mut journal_b);
        assert_ne!(handoff_a.nonce, handoff_b.nonce);
        let mut store = Store::default();

        // Replay A's handoff against B's scope, journal and live state, with the
        // replayed registration even installed in B's registry.
        for registered in [handoff_b.clone(), handoff_a.clone()] {
            host_b.registered = registered;
            for _ in 0..2 {
                assert_eq!(
                    evaluate(&host_b, &mut store, Some(&mut journal_b), &handoff_a),
                    FALLBACK
                );
            }
        }
        // Without B's journal the replay still cannot produce a prediction.
        host_b.registered = handoff_b.clone();
        assert_eq!(evaluate(&host_b, &mut store, None, &handoff_a), NO_JOURNAL);
        assert!(store.failed_repositories.is_empty());

        // Replay B's handoff against A's journal and live state.
        assert_eq!(
            evaluate(&host_a, &mut store, Some(&mut journal_a), &handoff_b),
            FALLBACK
        );

        // Neither registration was consumed or retired by the foreign replays.
        journal_a.observe(Some(&host_a.assignment)).unwrap();
        journal_b.observe(Some(&host_b.assignment)).unwrap();
        assert!(store.failed_repositories.is_empty());
    }

    #[test]
    fn journal_refuses_to_issue_another_repositorys_assignment() {
        let mut db = open();
        let mut journal = review::ReviewHost::recover(&mut db, scope(REPO_B)).unwrap();
        let foreign = assignment(REPO_A);
        let deadline = Instant::now() + Duration::from_secs(60);
        let request = journal.reserve(&foreign.worker, &foreign.reviewer, deadline).unwrap();
        assert!(journal.issue(request, Some(foreign)).is_err());
    }

    #[test]
    fn confirmed_failure_is_delivered_only_for_the_failing_repository() {
        let (mut db_a, mut db_b) = (open(), open());
        let mut journal_a = review::ReviewHost::recover(&mut db_a, scope(REPO_A)).unwrap();
        let mut journal_b = review::ReviewHost::recover(&mut db_b, scope(REPO_B)).unwrap();
        let (host_a, handoff_a) = repo(REPO_A, &mut journal_a);
        let (mut host_b, _) = repo(REPO_B, &mut journal_b);
        host_b.current.ci = gate::Ci::Failed(gate::ConfirmedFailure(host_b.target));
        let mut store = Store::default();

        // A's replay, delivered while B is the failing repository, never turns
        // into a failure for A; B's own confirmed failure is still delivered.
        assert_eq!(
            evaluate(&host_b, &mut store, None, &handoff_a),
            Decision::Blocked(Reason::Failed)
        );
        assert_eq!(store.failed_repositories, vec![REPO_B.to_string()]);

        // A, with no failure of its own, stays at the conservative fallback.
        assert_eq!(evaluate(&host_a, &mut store, None, &handoff_a), NO_JOURNAL);
        assert_eq!(store.failed_repositories, vec![REPO_B.to_string()]);
    }
}
