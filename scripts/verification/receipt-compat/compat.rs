// Test only. run.py mounts this file as a child of T217's own `tests` module so
// that it can drive the genuine Fixture host, controlled printf process and
// Pending::handoff, then hands the delivered bytes and private evidence to the
// pinned T202 evaluator. Nothing here issues grants, approvals or decisions of
// its own: every expectation below is an observed output of the two pinned files.
//
// `Authority` stands for the independent host T202 requires. It copies the
// fixture grant's scope, generation and expected measurements, which is the
// only independent snapshot the T217 fixture has. A real host must not derive
// them from a receipt.

use super::super::*;
use super::*;
use crate::evidence as t202;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::os::unix::process::ExitStatusExt;
use std::rc::Rc;
use std::time::{Duration, UNIX_EPOCH};

const CHECK: &str = "core.test";
const OUTSTANDING: &str = "requires_verification";
const NO_APPROVAL: &str = "No current independent aggregate approval";
const NO_ATTESTATION: &str = "No independent executor attestation";
const NO_RESULT: &str = "No result";
const PREREQUISITE: &str = "Prerequisite requires verification";
const OTHER_REVISION: &str = "Result belongs to a different plan revision";

/// Owned copy of the borrowed T217 Evidence, taken inside Pending::handoff.
#[derive(Clone)]
struct Seen {
    executor: String,
    run_id: String,
    result_binding: String,
    dependencies: BTreeMap<String, String>,
    project: String,
    trust_domain: String,
    head_generation: u64,
    plan_binding: String,
    check_id: String,
    exit_code: i32,
    checked_ms: u64,
}

struct Receipt {
    raw: Vec<u8>,
    seen: Seen,
    out: Vec<u8>,
}

fn deliver(pilot: &mut Pilot, request: Request<'_>, store: &Rc<RefCell<Storage>>) -> Receipt {
    let pending = pilot.execute(request).unwrap();
    let raw = pending.result().to_vec();
    let seen = pending
        .handoff(&raw, |bytes, e| {
            assert_eq!(bytes, raw.as_slice());
            Seen {
                executor: e.executor.into(),
                run_id: e.run_id.into(),
                result_binding: e.result_binding.into(),
                dependencies: e.dependencies.clone(),
                project: e.project.into(),
                trust_domain: e.trust_domain.into(),
                head_generation: e.head_generation,
                plan_binding: e.plan_binding.into(),
                check_id: e.check_id.into(),
                exit_code: e.exit_code,
                checked_ms: e.checked_ms,
            }
        })
        .unwrap();
    let out = store.borrow().out.clone();
    Receipt { raw, seen, out }
}

fn run(fixture: Fixture, plan: &[u8]) -> Receipt {
    let store = fixture.store.clone();
    let mut pilot = fixture.pilot();
    deliver(&mut pilot, request(plan), &store)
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
    now_ms: u64,
    expected: BTreeMap<String, Inputs<String>>,
    runs: Vec<Seen>,
    blobs: Vec<Vec<u8>>,
}

impl Authority {
    fn new(plan: &[u8], fixture: &Fixture) -> Self {
        let run = &fixture.grant.run;
        Self {
            project: run.project.clone(),
            trust_domain: run.trust_domain.clone(),
            plan: plan.to_vec(),
            generation: run.head_generation,
            now_ms: START + 12,
            expected: BTreeMap::from([(run.check_id.clone(), fixture.grant.expected.clone())]),
            runs: Vec::new(),
            blobs: Vec::new(),
        }
    }

    /// Record the latest delivered run for its check, as the handoff closure would.
    fn accept(&mut self, receipt: &Receipt) {
        self.now_ms = receipt.seen.checked_ms;
        self.runs.retain(|s| s.check_id != receipt.seen.check_id);
        self.runs.push(receipt.seen.clone());
        self.blobs.push(receipt.out.clone());
    }

    fn scope(&self) -> t202::Scope<'_> {
        t202::Scope {
            project: &self.project,
            trust_domain: &self.trust_domain,
        }
    }

    fn evaluate(
        &self,
        plan: &[u8],
        results: &[&[u8]],
        approval: Option<t202::Approval>,
    ) -> t202::Evaluation {
        let scope = self.scope();
        let trust = t202::Trust {
            scope,
            now: UNIX_EPOCH + Duration::from_millis(self.now_ms),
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
            runs: self
                .runs
                .iter()
                .map(|s| {
                    let attestation = t202::Attestation {
                        executor: &s.executor,
                        run_id: &s.run_id,
                        result_binding: s.result_binding.clone(),
                        dependencies: s.dependencies.clone(),
                    };
                    (s.check_id.as_str(), attestation)
                })
                .collect(),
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
            approval,
        };
        let mut cache = t202::BlobCache::new(Held(&self.blobs), 64, 1 << 20);
        t202::evaluate(plan, results, &trust, &mut cache).unwrap()
    }
}

fn approval(aggregate: &str) -> Option<t202::Approval> {
    Some(t202::Approval {
        aggregate: aggregate.into(),
        valid_until: UNIX_EPOCH + Duration::from_millis(START + 60_000),
    })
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
    let mut host = Authority::new(&plan, &fixture);
    let receipt = run(fixture, &plan);
    assert_eq!(receipt.raw.len(), 1331);
    assert_eq!(receipt.seen.exit_code, 0);
    host.accept(&receipt);
    let raw = receipt.raw.as_slice();
    let open = host.evaluate(&plan, &[raw], None);
    expect(&open, OUTSTANDING, &[NO_APPROVAL], &[CHECK], &[], &[]);
    let aggregate = open.aggregate.unwrap();
    let ready = host.evaluate(&plan, &[raw], approval(&aggregate));
    expect(&ready, "ready", &[], &[CHECK], &[], &[]);
    assert_eq!(ready.aggregate.as_deref(), Some(aggregate.as_str()));
    // The manifest alone is not the artifact. T202 re-reads the host's bytes.
    host.blobs.clear();
    let unread = host.evaluate(&plan, &[raw], approval(&aggregate));
    let reason = "Required artifact missing or corrupt";
    expect(&unread, OUTSTANDING, &[reason], &[], &[CHECK], &[]);

    let (plan, fixture) = Fixture::new(BAD);
    let mut host = Authority::new(&plan, &fixture);
    let receipt = run(fixture, &plan);
    assert_eq!(receipt.raw.len(), 1246);
    assert_ne!(receipt.seen.exit_code, 0);
    host.accept(&receipt);
    let raw = receipt.raw.as_slice();
    let blocked = host.evaluate(&plan, &[raw], None);
    let reason = "Authenticated required check failed";
    expect(&blocked, "blocked", &[reason], &[], &[CHECK], &[]);

    // T217 refuses to deliver an edited result. If one reaches T202 anyway it
    // neither passes nor hides the delivered failure, in either arrival order.
    let mut forged: Value = serde_json::from_slice(raw).unwrap();
    forged["outcome"] = json!("passed");
    forged["failure"] = Value::Null;
    let forged = serde_json::to_vec(&forged).unwrap();
    let alone = host.evaluate(&plan, &[forged.as_slice()], None);
    expect(&alone, OUTSTANDING, &[NO_ATTESTATION], &[], &[], &[CHECK]);
    for batch in [[raw, forged.as_slice()], [forged.as_slice(), raw]] {
        let mixed = host.evaluate(&plan, &batch, None);
        let reason = "Authenticated required check failed in invalid batch";
        expect(&mixed, "blocked", &[reason], &[], &[CHECK], &[]);
    }
}

#[test]
fn refused_or_undelivered_receipts_stay_missing() {
    for case in 0..5 {
        let (plan, mut fixture) = Fixture::new(GOOD);
        let host = Authority::new(&plan, &fixture);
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
        assert_eq!(pilot.execute(request(&plan)).err(), Some(Error::Replay));
        let none = host.evaluate(&plan, &[], None);
        expect(&none, OUTSTANDING, &[NO_RESULT], &[], &[], &[CHECK]);
    }

    // The result bytes exist before delivery. When T217 refuses the handoff no
    // attestation exists, so the same well-formed bytes carry nothing in T202.
    let (plan, fixture) = Fixture::new(GOOD);
    let mut host = Authority::new(&plan, &fixture);
    let (clock, store) = (fixture.clock.clone(), fixture.store.clone());
    let mut pilot = fixture.pilot();
    let pending = pilot.execute(request(&plan)).unwrap();
    let leaked = pending.result().to_vec();
    clock.set(START + 60_000);
    assert_eq!(pending.handoff(&leaked, |_, _| ()), Err(Error::Stale));
    host.blobs.push(store.borrow().out.clone());
    for now in [START + 12, START + 60_000] {
        host.now_ms = now;
        let unbound = host.evaluate(&plan, &[leaked.as_slice()], None);
        expect(&unbound, OUTSTANDING, &[NO_ATTESTATION], &[], &[], &[CHECK]);
    }
}

#[test]
fn superseded_retry_receipts_cannot_stand_in_for_the_latest_run() {
    let (plan, fixture) = Fixture::new(GOOD);
    let mut host = Authority::new(&plan, &fixture);
    let store = fixture.store.clone();
    let mut pilot = fixture.pilot();
    let first = deliver(&mut pilot, request(&plan), &store);
    assert_eq!(pilot.execute(request(&plan)).err(), Some(Error::Replay));

    // A retry needs a new host grant with a fresh run ID and challenge.
    let (_, mut retry) = Fixture::new(GOOD);
    retry.grant.run.run_id = "two".into();
    retry.grant.run.challenge = [18; 32];
    let store = retry.store.clone();
    pilot.host = Some(Box::new(retry));
    let second = deliver(&mut pilot, request(&plan), &store);
    assert_ne!(first.raw, second.raw);

    let mut earlier = host.clone();
    earlier.accept(&first);
    host.accept(&second);
    let (old, new) = (first.raw.as_slice(), second.raw.as_slice());
    let superseded = earlier.evaluate(&plan, &[old], None).aggregate.unwrap();

    let stale = host.evaluate(&plan, &[old], None);
    expect(&stale, OUTSTANDING, &[NO_ATTESTATION], &[], &[], &[CHECK]);
    for batch in [[old, new], [new, old]] {
        let both = host.evaluate(&plan, &batch, None);
        let reason = "Malformed, unexpected or duplicate result";
        expect(&both, OUTSTANDING, &[reason], &[], &[CHECK], &[]);
    }
    // An approval of the superseded run does not carry over to the retry.
    let current = host.evaluate(&plan, &[new], approval(&superseded));
    expect(&current, OUTSTANDING, &[NO_APPROVAL], &[CHECK], &[], &[]);
    assert_ne!(current.aggregate.as_deref(), Some(superseded.as_str()));

    // T202 honours the same half-open window in which T217 delivers:
    // completed_at (START + 12) up to but excluding the grant expiry.
    for (now, valid) in [
        (START + 11, false),
        (START + 12, true),
        (START + 59_999, true),
        (START + 60_000, false),
    ] {
        host.now_ms = now;
        let timed = host.evaluate(&plan, &[new], None);
        if valid {
            expect(&timed, OUTSTANDING, &[NO_APPROVAL], &[CHECK], &[], &[]);
        } else {
            let reason = "Result outside validity interval";
            expect(&timed, OUTSTANDING, &[reason], &[], &[CHECK], &[]);
        }
    }
}

#[test]
fn receipts_bind_one_scope_candidate_plan_encoding_and_generation() {
    let (plan, fixture) = Fixture::new(GOOD);
    let mut host = Authority::new(&plan, &fixture);
    let receipt = run(fixture, &plan);
    host.accept(&receipt);
    let (raw, seen) = (receipt.raw.as_slice(), &receipt.seen);
    assert_eq!(
        (seen.project.as_str(), seen.trust_domain.as_str()),
        ("one", "fixture")
    );
    assert_eq!((seen.head_generation, seen.check_id.as_str()), (7, CHECK));
    // Both sides derive identical scoped bindings from the same bytes.
    assert_eq!(seen.plan_binding, host.scope().binding(&plan));
    assert_eq!(seen.result_binding, host.scope().binding(raw));
    let exact = host.evaluate(&plan, &[raw], None);
    expect(&exact, OUTSTANDING, &[NO_APPROVAL], &[CHECK], &[], &[]);
    let aggregate = exact.aggregate.unwrap();
    expect(
        &host.evaluate(&plan, &[raw], approval(&aggregate)),
        "ready",
        &[],
        &[CHECK],
        &[],
        &[],
    );

    // Another project or trust domain cannot use the attestation at all.
    for (project, domain) in [("two", "fixture"), ("one", "other")] {
        let mut other = host.clone();
        other.project = project.into();
        other.trust_domain = domain.into();
        let crossed = other.evaluate(&plan, &[raw], approval(&aggregate));
        expect(&crossed, OUTSTANDING, &[NO_ATTESTATION], &[], &[], &[CHECK]);
    }

    // T202's Attestation has no generation or plan binding field. Only the
    // aggregate covers them, so a moved head or a re-encoded plan is caught by
    // the approval, never by the per-check decision. The caller must still
    // compare Evidence.head_generation and Evidence.plan_binding itself.
    let mut moved = host.clone();
    moved.generation = seen.head_generation + 1;
    let mut spaced = plan.clone();
    spaced.push(b' ');
    assert_ne!(seen.plan_binding, host.scope().binding(&spaced));
    for later in [
        moved.evaluate(&plan, &[raw], approval(&aggregate)),
        host.evaluate(&spaced, &[raw], approval(&aggregate)),
    ] {
        assert_ne!(later.decision["status"], "ready");
        assert_eq!(later.decision["reasons"], json!([NO_APPROVAL]));
        assert_ne!(later.aggregate.as_deref(), Some(aggregate.as_str()));
    }

    // A different candidate: neither an old pass nor an old failure speaks for it.
    let (other_plan, other) = Fixture::new(BAD);
    let mut next = Authority::new(&other_plan, &other);
    let failed = run(other, &other_plan);
    let submitted = host.evaluate(&other_plan, &[failed.raw.as_slice()], None);
    let reason = "Revision moved, recompute the plan";
    expect(&submitted, OUTSTANDING, &[reason], &[], &[CHECK], &[]);
    let mut confused = host.clone();
    confused.accept(&failed);
    let old_failure = confused.evaluate(&plan, &[failed.raw.as_slice()], None);
    expect(
        &old_failure,
        OUTSTANDING,
        &[OTHER_REVISION],
        &[],
        &[CHECK],
        &[],
    );
    next.accept(&receipt);
    let old_pass = next.evaluate(&other_plan, &[raw], approval(&aggregate));
    expect(
        &old_pass,
        OUTSTANDING,
        &[OTHER_REVISION],
        &[],
        &[CHECK],
        &[],
    );
}

thread_local!(static BUILD_KEY: RefCell<String> = RefCell::default());

#[test]
fn prerequisite_keys_round_trip_between_t202_components_and_t217_grants() {
    // The two-check plan of T217's own dependency test, with the prerequisite
    // actually executed and its component key computed by T202.
    let (plan, mut build) = Fixture::new(GOOD);
    let (_, mut test) = Fixture::new(GOOD);
    test.grant.expected.dependencies = sha(b"prerequisite bytes");
    let mut plan: Value = serde_json::from_slice(&plan).unwrap();
    let mut spec = plan["required_checks"][0].clone();
    spec["check_id"] = json!("build");
    plan["required_checks"].as_array_mut().unwrap().push(spec);
    let selected = &mut plan["required_checks"][0];
    selected["dependencies"] = json!(["build"]);
    let fingerprint = sha(&serde_json::to_vec(&test.grant.expected).unwrap());
    selected["input_fingerprint"] = json!(fingerprint);
    let plan = serde_json::to_vec(&plan).unwrap();

    let mut host = Authority::new(&plan, &test);
    host.expected
        .insert("build".into(), build.grant.expected.clone());
    build.grant.run.check_id = "build".into();
    build.grant.run.run_id = "build-run".into();
    build.grant.run.challenge = [19; 32];
    build.grant.run.plan_binding = binding("one", "fixture", &plan);
    let store = build.store.clone();
    let mut pilot = build.pilot();
    let wanted = Request {
        check_id: "build",
        ..request(&plan)
    };
    let built = deliver(&mut pilot, wanted, &store);
    host.accept(&built);
    let partial = host.evaluate(&plan, &[built.raw.as_slice()], None);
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
    test.grant.run.plan_binding = binding("one", "fixture", &plan);
    test.alter = |c| {
        c.dependencies
            .insert("build".into(), BUILD_KEY.with(|k| k.borrow().clone()));
        c.actual.dependencies = b"prerequisite bytes".to_vec();
    };
    let tested = run(test, &plan);
    assert_eq!(
        tested.seen.dependencies,
        BTreeMap::from([("build".to_string(), key)])
    );
    host.accept(&tested);
    let both = [built.raw.as_slice(), tested.raw.as_slice()];
    let open = host.evaluate(&plan, &both, None);
    expect(
        &open,
        OUTSTANDING,
        &[NO_APPROVAL],
        &[CHECK, "build"],
        &[],
        &[],
    );
    let aggregate = open.aggregate.unwrap();
    expect(
        &host.evaluate(&plan, &both, approval(&aggregate)),
        "ready",
        &[],
        &[CHECK, "build"],
        &[],
        &[],
    );

    // A dependent receipt cannot outlive its prerequisite's receipt or inputs.
    let alone = host.evaluate(&plan, &[tested.raw.as_slice()], approval(&aggregate));
    expect(
        &alone,
        OUTSTANDING,
        &[NO_RESULT, PREREQUISITE],
        &[],
        &[CHECK],
        &["build"],
    );
    let mut changed = host.clone();
    changed.expected.get_mut("build").unwrap().recipe = sha(b"print source v2");
    let rebuilt = changed.evaluate(&plan, &both, approval(&aggregate));
    let reasons = ["No complete matching input measurements", PREREQUISITE];
    expect(&rebuilt, OUTSTANDING, &reasons, &[], &[CHECK, "build"], &[]);
}
