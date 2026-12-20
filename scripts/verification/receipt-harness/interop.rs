// Synthetic observations only. This module runs inside T217's private tests.
mod interop {
    use super::handoff::{Output, CHECK, SCOPE};
    use super::{request, Fixture, GOOD};
    use crate::{eligibility as gate, evidence as ev};
    use gate::{Decision, Reason};
    use serde::Deserialize;
    use serde_json::{json, Value};
    use std::collections::BTreeMap;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Scenario<'a> {
        project: &'a str,
        trust_domain: &'a str,
        repository: &'a str,
        source_revision: &'a str,
        base_revision: &'a str,
        integration_candidate: &'a str,
        head_generation: u64,
        policy: &'a str,
        check_id: &'a str,
        artifact_id: &'a str,
        artifact: &'a str,
        clock_ms: u64,
        executor: &'a str,
        run_id: &'a str,
        executor_principal: &'a str,
        worker: &'a str,
        reviewer: &'a str,
        approver: &'a str,
    }

    #[derive(Clone, Copy)]
    struct Snapshot<'a> {
        live: gate::Current<'a>,
        policy: gate::Policy<'a>,
        receipt: gate::Receipt<'a>,
        evidence: gate::Evidence<'a>,
        review: gate::FormalReview<'a>,
        approval: Option<gate::Approval<'a>>,
    }

    impl gate::Host for Snapshot<'_> {
        fn current(&self) -> Option<gate::Current<'_>> { Some(self.live) }
        fn policy(&self) -> Option<gate::Policy<'_>> { Some(self.policy) }
        fn receipts(&self) -> Option<&[gate::Receipt<'_>]> {
            Some(std::slice::from_ref(&self.receipt))
        }
        fn evidence(&self) -> gate::Evidence<'_> { self.evidence }
        fn reviews(&self) -> gate::Reviews<'_> {
            gate::Reviews::Passes(std::slice::from_ref(&self.review))
        }
        fn approval(&self) -> Option<gate::Approval<'_>> { self.approval }
    }

    // Each observation has its own in-memory cell. No durable storage is implied.
    struct Cell<'a>(gate::Target<'a>, gate::History);

    impl gate::Storage for Cell<'_> {
        fn update(
            &mut self,
            target: &gate::Target<'_>,
            transition: impl FnOnce(gate::History) -> gate::History,
        ) -> Result<gate::History, gate::Unavailable> {
            assert!(self.0 == *target);
            self.1 = transition(self.1);
            Ok(self.1)
        }
    }

    fn observe(host: Snapshot<'_>, expected: Decision) {
        let mut cell = Cell(host.live.target, gate::History::Empty);
        assert_eq!(gate::evaluate(&host, &mut cell, None), expected);
        assert_eq!(cell.1, if expected == Decision::ShadowReady {
            gate::History::Predicted
        } else {
            gate::History::Empty
        });
    }

    fn project<'a>(
        result: &'a ev::Evaluation,
        target: gate::Target<'a>,
        runs: &'a [gate::Attestation<'a>],
    ) -> gate::Evidence<'a> {
        let d = &result.decision;
        match (d["status"].as_str(), result.aggregate.as_deref()) {
            (Some("ready"), Some(aggregate))
                if d["reused"] == json!([CHECK]) && result.components.contains_key(CHECK) =>
                gate::Evidence::Ready(gate::Binding { target, aggregate }, runs),
            (Some("blocked"), _) => gate::Evidence::Blocked,
            _ => gate::Evidence::RequiresVerification,
        }
    }

    fn at(ms: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_millis(ms)
    }

    #[derive(PartialEq)]
    enum Case { Match, Artifact, Expiry, Approval }

    fn exercise(case: Case) {
        let mock: Scenario<'_> = serde_json::from_str(include_str!("interop.json")).unwrap();
        let (plan, fixture) = Fixture::new(GOOD);
        let grant = fixture.grant.clone();
        let captured = fixture.store.clone();
        let clock = fixture.clock.clone();
        let plan_doc: Value = serde_json::from_slice(&plan).unwrap();
        let policy = ev::sha256(mock.policy.as_bytes());
        let plan_binding = SCOPE.binding(&plan);
        let target = gate::Target {
            scope: gate::Scope {
                project: mock.project, trust_domain: mock.trust_domain, repository: mock.repository,
            },
            branch: "fixture", base_branch: "main",
            source_revision: mock.source_revision, base_revision: mock.base_revision,
            integration_candidate: mock.integration_candidate, policy_revision: &policy,
            head_generation: mock.head_generation, plan_binding: &plan_binding,
        };
        assert_eq!((mock.project, mock.trust_domain), (SCOPE.project, SCOPE.trust_domain));
        assert_eq!(plan_doc["repository"], mock.repository);
        assert_eq!(plan_doc["source_revision"], mock.source_revision);
        assert_eq!(plan_doc["base_revision"], mock.base_revision);
        assert_eq!(plan_doc["integration_candidate"], mock.integration_candidate);
        assert_eq!(plan_doc["policy_revision"], policy);
        assert_eq!(plan_doc["required_checks"][0]["required_artifacts"], json!([mock.artifact_id]));
        assert_eq!(plan_doc["required_checks"][0]["check_id"], mock.check_id);
        assert_eq!(mock.check_id, CHECK);

        // The synthetic grant directory supplies a principal before the process runs.
        // A wire executor label alone never selects an identity.
        assert_eq!((grant.run.executor.as_str(), grant.run.run_id.as_str()),
                   (mock.executor, mock.run_id));
        assert_ne!(mock.executor_principal, mock.executor);
        let mut pilot = fixture.pilot();
        let pending = pilot.execute(request(&plan)).unwrap();
        let wire = pending.result().to_vec();
        clock.set(mock.clock_ms);
        pending.handoff(&wire, |bytes, p| {
            let (completed, expires) = ev::interop_window(bytes, SCOPE);
            let until = u64::try_from(expires.duration_since(UNIX_EPOCH).unwrap().as_millis()).unwrap();
            assert_eq!(completed, at(p.completed_ms));
            assert_eq!(expires, at(grant.expires_ms));
            assert_eq!(p.checked_ms, mock.clock_ms);
            assert_eq!((p.executor, p.run_id), (mock.executor, mock.run_id));
            assert_eq!(p.result_binding, SCOPE.binding(bytes));
            let receipt = gate::Receipt {
                project: p.project, trust_domain: p.trust_domain, head_generation: p.head_generation,
                plan_binding: p.plan_binding, executor_principal: mock.executor_principal,
                exit_code: p.exit_code, completed_ms: p.completed_ms, checked_ms: p.checked_ms,
                valid_until_ms: until,
                run: gate::Attestation {
                    check_id: p.check_id, executor: p.executor, run_id: p.run_id,
                    result_binding: p.result_binding, dependencies: p.dependencies,
                },
            };

            let measurements = &grant.expected;
            let inputs = ev::Inputs {
                source_tree: &measurements.source_tree, dependencies: &measurements.dependencies,
                environment: &measurements.environment, toolchain: &measurements.toolchain,
                flags: &measurements.flags, recipe: &measurements.recipe,
            };
            let mut context = ev::Trust {
                scope: SCOPE, current_plan: Some(SCOPE.plan_binding(&plan).unwrap()),
                now: at(mock.clock_ms), head_generation: mock.head_generation,
                inputs: BTreeMap::from([(CHECK, inputs)]),
                runs: BTreeMap::from([(p.check_id, ev::Attestation {
                    executor: p.executor, run_id: p.run_id,
                    result_binding: p.result_binding.to_owned(), dependencies: p.dependencies.clone(),
                })]),
                costs: BTreeMap::from([(CHECK, ev::Cost {
                    read_ms: 1, verify_ms: 1, recompute_ms: 12,
                })]),
                approval: None,
            };
            let mut output = captured.borrow().out.clone();
            assert_eq!(output.as_slice(), mock.artifact.as_bytes());
            let evaluate = |ctx: &ev::Trust<'_>, data: &[u8]| {
                let mut cache = ev::BlobCache::new(Output(Some(data.to_vec())), 1, 64);
                ev::evaluate(&plan, &[bytes], ctx, &mut cache).unwrap()
            };
            let first = evaluate(&context, &output);
            assert_eq!(first.decision["status"], "requires_verification");
            assert_eq!(first.decision["reused"], json!([CHECK]));
            let aggregate = first.aggregate.as_deref().unwrap();
            let run = &context.runs[CHECK];
            let runs = [gate::Attestation {
                check_id: CHECK, executor: run.executor, run_id: run.run_id,
                result_binding: &run.result_binding, dependencies: &run.dependencies,
            }];
            let worker = gate::Actor {
                principal: mock.worker, account: "w", thread: "author", session: "s1",
                generation: 1, provider: gate::Provider::Codex,
            };
            let reviewer = gate::Actor {
                principal: mock.reviewer, account: "r", thread: "review", session: "s2",
                generation: 1, provider: gate::Provider::Claude,
            };
            let record = gate::Record {
                binding: gate::Binding { target, aggregate }, worker,
                issued_ms: mock.clock_ms, valid_until_ms: until,
            };
            let mut host = Snapshot {
                live: gate::Current {
                    target, worker, now_ms: mock.clock_ms, ci: gate::Ci::Existing, shadow_enabled: true,
                },
                policy: gate::Policy {
                    revision: &policy, plan_binding: &plan_binding, required: &[CHECK],
                    minimum_reviews: 1, cross_provider: true,
                },
                receipt, evidence: project(&first, target, &runs),
                review: gate::FormalReview { record, reviewer }, approval: None,
            };
            observe(host, Decision::RequireExistingCi(Reason::Evidence));

            // A second, distinct mock record is the only approval supplied to both evaluators.
            let mut approval = gate::Approval { record, principal: mock.approver };
            match case {
                Case::Match => {}
                Case::Artifact => output[0] ^= 1,
                Case::Expiry => host.live.now_ms = until,
                Case::Approval => approval.record.binding.aggregate = &policy,
            }
            context.now = at(host.live.now_ms);
            context.approval = Some(ev::Approval {
                aggregate: approval.record.binding.aggregate.to_owned(),
                valid_until: at(approval.record.valid_until_ms),
            });
            let final_eval = evaluate(&context, &output);
            host.approval = Some(approval);
            host.evidence = project(&final_eval, target, &runs);
            if case != Case::Match {
                let reason = match case {
                    Case::Artifact => "Required artifact missing or corrupt",
                    Case::Expiry => "Result outside validity interval",
                    Case::Approval => "No current independent aggregate approval",
                    Case::Match => unreachable!(),
                };
                assert_eq!(final_eval.decision["reasons"], json!([reason]));
                observe(host, Decision::RequireExistingCi(Reason::Evidence));
                return;
            }
            assert_eq!(final_eval.decision["status"], "ready");
            assert_eq!(final_eval.aggregate.as_deref(), Some(aggregate));
            observe(host, Decision::ShadowReady);
            controls(host);
        }).unwrap();
    }

    fn controls(host: Snapshot<'_>) {
        // Change just one independently supplied field in each fresh observation.
        let mut other = host;
        other.live.target.scope.repository = "other/project";
        observe(other, Decision::RequireExistingCi(Reason::Evidence));
        other = host;
        other.policy.revision = host.live.target.plan_binding;
        observe(other, Decision::Blocked(Reason::Policy));
        other = host;
        other.receipt.run.result_binding = host.live.target.policy_revision;
        observe(other, Decision::RequireExistingCi(Reason::Receipts));
        other = host;
        other.receipt.executor_principal = host.live.worker.principal;
        observe(other, Decision::RequireExistingCi(Reason::Receipts));
        other = host;
        other.receipt.valid_until_ms = host.live.now_ms;
        observe(other, Decision::RequireExistingCi(Reason::Receipts));
        other = host;
        other.receipt.checked_ms += 1;
        observe(other, Decision::RequireExistingCi(Reason::Receipts));
        other = host;
        other.approval = None;
        observe(other, Decision::RequireExistingCi(Reason::Approval));
    }

    #[test]
    fn complete_mock_chain_and_target_controls() { exercise(Case::Match); }

    #[test]
    fn artifact_drift() { exercise(Case::Artifact); }

    #[test]
    fn exclusive_expiry() { exercise(Case::Expiry); }

    #[test]
    fn different_approval_aggregate() { exercise(Case::Approval); }
}
