// Offline regression for Hearthwood #5813. Test only; nothing here is
// registered with Council, contacts GitHub, or changes policy.
//
// Scope: the real cloud_review_bridge has no changed-file pagination input, so
// "incomplete changed-file pages" cannot be expressed. This covers the nearest
// supported gap: incomplete review coverage markers (evidence, receipts and
// the artifact manifest). Whatever is missing must fall back to the existing
// CI path. It must never predict, write a prediction, or leak an eligibility
// reason beyond the conservative fallback.
//
// Run with a crate whose lib path is this file and which has rusqlite, sha2,
// uuid (v4) and serde_json dev-dependencies, as in ../eligibility-review.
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

mod coverage_gaps {
    use crate::cloud_review::{self as review, Artifact};
    use crate::cloud_review_bridge::{evaluate, Registry};
    use crate::eligibility::{self as gate, Decision, Reason};
    use rusqlite::Connection;
    use std::collections::BTreeMap;
    use std::time::{Duration, Instant};
    use uuid::Uuid;

    const PROJECT: &str = "00000000-0000-0000-0000-000000000001";
    const WORKER: &str = "00000000-0000-0000-0000-000000000002";
    const POLICY: &str = "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const PLAN: &str = "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    // T199 message.upper bytes, same digest the real module's own tests use.
    const DIGEST: &str = "sha256:3b09aeb6f5f5336beb205d7f720371bc927cd46c21922e334d47ba264acb5ba4";
    const FALLBACK: Decision = Decision::RequireExistingCi(Reason::Proposal);

    const TARGET: gate::Target<'static> = gate::Target {
        scope: gate::Scope { project: PROJECT, trust_domain: "local", repository: "example/project" },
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
    fn receipt() -> gate::Receipt<'static> {
        gate::Receipt {
            project: PROJECT,
            trust_domain: "local",
            head_generation: 4,
            plan_binding: PLAN,
            run: RUN,
            executor_principal: "executor",
            exit_code: 0,
            completed_ms: 80,
            checked_ms: 90,
            valid_until_ms: 110,
        }
    }

    #[derive(Clone, Copy)]
    enum Marker {
        Ready,
        RequiresVerification,
        Blocked,
        Failed,
    }

    struct Fixture {
        registered: review::Handoff,
        assignment: review::Assignment,
        current: gate::Current<'static>,
        marker: Marker,
        runs: Vec<gate::Attestation<'static>>,
        receipts: Option<Vec<gate::Receipt<'static>>>,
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
            match self.marker {
                Marker::Ready => gate::Evidence::Ready(
                    gate::Binding { target: TARGET, aggregate: POLICY },
                    &self.runs,
                ),
                Marker::RequiresVerification => gate::Evidence::RequiresVerification,
                Marker::Blocked => gate::Evidence::Blocked,
                Marker::Failed => gate::Evidence::Failed(gate::ConfirmedFailure(TARGET)),
            }
        }
        fn receipts(&self) -> Option<&[gate::Receipt<'_>]> {
            self.receipts.as_deref()
        }
        fn reviews(&self) -> gate::Reviews<'_> {
            gate::Reviews::Unknown
        }
        fn approval(&self) -> Option<gate::Approval<'_>> {
            None
        }
    }

    // Only a confirmed failure may be written. A prediction aborts the test.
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
            assert!(change == gate::Change::ConfirmFailure, "a prediction was attempted");
            assert!(*target == TARGET);
            self.failures += 1;
            let host = gate::Checkpoint { scope: target.scope, epoch: 1, revision: 3 };
            let history = transition(gate::Snapshot {
                host,
                journal: gate::Checkpoint { revision: 3, ..host },
                history: gate::History::Unseen,
            })?;
            assert_eq!(history, gate::History::Failed);
            Ok(gate::Checkpoint { revision: 4, ..host })
        }
    }

    fn manifest() -> Vec<Artifact> {
        vec![Artifact::verify("message.build", "message.upper", DIGEST, 6, b"HELLO\n").unwrap()]
    }

    fn scope() -> review::Scope {
        review::Scope {
            project: Uuid::from_u128(1),
            trust_domain: "local".into(),
            repository: "example/project".into(),
            worker: Uuid::from_u128(2),
        }
    }

    fn assignment(artifacts: Vec<Artifact>) -> review::Assignment {
        let run = |id, provider| review::Run {
            project_id: Uuid::from_u128(1),
            thread_id: Uuid::from_u128(id),
            principal: format!("principal-{id}"),
            account_id: format!("account-{id}"),
            session_id: format!("session-{id}"),
            generation: 7,
            provider,
        };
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
            artifacts,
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
        let assignment = assignment(manifest());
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
            marker: Marker::Ready,
            runs: vec![RUN],
            receipts: Some(vec![receipt()]),
        };
        (journal, f, handoff)
    }

    #[test]
    fn incomplete_coverage_markers_fall_back_and_never_predict() {
        let gaps: &[(&str, fn(&mut Fixture))] = &[
            ("evidence requires verification", |f| f.marker = Marker::RequiresVerification),
            ("evidence blocked", |f| f.marker = Marker::Blocked),
            ("no runs", |f| f.runs.clear()),
            ("extra unrequired run", |f| f.runs.push(RUN)),
            ("receipts unavailable", |f| f.receipts = None),
            ("no receipts", |f| f.receipts = Some(vec![])),
            ("duplicate receipt", |f| f.receipts = Some(vec![receipt(), receipt()])),
            ("expired receipt", |f| {
                f.receipts = Some(vec![gate::Receipt { valid_until_ms: 100, ..receipt() }])
            }),
            ("receipt not yet checked", |f| {
                f.receipts = Some(vec![gate::Receipt { checked_ms: 101, ..receipt() }])
            }),
            ("nonzero exit", |f| {
                f.receipts = Some(vec![gate::Receipt { exit_code: 1, ..receipt() }])
            }),
        ];
        for (name, gap) in gaps {
            // Pending review (no verdict yet), then an unauthenticated advisory.
            for advisory_first in [false, true] {
                let mut db = Connection::open_in_memory().unwrap();
                let (mut journal, mut f, h) = fixture(&mut db);
                gap(&mut f);
                if advisory_first {
                    assert_eq!(
                        journal.receive(Some(&f.assignment), review::Event::Advisory),
                        Err(review::Reject::FormalReviewRequired)
                    );
                }
                let mut store = Store::default();
                let got = evaluate(&f, &mut store, Some(&mut journal), &h);
                assert_eq!(got, FALLBACK, "{name} (advisory_first={advisory_first})");
                assert_eq!(store.failures, 0, "{name}");
            }
        }
    }

    #[test]
    fn complete_coverage_alone_is_still_only_the_fallback() {
        // Control: with full evidence the answer is the same fallback, so the
        // gaps above are not what makes it conservative, and no vote is implied.
        let mut db = Connection::open_in_memory().unwrap();
        let (mut journal, f, h) = fixture(&mut db);
        let mut store = Store::default();
        assert_eq!(evaluate(&f, &mut store, Some(&mut journal), &h), FALLBACK);
        assert_eq!(store.failures, 0);
    }

    #[test]
    fn missing_journal_with_incomplete_coverage_is_conservative() {
        for marker in [Marker::RequiresVerification, Marker::Blocked] {
            let mut db = Connection::open_in_memory().unwrap();
            let (_, mut f, h) = fixture(&mut db);
            f.marker = marker;
            f.receipts = None;
            let mut store = Store::default();
            assert_eq!(evaluate(&f, &mut store, None, &h), Decision::Blocked(Reason::Storage));
            assert_eq!(store.failures, 0);
        }
    }

    #[test]
    fn confirmed_failure_is_still_delivered_beside_incomplete_coverage() {
        let mut db = Connection::open_in_memory().unwrap();
        let (mut journal, mut f, h) = fixture(&mut db);
        f.marker = Marker::Failed;
        f.receipts = None;
        f.runs.clear();
        let mut store = Store::default();
        let got = evaluate(&f, &mut store, Some(&mut journal), &h);
        assert_eq!(got, Decision::Blocked(Reason::Failed));
        assert_eq!(store.failures, 1);
    }

    #[test]
    fn incomplete_or_changed_artifact_manifest_retires_the_handoff() {
        let changes: &[(&str, fn(&mut Fixture))] = &[
            ("dropped manifest", |f| f.assignment.artifacts.clear()),
            ("extra artifact", |f| {
                let mut extra = manifest();
                extra.push(Artifact::verify("zzz", "other", DIGEST, 6, b"HELLO\n").unwrap());
                f.assignment.artifacts = extra;
            }),
            ("renamed artifact", |f| {
                f.assignment.artifacts =
                    vec![Artifact::verify("message.build", "message.lower", DIGEST, 6, b"HELLO\n").unwrap()]
            }),
        ];
        for (name, change) in changes {
            let mut db = Connection::open_in_memory().unwrap();
            let (mut journal, mut f, h) = fixture(&mut db);
            change(&mut f);
            let mut store = Store::default();
            assert_eq!(evaluate(&f, &mut store, Some(&mut journal), &h), FALLBACK, "{name}");
            assert_eq!(store.failures, 0, "{name}");
            assert_eq!(journal.observe(Some(&h.assignment)), Err(review::Reject::Revoked), "{name}");
        }
    }

    #[test]
    fn unordered_duplicate_or_oversized_manifest_cannot_be_issued() {
        let one = manifest()[0].clone();
        let cases: Vec<Vec<Artifact>> = vec![vec![one.clone(), one.clone()], vec![one; 257]];
        for artifacts in cases {
            let mut db = Connection::open_in_memory().unwrap();
            db.execute_batch(review::JOURNAL_V1).unwrap();
            let mut journal = review::ReviewHost::recover(&mut db, scope()).unwrap();
            let live = assignment(artifacts);
            let deadline = Instant::now() + Duration::from_secs(60);
            let request = journal.reserve(&live.worker, &live.reviewer, deadline).unwrap();
            assert_eq!(
                journal.issue(request, Some(live)).err(),
                Some(review::Reject::InvalidArtifact)
            );
        }
    }
}
