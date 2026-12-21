//! Offline regression eligibility_6: incomplete dependency closure and
//! exclusion binding in plan identity. Test only; nothing here is registered
//! with Council, contacts a service or supplies an approval.
//!
//! Runs the real evidence.rs (T202 plan identity: Scope::binding, plan_binding,
//! evaluate) and eligibility.rs (policy/target plan_binding comparison). The
//! only fixtures are synthetic plan and result bytes. Any plan whose dependency
//! edges or exclusions differ from the independently trusted plan, or whose
//! shape is incomplete, must never be ready and never yield a ShadowReady.
//!
//! Run from the repo root with Rust, a C toolchain and a populated Cargo cache.
//! The scratch directory holds the manifest, lockfile copy and build outputs.
//!
//! ```sh
//! scratch=$(mktemp -d) || exit 1
//! cp scripts/verification/eligibility-review/Cargo.lock "$scratch/"
//! cat > "$scratch/Cargo.toml" <<EOF2
//! [package]
//! name = "council-eligibility-6"
//! version = "0.0.0"
//! edition = "2021"
//! [workspace]
//! [[test]]
//! name = "eligibility_6"
//! path = "$PWD/scripts/verification/regressions/eligibility_6.rs"
//! [dev-dependencies]
//! serde_json = "=1.0.157"
//! sha2 = "=0.10.9"
//! EOF2
//! cargo test --manifest-path "$scratch/Cargo.toml" --offline -j1 --test eligibility_6 -- --test-threads=1
//! ```
#![cfg(test)]
#![allow(dead_code)]

#[path = "../../../src-tauri/src/optimization/eligibility.rs"]
mod eligibility;
#[path = "../../../src-tauri/src/optimization/evidence.rs"]
mod evidence;

use eligibility::{
    Actor, Approval, Binding, Change, Checkpoint, Ci, Current, Decision, Evidence, Host, Policy,
    Provider, Reason, Receipt, Reviews, Snapshot, Storage, Target, Unavailable,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::time::{Duration, UNIX_EPOCH};

const D: &str = "sha256:1111111111111111111111111111111111111111111111111111111111111111";
const SCOPE: evidence::Scope<'static> = evidence::Scope {
    project: "one",
    trust_domain: "trusted",
};
const OTHER_DOMAIN: evidence::Scope<'static> = evidence::Scope {
    project: "one",
    trust_domain: "foreign",
};
const NOW_SECS: u64 = 1_797_676_200; // 2026-12-19T10:30:00Z

struct NullBlobs;

impl evidence::BlobStore for NullBlobs {
    fn inventory(
        &mut self,
        _: evidence::Scope<'_>,
        _: usize,
    ) -> Result<Vec<(String, u64)>, evidence::BlobError> {
        Ok(vec![])
    }
    fn read(
        &mut self,
        _: evidence::Scope<'_>,
        _: &str,
        _: u64,
    ) -> Result<Option<Vec<u8>>, evidence::BlobError> {
        Ok(None)
    }
    fn replace(
        &mut self,
        _: evidence::Scope<'_>,
        _: &str,
        _: &[u8],
        _: &[&str],
    ) -> Result<(), evidence::BlobError> {
        Ok(())
    }
}

fn check(id: &str, deps: Value) -> Value {
    json!({
        "check_id": id, "input_fingerprint": D, "recipe_version": "1",
        "platform": "linux-x86_64", "dependencies": deps,
        "required_artifacts": [], "selection_reason": "Source changed"
    })
}

fn exclusions() -> Value {
    json!([{"check_id": "docs", "reason": "No documentation changed"}])
}

/// The independently trusted plan: test depends on build; docs is excluded.
fn plan(test_deps: Value, excluded: Value) -> Value {
    json!({
        "schema_version": 1, "repository": "example/project",
        "source_revision": "a".repeat(40), "base_revision": "b".repeat(40),
        "integration_candidate": "c".repeat(40), "policy_revision": D,
        "required_checks": [check("build", json!([])), check("test", test_deps)],
        "exclusions": excluded
    })
}

fn trusted() -> Value {
    plan(json!(["build"]), exclusions())
}

fn result(id: &str) -> Value {
    let mut r = trusted();
    let obj = r.as_object_mut().unwrap();
    obj.remove("required_checks");
    obj.remove("exclusions");
    obj.extend(
        check(id, json!([]))
            .as_object()
            .unwrap()
            .iter()
            .filter(|(k, _)| ["check_id", "input_fingerprint", "recipe_version", "platform"].contains(&k.as_str()))
            .map(|(k, v)| (k.clone(), v.clone())),
    );
    obj.extend(
        json!({
            "actual_inputs": {"source_tree": D, "dependencies": D, "environment": D,
                              "toolchain": D, "flags": D, "recipe": D},
            "provenance": {"executor": "fixture", "run_id": format!("run-{id}")},
            "outcome": "passed", "artifacts": [], "duration_ms": 1,
            "completed_at": "2026-12-19T10:00:00Z", "valid_until": "2026-12-19T11:00:00Z",
            "failure": null
        })
        .as_object()
        .unwrap()
        .clone(),
    );
    r
}

fn inputs() -> evidence::Inputs<'static> {
    evidence::Inputs {
        source_tree: D,
        dependencies: D,
        environment: D,
        toolchain: D,
        flags: D,
        recipe: D,
    }
}

fn raw(v: &Value) -> Vec<u8> {
    v.to_string().into_bytes()
}

struct Authority {
    results: Vec<Vec<u8>>,
    trust: evidence::Trust<'static>,
}

impl Authority {
    /// Trust derives only from the trusted plan bytes and synthetic runs. The
    /// test attestation records the build component key observed beforehand.
    fn new() -> Self {
        let results = vec![raw(&result("build")), raw(&result("test"))];
        let attest = |id: &'static str, i: usize, dependencies| evidence::Attestation {
            executor: "fixture",
            run_id: if id == "build" { "run-build" } else { "run-test" },
            result_binding: SCOPE.binding(&results[i]),
            dependencies,
        };
        let mut trust = evidence::Trust {
            scope: SCOPE,
            now: UNIX_EPOCH + Duration::from_secs(NOW_SECS),
            current_plan: Some(SCOPE.plan_binding(&raw(&trusted())).unwrap()),
            head_generation: 1,
            inputs: BTreeMap::from([("build", inputs()), ("test", inputs())]),
            runs: BTreeMap::from([("build", attest("build", 0, BTreeMap::new()))]),
            costs: BTreeMap::new(),
            approval: None,
        };
        let build = evidence::evaluate(
            &raw(&trusted()),
            &[&results[0]],
            &trust,
            &mut evidence::BlobCache::new(NullBlobs, 2, 5),
        )
        .unwrap();
        assert_eq!(build.components.len(), 1);
        trust.runs.insert("test", attest("test", 1, build.components));
        Self { results, trust }
    }

    fn eval(&self, plan_bytes: &[u8]) -> Result<evidence::Evaluation, &'static str> {
        let refs: Vec<&[u8]> = self.results.iter().map(Vec::as_slice).collect();
        evidence::evaluate(
            plan_bytes,
            &refs,
            &self.trust,
            &mut evidence::BlobCache::new(NullBlobs, 2, 5),
        )
    }

    fn approve(&mut self) {
        let prior = self.eval(&raw(&trusted())).unwrap();
        assert_eq!(prior.decision["status"], "requires_verification");
        self.trust.approval = Some(evidence::Approval {
            aggregate: prior.aggregate.unwrap(),
            valid_until: self.trust.now + Duration::from_secs(60),
        });
        assert_eq!(self.eval(&raw(&trusted())).unwrap().decision["status"], "ready");
    }
}

/// Plans that differ from the trusted one in dependency edges or exclusions.
fn drifted_plans() -> Vec<(&'static str, Value)> {
    vec![
        ("dependency edge dropped", plan(json!([]), exclusions())),
        ("dependency on an unselected check", plan(json!(["build", "docs"]), exclusions())),
        ("dependency on an unknown check", plan(json!(["ghost"]), exclusions())),
        ("exclusion dropped", plan(json!(["build"]), json!([]))),
        (
            "exclusion reason rewritten",
            plan(json!(["build"]), json!([{"check_id": "docs", "reason": "Quietly skipped"}])),
        ),
        (
            "exclusion swapped for another check",
            plan(json!(["build"]), json!([{"check_id": "lint", "reason": "No documentation changed"}])),
        ),
        (
            "exclusion added",
            plan(
                json!(["build"]),
                json!([
                    {"check_id": "docs", "reason": "No documentation changed"},
                    {"check_id": "lint", "reason": "Not needed"}
                ]),
            ),
        ),
        (
            "required check also excluded",
            plan(
                json!(["build"]),
                json!([{"check_id": "build", "reason": "Not needed"}]),
            ),
        ),
    ]
}

#[test]
fn a_plan_with_drifted_dependencies_or_exclusions_is_never_ready() {
    let mut authority = Authority::new();
    authority.approve();
    for (name, plan) in drifted_plans() {
        let ev = authority.eval(&raw(&plan)).unwrap();
        assert_eq!(ev.decision["status"], "blocked", "{name}: {:?}", ev.decision);
        assert!(ev.aggregate.is_none() && ev.components.is_empty(), "{name}");
    }
    // The approved trusted plan is unaffected by those rejections.
    assert_eq!(authority.eval(&raw(&trusted())).unwrap().decision["status"], "ready");
}

#[test]
fn incomplete_closure_or_exclusion_shape_is_rejected_not_defaulted() {
    let authority = Authority::new();
    let mut cases: Vec<(&str, Value)> = Vec::new();
    let mut no_exclusions = trusted();
    no_exclusions.as_object_mut().unwrap().remove("exclusions");
    cases.push(("exclusions omitted", no_exclusions));
    let mut no_deps = trusted();
    no_deps["required_checks"][1].as_object_mut().unwrap().remove("dependencies");
    cases.push(("dependencies omitted", no_deps));
    cases.push(("duplicate dependency", plan(json!(["build", "build"]), exclusions())));
    cases.push(("dependencies not a list", plan(json!("build"), exclusions())));
    cases.push(("dependencies null", plan(Value::Null, exclusions())));
    cases.push((
        "exclusion without reason",
        plan(json!(["build"]), json!([{"check_id": "docs"}])),
    ));
    cases.push((
        "exclusion with blank reason",
        plan(json!(["build"]), json!([{"check_id": "docs", "reason": " "}])),
    ));
    cases.push((
        "exclusion with extra field",
        plan(
            json!(["build"]),
            json!([{"check_id": "docs", "reason": "No documentation changed", "force": true}]),
        ),
    ));
    cases.push(("exclusions not a list", plan(json!(["build"]), json!({}))));
    for (name, plan) in cases {
        assert!(authority.eval(&raw(&plan)).is_err(), "{name}");
    }
}

#[test]
fn plan_binding_changes_with_every_edge_and_exclusion_and_stays_scoped() {
    let baseline = SCOPE.binding(&raw(&trusted()));
    let mut seen = vec![baseline.clone()];
    for (name, plan) in drifted_plans() {
        let binding = SCOPE.binding(&raw(&plan));
        assert!(!seen.contains(&binding), "{name} reuses another plan's identity");
        seen.push(binding);
    }
    assert_ne!(OTHER_DOMAIN.binding(&raw(&trusted())), baseline);
    assert_eq!(SCOPE.binding(&raw(&trusted())), baseline);
}

#[test]
fn a_wrong_scope_trusted_plan_cannot_ready_the_candidate() {
    let mut authority = Authority::new();
    authority.approve();
    authority.trust.scope = OTHER_DOMAIN;
    let ev = authority.eval(&raw(&trusted())).unwrap();
    assert_ne!(ev.decision["status"], "ready");
    assert!(ev.aggregate.is_none());
}

// Eligibility consumes the same scoped plan binding as an opaque digest.
struct Unreachable;

impl Storage for Unreachable {
    fn update<'a>(
        &'a mut self,
        _: &Target<'a>,
        _: Change,
        _: impl FnOnce(Snapshot<'a>) -> Result<eligibility::History, Unavailable>,
    ) -> Result<Checkpoint<'a>, Unavailable> {
        Err(Unavailable)
    }
}

struct Observation {
    target_plan: String,
    policy_plan: String,
}

const WORKER: Actor<'static> = Actor {
    principal: "author",
    account: "account1",
    thread: "worker",
    session: "s1",
    generation: 1,
    provider: Provider::Codex,
};

impl Observation {
    fn target(&self) -> Target<'_> {
        Target {
            scope: eligibility::Scope {
                project: "one",
                trust_domain: "trusted",
                repository: "example/project",
            },
            branch: "feature",
            base_branch: "main",
            source_revision: "1111111111111111111111111111111111111111",
            base_revision: "2222222222222222222222222222222222222222",
            integration_candidate: "3333333333333333333333333333333333333333",
            policy_revision: D,
            head_generation: 1,
            plan_binding: &self.target_plan,
        }
    }
}

impl Host for Observation {
    fn current(&self) -> Option<Current<'_>> {
        Some(Current {
            target: self.target(),
            worker: WORKER,
            now_ms: 100,
            ci: Ci::Existing,
            shadow_enabled: true,
        })
    }
    fn policy(&self) -> Option<Policy<'_>> {
        Some(Policy {
            revision: D,
            plan_binding: &self.policy_plan,
            required: &["build", "test"],
            minimum_reviews: 1,
            cross_provider: true,
        })
    }
    fn receipts(&self) -> Option<&[Receipt<'_>]> {
        Some(&[])
    }
    fn evidence(&self) -> Evidence<'_> {
        Evidence::Ready(
            Binding {
                target: self.target(),
                aggregate: D,
            },
            &[],
        )
    }
    fn reviews(&self) -> Reviews<'_> {
        Reviews::Unknown
    }
    fn approval(&self) -> Option<Approval<'_>> {
        None
    }
}

fn decide(target_plan: &str, policy_plan: &str) -> Decision {
    let host = Observation {
        target_plan: target_plan.into(),
        policy_plan: policy_plan.into(),
    };
    eligibility::evaluate(&host, &mut Unreachable, None)
}

#[test]
fn eligibility_blocks_a_target_bound_to_a_drifted_plan_in_either_direction() {
    let trusted_binding = SCOPE.binding(&raw(&trusted()));
    // Control: matching bindings pass the plan check and stop later, for missing
    // receipts, so the Policy blocks below are caused by the binding alone.
    assert_eq!(
        decide(&trusted_binding, &trusted_binding),
        Decision::RequireExistingCi(Reason::Receipts)
    );
    for (name, plan) in drifted_plans() {
        let drifted = SCOPE.binding(&raw(&plan));
        assert_eq!(decide(&drifted, &trusted_binding), Decision::Blocked(Reason::Policy), "{name}");
        assert_eq!(decide(&trusted_binding, &drifted), Decision::Blocked(Reason::Policy), "{name}");
    }
    let foreign = OTHER_DOMAIN.binding(&raw(&trusted()));
    assert_eq!(decide(&foreign, &trusted_binding), Decision::Blocked(Reason::Policy));
}
