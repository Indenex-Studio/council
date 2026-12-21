// Test only. run.py mounts this file as a child of T217's own `tests` module so
// that it can drive the genuine Fixture host, controlled printf process and
// Pending::handoff. The pinned T202 evaluator runs only inside that handoff, on
// the original result bytes and the borrowed Evidence. No Evidence is copied
// out of the closure, and no Approval is ever constructed, so nothing here can
// reach "ready". Every expectation is an output of the two pinned files.
//
// `Authority` stands for the independent host T202 requires. Its scope,
// generation, clock and expected measurements are stated here from the fixture
// recipe's constants. None of them is read from a grant, a receipt or Evidence.

use super::super::*;
use super::*;
use crate::evidence as t202;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::os::unix::process::ExitStatusExt;
use std::time::{Duration, UNIX_EPOCH};

const CHECK: &str = "core.test";
const NOW: u64 = START + 12;
const OUTSTANDING: &str = "requires_verification";
const NO_APPROVAL: &str = "No current independent aggregate approval";
const NO_ATTESTATION: &str = "No independent executor attestation";
const NO_RESULT: &str = "No result";
const PREREQUISITE: &str = "Prerequisite requires verification";
const OTHER_REVISION: &str = "Result belongs to a different plan revision";

type Runs<'a> = BTreeMap<&'a str, t202::Attestation<'a>>;

/// Exactly the four Attestation fields, keyed by check, borrowed from the handoff.
fn attest<'e>(e: &Evidence<'e>) -> Runs<'e> {
    let attestation = t202::Attestation {
        executor: e.executor,
        run_id: e.run_id,
        result_binding: e.result_binding.to_owned(),
        dependencies: e.dependencies.clone(),
    };
    BTreeMap::from([(e.check_id, attestation)])
}

/// What the host expects the fixture recipe to measure for one source.
fn measured(source: &str, dependencies: &[u8]) -> Inputs<String> {
    Inputs {
        source_tree: sha(source.as_bytes()),
        dependencies: sha(dependencies),
        environment: sha(b""),
        toolchain: sha(PROGRAM.as_bytes()),
        flags: sha(b""),
        recipe: sha(b"print source v1"),
    }
}

/// Read-only content index over bytes the host holds, as main's assessment.rs uses.
struct Held<'a>(&'a [Vec<u8>]);

impl t202::BlobStore for Held<'_> {
    fn inventory(
        &mut self,
        _: t202::Scope<'_>,
        _: usize,
    ) -> Result<Vec<(String, u64)>, t202::BlobError> {
        Err(t202::BlobError::Unavailable)
    }

    fn read(
        &mut self,
        _: t202::Scope<'_>,
        digest: &str,
        size: u64,
    ) -> Result<Option<Vec<u8>>, t202::BlobError> {
        Ok(self
            .0
            .iter()
            .find(|b| b.len() as u64 == size && t202::sha256(b) == digest)
            .cloned())
    }

    fn replace(
        &mut self,
        _: t202::Scope<'_>,
        _: &str,
        _: &[u8],
        _: &[&str],
    ) -> Result<(), t202::BlobError> {
        Err(t202::BlobError::Unavailable)
    }
}

#[derive(Clone)]
struct Authority {
    project: String,
    trust_domain: String,
    plan: Vec<u8>,
    generation: u64,
    expected: BTreeMap<String, Inputs<String>>,
    blobs: Vec<Vec<u8>>,
}

impl Authority {
    fn new(plan: &[u8], source: &str) -> Self {
        Self {
            project: "one".into(),
            trust_domain: "fixture".into(),
            plan: plan.to_vec(),
            generation: 7,
            expected: BTreeMap::from([(CHECK.to_string(), measured(source, b""))]),
            blobs: vec![b"artifact".to_vec()],
        }
    }

    fn scope(&self) -> t202::Scope<'_> {
        t202::Scope {
            project: &self.project,
            trust_domain: &self.trust_domain,
        }
    }

    fn evaluate<'a>(
        &'a self,
        now_ms: u64,
        plan: &[u8],
        results: &[&[u8]],
        runs: Runs<'a>,
    ) -> t202::Evaluation {
        let scope = self.scope();
        let trust = t202::Trust {
            scope,
            now: UNIX_EPOCH + Duration::from_millis(now_ms),
            current_plan: Some(scope.plan_binding(&self.plan).unwrap()),
            head_generation: self.generation,
            inputs: self
                .expected
                .iter()
                .map(|(id, e)| {
                    let inputs = t202::Inputs {
                        source_tree: &e.source_tree,
                        dependencies: &e.dependencies,
                        environment: &e.environment,
                        toolchain: &e.toolchain,
                        flags: &e.flags,
                        recipe: &e.recipe,
                    };
                    (id.as_str(), inputs)
                })
                .collect(),
            runs,
            costs: self
                .expected
                .keys()
                .map(|id| {
                    let cost = t202::Cost {
                        read_ms: 1,
                        verify_ms: 1,
                        recompute_ms: 10,
                    };
                    (id.as_str(), cost)
                })
                .collect(),
            approval: None,
        };
        let mut cache = t202::BlobCache::new(Held(&self.blobs), 64, 1 << 20);
        t202::evaluate(plan, results, &trust, &mut cache).unwrap()
    }
}

fn expect(
    evaluation: &t202::Evaluation,
    status: &str,
    reasons: &[&str],
    reused: &[&str],
    invalidated: &[&str],
    missing: &[&str],
) {
    let d = &evaluation.decision;
    assert_ne!(d["status"], "ready", "{d}");
    assert_eq!(d["status"], status, "{d}");
    assert_eq!(d["reasons"], json!(reasons), "{d}");
    assert_eq!(d["reused"], json!(reused), "{d}");
    assert_eq!(d["invalidated"], json!(invalidated), "{d}");
    assert_eq!(d["missing"], json!(missing), "{d}");
    assert_eq!(
        evaluation.aggregate.is_some(),
        invalidated.is_empty() && missing.is_empty()
    );
}

#[test]
fn genuine_pass_and_failure_receipts_reach_exact_t202_decisions() {
    let (plan, fixture) = Fixture::new(GOOD);
    let host = Authority::new(&plan, GOOD);
    let clock = fixture.clock.clone();
    let mut pilot = fixture.pilot();
    let pending = pilot.execute(request(&plan)).unwrap();
    let raw = pending.result().to_vec();
    assert_eq!(raw.len(), 1331);
    pending
        .handoff(&raw, |bytes, e| {
            assert_eq!(e.exit_code, 0);
            let open = host.evaluate(clock.get(), &plan, &[bytes], attest(e));
            // A delivered pass is reusable evidence. It is never an approval.
            expect(&open, OUTSTANDING, &[NO_APPROVAL], &[CHECK], &[], &[]);
            // The manifest alone is not the artifact. T202 re-reads the host's bytes.
            let mut empty = host.clone();
            empty.blobs.clear();
            let unread = empty.evaluate(clock.get(), &plan, &[bytes], attest(e));
            let reason = "Required artifact missing or corrupt";
            expect(&unread, OUTSTANDING, &[reason], &[], &[CHECK], &[]);
        })
        .unwrap();

    let (plan, fixture) = Fixture::new(BAD);
    let host = Authority::new(&plan, BAD);
    let clock = fixture.clock.clone();
    let mut pilot = fixture.pilot();
    let pending = pilot.execute(request(&plan)).unwrap();
    let raw = pending.result().to_vec();
    assert_eq!(raw.len(), 1246);
    pending
        .handoff(&raw, |bytes, e| {
            assert_ne!(e.exit_code, 0);
            let blocked = host.evaluate(clock.get(), &plan, &[bytes], attest(e));
            let reason = "Authenticated required check failed";
            expect(&blocked, "blocked", &[reason], &[], &[CHECK], &[]);

            // T217 refuses to deliver an edited result. If one reaches T202 anyway
            // it neither passes nor hides the delivered failure, in either order.
            let mut forged: Value = serde_json::from_slice(bytes).unwrap();
            forged["outcome"] = json!("passed");
            forged["failure"] = Value::Null;
            let forged = serde_json::to_vec(&forged).unwrap();
            let alone = host.evaluate(clock.get(), &plan, &[forged.as_slice()], attest(e));
            expect(&alone, OUTSTANDING, &[NO_ATTESTATION], &[], &[], &[CHECK]);
            for batch in [[bytes, forged.as_slice()], [forged.as_slice(), bytes]] {
                let mixed = host.evaluate(clock.get(), &plan, &batch, attest(e));
                let reason = "Authenticated required check failed in invalid batch";
                expect(&mixed, "blocked", &[reason], &[], &[CHECK], &[]);
            }
        })
        .unwrap();
}

#[test]
fn refused_or_undelivered_receipts_stay_missing() {
    for case in 0..5 {
        let (plan, mut fixture) = Fixture::new(GOOD);
        let host = Authority::new(&plan, GOOD);
        let error = match case {
            0 => {
                fixture.interrupt = true;
                Error::Interrupted
            }
            1 => {
                fixture.alter = |c| c.status = ExitStatus::from_raw(9);
                Error::Interrupted
            }
            2 => {
                fixture.move_head = true;
                Error::Stale
            }
            3 => {
                fixture.alter = |c| c.artifacts.clear();
                Error::Corrupt
            }
            _ => {
                fixture.alter = |c| c.actual.source_tree.push(0);
                Error::Mismatch
            }
        };
        let mut pilot = fixture.pilot();
        assert_eq!(pilot.execute(request(&plan)).err(), Some(error));
        if case == 2 {
            // The host's grant moved to generation 8. The original request is
            // now refused as a generation mismatch before replay is consulted.
            // Only a request for the grant's own generation reaches the spent
            // challenge.
            let original = request(&plan);
            assert_eq!(pilot.execute(original).err(), Some(Error::Mismatch));
            let moved = Request {
                head_generation: 8,
                ..original
            };
            assert_eq!(pilot.execute(moved).err(), Some(Error::Replay));
        }
        // A fresh grant that matches the request in every field still cannot
        // rerun the burnt attempt, so no later receipt exists for it either.
        pilot.host = Some(Box::new(Fixture::new(GOOD).1));
        assert_eq!(pilot.execute(request(&plan)).err(), Some(Error::Replay));
        // No handoff happened, so the host holds no attestation and no result.
        let none = host.evaluate(NOW, &plan, &[], Runs::new());
        expect(&none, OUTSTANDING, &[NO_RESULT], &[], &[], &[CHECK]);
    }

    // The result bytes exist before delivery. When T217 refuses the handoff no
    // attestation exists, so the same well-formed bytes carry nothing in T202.
    let (plan, fixture) = Fixture::new(GOOD);
    let host = Authority::new(&plan, GOOD);
    let clock = fixture.clock.clone();
    let mut pilot = fixture.pilot();
    let pending = pilot.execute(request(&plan)).unwrap();
    let leaked = pending.result().to_vec();
    clock.set(START + 60_000);
    assert_eq!(pending.handoff(&leaked, |_, _| ()), Err(Error::Stale));
    for now in [NOW, START + 60_000] {
        let unbound = host.evaluate(now, &plan, &[leaked.as_slice()], Runs::new());
        expect(&unbound, OUTSTANDING, &[NO_ATTESTATION], &[], &[], &[CHECK]);
    }
}

#[test]
fn superseded_retry_receipts_cannot_stand_in_for_the_latest_run() {
    let (plan, fixture) = Fixture::new(GOOD);
    let host = Authority::new(&plan, GOOD);
    let mut pilot = fixture.pilot();
    let pending = pilot.execute(request(&plan)).unwrap();
    let old = pending.result().to_vec();
    let superseded = pending
        .handoff(&old, |bytes, e| {
            let first = host.evaluate(NOW, &plan, &[bytes], attest(e));
            expect(&first, OUTSTANDING, &[NO_APPROVAL], &[CHECK], &[], &[]);
            first.aggregate.unwrap()
        })
        .unwrap();
    assert_eq!(pilot.execute(request(&plan)).err(), Some(Error::Replay));

    // A retry needs a new host grant with a fresh run ID and challenge.
    let (_, mut retry) = Fixture::new(GOOD);
    retry.grant.run.run_id = "two".into();
    retry.grant.run.challenge = [18; 32];
    let clock = retry.clock.clone();
    pilot.host = Some(Box::new(retry));
    let pending = pilot.execute(request(&plan)).unwrap();
    let new = pending.result().to_vec();
    assert_ne!(old, new);
    pending
        .handoff(&new, |bytes, e| {
            let now = clock.get();
            let stale = host.evaluate(now, &plan, &[old.as_slice()], attest(e));
            expect(&stale, OUTSTANDING, &[NO_ATTESTATION], &[], &[], &[CHECK]);
            for batch in [[old.as_slice(), bytes], [bytes, old.as_slice()]] {
                let both = host.evaluate(now, &plan, &batch, attest(e));
                let reason = "Malformed, unexpected or duplicate result";
                expect(&both, OUTSTANDING, &[reason], &[], &[CHECK], &[]);
            }
            // The retry is a different aggregate, so an approval that an
            // authority issued for the superseded run could not match it.
            let current = host.evaluate(now, &plan, &[bytes], attest(e));
            expect(&current, OUTSTANDING, &[NO_APPROVAL], &[CHECK], &[], &[]);
            assert_ne!(current.aggregate.as_deref(), Some(superseded.as_str()));
        })
        .unwrap();
}

#[test]
fn receipts_bind_one_scope_candidate_plan_encoding_and_generation() {
    let (plan, fixture) = Fixture::new(GOOD);
    let host = Authority::new(&plan, GOOD);
    // The same source, base, policy and checks, proposed as another candidate.
    let mut retargeted: Value = serde_json::from_slice(&plan).unwrap();
    retargeted["integration_candidate"] = json!("f".repeat(40));
    let retargeted = serde_json::to_vec(&retargeted).unwrap();
    let mut pilot = fixture.pilot();
    // T217 will not run the grant for that plan, and refusing spends nothing.
    assert_eq!(
        pilot.execute(request(&retargeted)).err(),
        Some(Error::Mismatch)
    );
    let pending = pilot.execute(request(&plan)).unwrap();
    let raw = pending.result().to_vec();
    pending
        .handoff(&raw, |bytes, e| {
            // Both sides derive identical scoped bindings from the same bytes.
            assert_eq!(e.plan_binding, host.scope().binding(&plan));
            assert_eq!(e.result_binding, host.scope().binding(bytes));
            assert_eq!((e.project, e.trust_domain), ("one", "fixture"));
            assert_eq!((e.head_generation, e.check_id), (host.generation, CHECK));
            let exact = host.evaluate(NOW, &plan, &[bytes], attest(e));
            expect(&exact, OUTSTANDING, &[NO_APPROVAL], &[CHECK], &[], &[]);

            // Another project or trust domain cannot use the attestation at all.
            for (project, domain) in [("two", "fixture"), ("one", "other")] {
                let mut other = host.clone();
                other.project = project.into();
                other.trust_domain = domain.into();
                let crossed = other.evaluate(NOW, &plan, &[bytes], attest(e));
                expect(&crossed, OUTSTANDING, &[NO_ATTESTATION], &[], &[], &[CHECK]);
            }

            // T202's Attestation has no generation or plan binding field. A host
            // whose head moved, or whose plan was re-encoded, gets the same
            // per-check decision. Only the aggregate differs, and the only
            // direct signal is the Evidence field the caller must compare.
            let mut moved = host.clone();
            moved.generation += 1;
            assert_ne!(e.head_generation, moved.generation);
            let later = moved.evaluate(NOW, &plan, &[bytes], attest(e));
            expect(&later, OUTSTANDING, &[NO_APPROVAL], &[CHECK], &[], &[]);
            assert_ne!(later.aggregate, exact.aggregate);

            let mut spaced = plan.clone();
            spaced.push(b' ');
            assert_ne!(e.plan_binding, host.scope().binding(&spaced));
            let reencoded = host.evaluate(NOW, &spaced, &[bytes], attest(e));
            expect(&reencoded, OUTSTANDING, &[NO_APPROVAL], &[CHECK], &[], &[]);
            assert_ne!(reencoded.aggregate, exact.aggregate);

            // Only the integration candidate differs. The host's expected
            // inputs, source and base are unchanged, yet the receipt neither
            // carries over nor survives being submitted under its own plan.
            let mut target = host.clone();
            target.plan = retargeted.clone();
            assert_ne!(e.plan_binding, target.scope().binding(&retargeted));
            let carried = target.evaluate(NOW, &retargeted, &[bytes], attest(e));
            expect(&carried, OUTSTANDING, &[OTHER_REVISION], &[], &[CHECK], &[]);
            let submitted = target.evaluate(NOW, &plan, &[bytes], attest(e));
            let reason = "Revision moved, recompute the plan";
            expect(&submitted, OUTSTANDING, &[reason], &[], &[CHECK], &[]);

            // An old pass does not speak for a different source and candidate.
            let (other_plan, _) = Fixture::new(BAD);
            let next = Authority::new(&other_plan, BAD);
            assert_ne!(e.plan_binding, next.scope().binding(&other_plan));
            let old_pass = next.evaluate(NOW, &other_plan, &[bytes], attest(e));
            expect(
                &old_pass,
                OUTSTANDING,
                &[OTHER_REVISION],
                &[],
                &[CHECK],
                &[],
            );
        })
        .unwrap();

    // Nor does an old failure block the current candidate.
    let (other_plan, other) = Fixture::new(BAD);
    let mut pilot = other.pilot();
    let pending = pilot.execute(request(&other_plan)).unwrap();
    let failed = pending.result().to_vec();
    pending
        .handoff(&failed, |bytes, e| {
            assert_ne!(e.plan_binding, host.scope().binding(&plan));
            let submitted = host.evaluate(NOW, &other_plan, &[bytes], attest(e));
            let reason = "Revision moved, recompute the plan";
            expect(&submitted, OUTSTANDING, &[reason], &[], &[CHECK], &[]);
            let old_failure = host.evaluate(NOW, &plan, &[bytes], attest(e));
            expect(
                &old_failure,
                OUTSTANDING,
                &[OTHER_REVISION],
                &[],
                &[CHECK],
                &[],
            );
        })
        .unwrap();
}

thread_local!(static BUILD_KEY: RefCell<String> = RefCell::default());

#[test]
fn prerequisite_keys_round_trip_between_t202_components_and_t217_grants() {
    // The two-check plan of T217's own dependency test, with the prerequisite
    // actually executed and its component key computed by T202. The dependent
    // run happens while the prerequisite's handoff is still open, so both
    // attestations are borrowed and neither is copied.
    let (plan, mut build) = Fixture::new(GOOD);
    let (_, mut test) = Fixture::new(GOOD);
    let expected = measured(GOOD, b"prerequisite bytes");
    test.grant.expected = expected.clone();
    let mut plan: Value = serde_json::from_slice(&plan).unwrap();
    let mut spec = plan["required_checks"][0].clone();
    spec["check_id"] = json!("build");
    plan["required_checks"].as_array_mut().unwrap().push(spec);
    let selected = &mut plan["required_checks"][0];
    selected["dependencies"] = json!(["build"]);
    let fingerprint = sha(&serde_json::to_vec(&expected).unwrap());
    selected["input_fingerprint"] = json!(fingerprint);
    let plan = serde_json::to_vec(&plan).unwrap();

    let mut host = Authority::new(&plan, GOOD);
    host.expected.insert(CHECK.into(), expected);
    host.expected.insert("build".into(), measured(GOOD, b""));
    for fixture in [&mut build, &mut test] {
        fixture.grant.run.plan_binding = binding("one", "fixture", &plan);
    }
    build.grant.run.check_id = "build".into();
    build.grant.run.run_id = "build-run".into();
    build.grant.run.challenge = [19; 32];
    test.alter = |c| {
        let key = BUILD_KEY.with(|k| k.borrow().clone());
        c.dependencies.insert("build".into(), key);
        c.actual.dependencies = b"prerequisite bytes".to_vec();
    };

    let mut build_pilot = build.pilot();
    let wanted = Request {
        check_id: "build",
        ..request(&plan)
    };
    let pending = build_pilot.execute(wanted).unwrap();
    let built = pending.result().to_vec();
    pending
        .handoff(&built, |built, build_seen| {
            let partial = host.evaluate(NOW, &plan, &[built], attest(build_seen));
            expect(
                &partial,
                OUTSTANDING,
                &[NO_RESULT],
                &["build"],
                &[],
                &[CHECK],
            );
            let key = partial.components["build"].clone();

            BUILD_KEY.with(|k| *k.borrow_mut() = key.clone());
            test.grant.dependencies.insert("build".into(), key.clone());
            let mut pilot = test.pilot();
            let pending = pilot.execute(request(&plan)).unwrap();
            let tested = pending.result().to_vec();
            pending
                .handoff(&tested, |tested, seen| {
                    assert_eq!(seen.dependencies.get("build"), Some(&key));
                    let runs = || {
                        let mut runs = attest(build_seen);
                        runs.extend(attest(seen));
                        runs
                    };
                    let open = host.evaluate(NOW, &plan, &[built, tested], runs());
                    expect(
                        &open,
                        OUTSTANDING,
                        &[NO_APPROVAL],
                        &[CHECK, "build"],
                        &[],
                        &[],
                    );

                    // A dependent receipt cannot outlive its prerequisite's
                    // receipt or the prerequisite's expected inputs.
                    let alone = host.evaluate(NOW, &plan, &[tested], runs());
                    let reasons = [NO_RESULT, PREREQUISITE];
                    expect(&alone, OUTSTANDING, &reasons, &[], &[CHECK], &["build"]);
                    let mut changed = host.clone();
                    changed.expected.get_mut("build").unwrap().recipe = sha(b"print source v2");
                    let rebuilt = changed.evaluate(NOW, &plan, &[built, tested], runs());
                    let reasons = ["No complete matching input measurements", PREREQUISITE];
                    expect(&rebuilt, OUTSTANDING, &reasons, &[], &[CHECK, "build"], &[]);
                })
                .unwrap();
        })
        .unwrap();
}
