// Included only inside the pinned execution::tests module in the scratch crate.
mod handoff {
    use super::*;
    use crate::evidence as ev;
    use std::time::{Duration, UNIX_EPOCH};

    pub(super) const CHECK: &str = "core.test";
    pub(super) const SCOPE: ev::Scope<'static> = ev::Scope {
        project: "one",
        trust_domain: "fixture",
    };

    // Only the controlled process's single captured output is available for reuse.
    pub(super) struct Output(pub(super) Option<Vec<u8>>);

    impl ev::BlobStore for Output {
        fn read(
            &mut self,
            scope: ev::Scope<'_>,
            key: &str,
            size: u64,
        ) -> Result<Option<Vec<u8>>, ev::BlobError> {
            assert_eq!(scope, SCOPE);
            assert_eq!(key, ev::sha256(b"artifact"));
            assert_eq!(size, 8);
            Ok(self.0.clone())
        }

        fn inventory(
            &mut self,
            _: ev::Scope<'_>,
            _: usize,
        ) -> Result<Vec<(String, u64)>, ev::BlobError> {
            panic!("unexpected inventory")
        }

        fn replace(
            &mut self,
            _: ev::Scope<'_>,
            _: &str,
            _: &[u8],
            _: &[&str],
        ) -> Result<(), ev::BlobError> {
            panic!("unexpected write")
        }
    }

    fn run(source: &'static str, with_receipt: bool) {
        let (plan, fixture) = Fixture::new(source);
        let storage = fixture.store.clone();
        let mut pilot = fixture.pilot();
        let pending = pilot.execute(request(&plan)).unwrap();
        let wire = pending.result().to_vec();
        let good = source == GOOD;
        assert_eq!(wire.len(), if good { 1331 } else { 1246 });
        let captured = storage.borrow().out.clone();
        if good {
            assert_eq!(captured.as_slice(), b"artifact");
        } else {
            assert_eq!(captured.as_slice(), br#"{"outcome":"passed"}"#);
        }

        // Derive current inputs from the test recipe independently of the wire result.
        let tree = ev::sha256(source.as_bytes());
        let empty = ev::sha256(b"");
        let tool = ev::sha256(b"/usr/bin/printf");
        let recipe = ev::sha256(b"print source v1");
        let inputs = ev::Inputs {
            source_tree: &tree,
            dependencies: &empty,
            environment: &empty,
            toolchain: &tool,
            flags: &empty,
            recipe: &recipe,
        };
        let mut cache = ev::BlobCache::new(Output(good.then_some(captured)), 1, 64);

        let mut evaluate = |bytes: &[u8], receipt: Option<&Evidence<'_>>| {
            assert_eq!(bytes, wire.as_slice());
            assert_eq!(receipt.is_some(), with_receipt);
            let mut runs = BTreeMap::new();
            if let Some(p) = receipt {
                assert_eq!((p.project, p.trust_domain), (SCOPE.project, SCOPE.trust_domain));
                assert_eq!(p.plan_binding, SCOPE.binding(&plan));
                assert_eq!(p.check_id, CHECK);
                assert_eq!(p.head_generation, 7);
                assert_eq!(p.exit_code, if good { 0 } else { 1 });
                assert_eq!(p.result_binding, SCOPE.binding(bytes));
                runs.insert(p.check_id, ev::Attestation {
                    executor: p.executor,
                    run_id: p.run_id,
                    result_binding: p.result_binding.into(),
                    dependencies: p.dependencies.clone(),
                });
            }
            let cost = ev::Cost { read_ms: 1, verify_ms: 1, recompute_ms: 12 };
            let context = ev::Trust {
                scope: SCOPE,
                current_plan: Some(SCOPE.plan_binding(&plan).unwrap()),
                now: UNIX_EPOCH + Duration::from_millis(START + 16),
                head_generation: 7,
                inputs: BTreeMap::from([(CHECK, inputs)]),
                runs,
                costs: BTreeMap::from([(CHECK, cost)]),
                approval: None,
            };
            let result = ev::evaluate(&plan, &[bytes], &context, &mut cache).unwrap();
            let d = &result.decision;
            let reuse = with_receipt && good;
            let blocked = with_receipt && !good;
            assert_eq!(d["status"], if blocked { "blocked" } else { "requires_verification" });
            assert_eq!(result.aggregate.is_some(), reuse);
            assert_eq!(result.components.len(), usize::from(reuse));
            assert_eq!(result.components.contains_key(CHECK), reuse);
            assert_eq!(cache.stats().hits, u64::from(reuse));
            assert_eq!(d["reused"], if reuse { json!([CHECK]) } else { json!([]) });
            assert_eq!(d["invalidated"], if blocked { json!([CHECK]) } else { json!([]) });
            assert_eq!(d["missing"], if with_receipt { json!([]) } else { json!([CHECK]) });
            let reason = if !with_receipt {
                "No independent executor attestation"
            } else if good {
                "No current independent aggregate approval"
            } else {
                "Authenticated required check failed"
            };
            assert_eq!(d["reasons"], json!([reason]));
        };

        if with_receipt {
            pending.handoff(&wire, |original, p| evaluate(original, Some(p))).unwrap();
        } else {
            drop(pending);
            evaluate(&wire, None);
        }
    }

    #[test]
    fn success_without_approval() {
        run(GOOD, true);
    }

    #[test]
    fn failure_despite_stdout_pass_claim() {
        run(BAD, true);
    }

    #[test]
    fn untrusted_pass_bytes_without_attestation() {
        run(GOOD, false);
    }
}
