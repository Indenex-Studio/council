// Included only inside T217's private Linux tests. No runtime mock mode.
mod bridge_tests {
    use super::handoff::{Output, CHECK, SCOPE};
    use super::{request, Fixture, BAD, GOOD, START};
    use crate::bridge::{evaluate, Candidate, Observations, Run, Verdict};
    use crate::{eligibility as gate, evidence as ev};
    use std::collections::BTreeMap;
    use Verdict::*;

    const WORKER: gate::Actor<'static> = gate::Actor {
        principal: "mock-worker", account: "w", thread: "author", session: "s1",
        generation: 1, provider: gate::Provider::Codex,
    };
    const REVIEWER: gate::Actor<'static> = gate::Actor {
        principal: "mock-reviewer", account: "r", thread: "review", session: "s2",
        generation: 1, provider: gate::Provider::Claude,
    };
    // Fixed independently of the submitted bytes, for T217's exact GOOD
    // fixture and generation 7. Never approve a digest returned by the bridge.
    const APPROVED: &str =
        "sha256:f02a77bbd65d21d3792ba6d2d088e27e8270b6d2c6b8e739055386cf2bfdaa46";

    // One synthetic transaction per case. Crash durability has separate selectors.
    #[derive(Default)]
    struct Store {
        transition: Option<gate::History>,
        lose_ack: bool,
    }

    impl gate::Storage for Store {
        fn update<'a>(
            &'a mut self,
            target: &gate::Target<'a>,
            _: gate::Change,
            apply: impl FnOnce(gate::Snapshot<'a>) -> Result<gate::History, gate::Unavailable>,
        ) -> Result<gate::Checkpoint<'a>, gate::Unavailable> {
            assert!(self.transition.is_none());
            let host = gate::Checkpoint { scope: target.scope, epoch: 17, revision: 1 };
            let journal = gate::Checkpoint { scope: target.scope, epoch: 17, revision: 1 };
            self.transition = Some(apply(gate::Snapshot {
                host, journal, history: gate::History::Unseen,
            })?);
            if self.lose_ack {
                return Err(gate::Unavailable);
            }
            Ok(gate::Checkpoint { revision: 2, ..host })
        }
    }

    #[test]
    fn bare_envelopes_without_capabilities() {
        let plan = include_bytes!("plan.json").as_slice();
        let result = include_bytes!("result.json").as_slice();
        let deferred = include_bytes!("deferred.json").as_slice();
        let claim: &[u8] = br#"{"trusted":true,"approval":true,"outcome":"passed","log":"SECRET"}"#;
        let mut cache = ev::BlobCache::new(Output(None), 1, 64);
        let mut store = Store::default();
        for (wire, bytes) in [(plan, result), (deferred, claim), (plan, claim)] {
            let candidate = Candidate { plan: wire, results: &[bytes] };
            assert_eq!(evaluate(candidate, None, &mut cache, &mut store), ExistingCiRequired);
        }

        // Actual T214 v1 plan, independently pinned on the host. The T199
        // sample result cannot supply a missing grant, even with extra claims.
        assert!(SCOPE.plan_binding(plan).is_ok());
        assert!(ev::bridge_window(result, SCOPE).is_some());
        let doc: serde_json::Value = serde_json::from_slice(plan).unwrap();
        let ids: Vec<_> = doc["required_checks"].as_array().unwrap().iter()
            .map(|check| check["check_id"].as_str().unwrap()).collect();
        assert_eq!(ids.len(), 10);
        let binding = SCOPE.binding(plan);
        let target = gate::Target {
            scope: gate::Scope {
                project: SCOPE.project, trust_domain: SCOPE.trust_domain,
                repository: doc["repository"].as_str().unwrap(),
            },
            branch: "fixture", base_branch: "main", head_generation: 7,
            source_revision: doc["source_revision"].as_str().unwrap(),
            base_revision: doc["base_revision"].as_str().unwrap(),
            integration_candidate: doc["integration_candidate"].as_str().unwrap(),
            policy_revision: doc["policy_revision"].as_str().unwrap(), plan_binding: &binding,
        };
        let host = Observations {
            plan,
            current: gate::Current {
                target, worker: WORKER, now_ms: START + 16, ci: gate::Ci::Existing,
                shadow_enabled: true,
            },
            policy: gate::Policy {
                revision: target.policy_revision, plan_binding: &binding, required: &ids,
                minimum_reviews: 1, cross_provider: true,
            },
            reviews: gate::Reviews::Unknown, approval: None, runs: BTreeMap::new(),
        };
        let candidate = Candidate { plan, results: &[result, claim] };
        assert_eq!(evaluate(candidate, Some(host), &mut cache, &mut store), ExistingCiRequired);
        assert_eq!(store.transition, None);
        for (verdict, wire) in [
            (ExistingCiRequired, r#""existing_ci_required""#),
            (Blocked, r#""blocked""#),
            (ShadowReady, r#""shadow_ready""#),
        ] {
            assert_eq!(serde_json::to_string(&verdict).unwrap(), wire);
        }
    }

    #[derive(Clone, Copy, PartialEq, Debug)]
    enum Case {
        Match, Omit, Extra, Edit, PlanEdit, Revoke, WrongRun, WrongExpiry, WrongGeneration,
        NoApproval, SamePrincipal, LostAck, CiFailure,
    }

    fn observe(source: &'static str, case: Case) -> (Verdict, Option<gate::History>) {
        let (plan, fixture) = Fixture::new(source);
        let grant = fixture.grant.clone();
        let clock = fixture.clock.clone();
        let revoked = fixture.revoked.clone();
        let output = fixture.store.clone();
        let mut pilot = fixture.pilot();
        let pending = pilot.execute(request(&plan)).unwrap();
        let mut supplied = pending.result().to_vec();
        clock.set(START + 16);
        revoked.set(case == Case::Revoke);
        let mut cache = ev::BlobCache::new(Output(Some(output.borrow().out.clone())), 1, 64);

        let head = (if source == GOOD { "a" } else { "d" }).repeat(40);
        let base = "b".repeat(40);
        let candidate_sha = (if source == GOOD { "c" } else { "e" }).repeat(40);
        let target = gate::Target {
            scope: gate::Scope {
                project: SCOPE.project, trust_domain: SCOPE.trust_domain,
                repository: "example/project",
            },
            branch: "fixture", base_branch: "main",
            source_revision: &head, base_revision: &base, integration_candidate: &candidate_sha,
            policy_revision: &grant.policy_revision, plan_binding: &grant.run.plan_binding,
            head_generation: if case == Case::WrongGeneration { 8 } else { 7 },
        };
        let record = gate::Record {
            binding: gate::Binding { target, aggregate: APPROVED }, worker: WORKER,
            issued_ms: START + 16, valid_until_ms: grant.expires_ms,
        };
        let reviews = [gate::FormalReview { record, reviewer: REVIEWER }];
        let approval = gate::Approval {
            record, principal: if case == Case::SamePrincipal { WORKER.principal } else { "owner" },
        };
        let measured = &grant.expected;
        let run = Run {
            pending, executor: "fixture", principal: "mock-runner-17",
            run_id: if case == Case::WrongRun { "different" } else { "one" },
            expires_ms: grant.expires_ms + if case == Case::WrongExpiry { 1 } else { 0 },
            inputs: ev::Inputs {
                source_tree: &measured.source_tree, dependencies: &measured.dependencies,
                environment: &measured.environment, toolchain: &measured.toolchain,
                flags: &measured.flags, recipe: &measured.recipe,
            },
            cost: Some(ev::Cost { read_ms: 1, verify_ms: 1, recompute_ms: 12 }),
        };
        let ci = if case == Case::CiFailure {
            gate::Ci::Failed(gate::ConfirmedFailure(target))
        } else {
            gate::Ci::Existing
        };
        let host = Observations {
            plan: &plan,
            current: gate::Current {
                target, worker: WORKER, now_ms: clock.get(), ci, shadow_enabled: true,
            },
            policy: gate::Policy {
                revision: target.policy_revision, plan_binding: target.plan_binding,
                required: &[CHECK], minimum_reviews: 1, cross_provider: true,
            },
            reviews: gate::Reviews::Passes(&reviews),
            approval: (case != Case::NoApproval && source == GOOD).then_some(approval),
            runs: if case == Case::CiFailure { BTreeMap::new() }
                  else { BTreeMap::from([(CHECK, run)]) },
        };
        let mut proposed = plan.clone();
        if case == Case::PlanEdit { proposed.push(b' '); }
        if case == Case::Edit { supplied.push(b' '); }
        let results = match case {
            Case::Omit | Case::CiFailure => vec![],
            Case::Extra => vec![supplied.as_slice(), supplied.as_slice(), b"malformed".as_slice()],
            _ => vec![supplied.as_slice()],
        };
        let candidate = Candidate { plan: &proposed, results: &results };
        let mut store = Store { lose_ack: case == Case::LostAck, ..Store::default() };
        let verdict = evaluate(candidate, Some(host), &mut cache, &mut store);
        (verdict, store.transition)
    }

    #[test]
    fn complete_authenticated_batch() {
        assert_eq!(observe(GOOD, Case::Match), (ShadowReady, Some(gate::History::Predicted)));
    }

    #[test]
    fn altered_incomplete_or_duplicate_submission() {
        for case in [Case::Edit, Case::PlanEdit, Case::Omit, Case::Extra] {
            assert_eq!(observe(GOOD, case), (ExistingCiRequired, None), "{case:?}");
        }
    }

    #[test]
    fn revoked_or_wrong_grant() {
        for case in [Case::Revoke, Case::WrongRun, Case::WrongExpiry, Case::WrongGeneration] {
            assert_eq!(observe(GOOD, case), (ExistingCiRequired, None), "{case:?}");
        }
        assert_eq!(observe(BAD, Case::Revoke), (ExistingCiRequired, None));
    }

    #[test]
    fn missing_or_nonindependent_approval() {
        for case in [Case::NoApproval, Case::SamePrincipal] {
            assert_eq!(observe(GOOD, case), (ExistingCiRequired, None), "{case:?}");
        }
    }

    #[test]
    fn authenticated_failure_survives_omission() {
        for case in [Case::Match, Case::Omit, Case::Extra, Case::PlanEdit] {
            assert_eq!(observe(BAD, case), (Blocked, Some(gate::History::Failed)), "{case:?}");
        }
    }

    #[test]
    fn independent_failure_survives_missing_results() {
        assert_eq!(observe(GOOD, Case::CiFailure), (Blocked, Some(gate::History::Failed)));
    }

    #[test]
    fn lost_ack_never_predicts() {
        assert_eq!(observe(GOOD, Case::LostAck), (Blocked, Some(gate::History::Predicted)));
    }
}
