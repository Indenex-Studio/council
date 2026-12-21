//! T199 mock/plan.json from 8190d326. As in test_mock.py, construct a
//! synthetic authority from the toy recipe, independently of submitted bytes.
use super::*;
use evidence::{sha256, Approval, Attestation, Cost, Inputs, Trust};
use std::collections::BTreeMap;
use std::time::{Duration, UNIX_EPOCH};

const PLAN: &[u8] = include_bytes!("t199.mock.plan.json");
const AT: u64 = 1_797_676_200_000; // 2026-12-19 10:30 UTC
const BUILD: &str = "message.build";
const TEST: &str = "message.test";
const OUTPUT: &[u8] = b"HELLO\n";
const SCOPE: evidence::Scope<'static> = evidence::Scope {
    project: A,
    trust_domain: "private-authority",
};

fn measurements(recipe: &[u8], dependencies: &[u8]) -> Value {
    json!({
        "dependencies":sha256(dependencies), "environment":sha256(b"mock"),
        "flags":sha256(b""), "recipe":sha256(recipe), "source_tree":sha256(b"hello\n"),
        "toolchain":sha256(b"ascii-v1")
    })
}

fn inputs(m: &Value) -> Inputs<'_> {
    Inputs {
        source_tree: m["source_tree"].as_str().unwrap(),
        dependencies: m["dependencies"].as_str().unwrap(),
        environment: m["environment"].as_str().unwrap(),
        toolchain: m["toolchain"].as_str().unwrap(),
        flags: m["flags"].as_str().unwrap(),
        recipe: m["recipe"].as_str().unwrap(),
    }
}

struct Ledger {
    policy: Value,
    measurements: [Value; 2],
    runs: [Vec<u8>; 2],
}

impl Ledger {
    fn new(outcome: &str) -> Self {
        let measurements = [
            measurements(b"uppercase", b""),
            measurements(b"compare", OUTPUT),
        ];
        let mut policy = json!({
            "schema_version":1, "repository":"example/message", "source_revision":"a".repeat(40),
            "base_revision":"b".repeat(40), "integration_candidate":"c".repeat(40),
            "policy_revision":format!("sha256:{}", "1".repeat(64))
        });
        let mut checks = Vec::new();
        let runs = [0, 1].map(|i| {
            let build = i == 0;
            let status = if build { "passed" } else { outcome };
            let mut check = json!({
                "check_id": if build { BUILD } else { TEST },
                "recipe_version":"1", "platform":"linux-x86_64",
                "input_fingerprint":sha256(&serde_json::to_vec(&measurements[i]).unwrap())
            });
            let mut record = policy.clone();
            record
                .as_object_mut()
                .unwrap()
                .extend(check.as_object().unwrap().clone());
            record["actual_inputs"] = measurements[i].clone();
            record["artifacts"] = if build {
                json!([{"id":"message.upper","digest":sha256(OUTPUT),"size_bytes":OUTPUT.len()}])
            } else {
                json!([])
            };
            record["provenance"] =
                json!({"executor":"private-executor","run_id":check["check_id"]});
            record["completed_at"] = json!("2026-12-19T10:00:00Z");
            record["valid_until"] = json!("2026-12-19T11:00:00Z");
            record["duration_ms"] = json!(1);
            record["outcome"] = json!(status);
            record["failure"] = if status == "failed" {
                json!("private-failure")
            } else {
                Value::Null
            };

            check["dependencies"] = if build { json!([]) } else { json!([BUILD]) };
            check["required_artifacts"] = if build {
                json!(["message.upper"])
            } else {
                json!([])
            };
            check["selection_reason"] = json!(if build {
                "Message source changed"
            } else {
                "Check the generated message"
            });
            checks.push(check);
            serde_json::to_vec(&record).unwrap()
        });
        policy["required_checks"] = json!(checks);
        policy["exclusions"] =
            json!([{"check_id":"docs.lint","reason":"No documentation in this mock project"}]);
        assert_eq!(policy, serde_json::from_slice::<Value>(PLAN).unwrap());
        Self {
            policy,
            measurements,
            runs,
        }
    }

    fn trust(&self) -> Trust<'_> {
        let attest = |id, index: usize, dependencies| Attestation {
            executor: "private-executor",
            run_id: id,
            result_binding: SCOPE.binding(&self.runs[index]),
            dependencies,
        };
        let mut trust = Trust {
            scope: SCOPE,
            now: UNIX_EPOCH + Duration::from_millis(AT),
            current_plan: Some(
                SCOPE
                    .plan_binding(&serde_json::to_vec(&self.policy).unwrap())
                    .unwrap(),
            ),
            head_generation: 7,
            inputs: BTreeMap::from([
                (BUILD, inputs(&self.measurements[0])),
                (TEST, inputs(&self.measurements[1])),
            ]),
            runs: BTreeMap::from([(BUILD, attest(BUILD, 0, BTreeMap::new()))]),
            costs: BTreeMap::from([(
                BUILD,
                Cost {
                    read_ms: 1,
                    verify_ms: 1,
                    recompute_ms: 3,
                },
            )]),
            approval: None,
        };
        // Record the verified build key at execution time, before the consumer
        // enters the ledger. It cannot be supplied by the later submitted batch.
        let build = assessment::evaluate(A, AT, &observed(&trust, &[&self.runs[0]])).unwrap();
        assert_eq!(build.components.len(), 1);
        trust.runs.insert(TEST, attest(TEST, 1, build.components));
        trust
    }
}

fn observed<'a>(trust: &'a Trust<'a>, results: &'a [&'a [u8]]) -> EvidenceReplay<'a> {
    EvidenceReplay {
        trust_domain: SCOPE.trust_domain,
        plan: PLAN,
        results,
        source: EvidenceSource::Observed {
            trust,
            artifacts: &[OUTPUT],
        },
    }
}

fn summary(key: &'static str, replay: EvidenceReplay<'_>) -> Value {
    let projects = [Project {
        evidence: Some(EvidenceHealth::Healthy),
        evidence_replay: Some(replay),
        ..project(key, 7)
    }];
    let mut host = host(&projects);
    host.now_ms = AT;
    host.captured_at_ms = Some(AT);
    render(&host)["projects"][0]["evidence"].take()
}

#[test]
fn artifact_requires_the_attested_executor_run_and_scope() {
    let ledger = Ledger::new("passed");
    let docs = ledger.runs.each_ref().map(Vec::as_slice);
    let mut trust = ledger.trust();
    let executor = trust.runs[BUILD].executor;
    let other_project = evidence::Scope {
        project: B,
        ..SCOPE
    };
    let other_domain = evidence::Scope {
        trust_domain: "other",
        ..SCOPE
    };

    // Keep the plan, result bytes and artifact identical. Only the producer's
    // independent attestation changes, so the replay reaches the evaluator.
    for (executor, run_id, scope) in [
        ("other-executor", BUILD, SCOPE),
        (executor, TEST, SCOPE),
        (executor, BUILD, other_project),
        (executor, BUILD, other_domain),
    ] {
        let run = trust.runs.get_mut(BUILD).unwrap();
        run.executor = executor;
        run.run_id = run_id;
        run.result_binding = scope.binding(docs[0]);
        let report = assessment::evaluate(A, AT, &observed(&trust, &docs)).unwrap();
        assert_eq!(report.decision["status"], "requires_verification");
        assert_eq!(
            report.decision["missing"],
            json!([BUILD]),
            "{executor} {run_id} {scope:?}"
        );
        assert_eq!(
            report.decision["reasons"],
            json!(["No independent executor attestation", "Prerequisite requires verification"])
        );
        assert_eq!(report.decision["invalidated"], json!([TEST]));
        assert_eq!(report.decision["reused"], json!([]));
        assert!(report.components.is_empty() && report.aggregate.is_none());
    }
}

fn assert_unverified_artifact(replay: EvidenceReplay<'_>) {
    let report = assessment::evaluate(A, AT, &replay).unwrap();
    assert_eq!(report.decision["status"], "requires_verification");
    assert_eq!(report.decision["invalidated"], json!([BUILD, TEST]));
    assert_eq!(report.decision["reused"], json!([]));
    assert_eq!(
        report.decision["reasons"],
        json!(["Prerequisite requires verification", "Required artifact missing or corrupt"])
    );
    assert!(report.components.is_empty() && report.aggregate.is_none());
}

#[test]
fn artifact_declared_by_the_consumer_cannot_satisfy_the_build() {
    let ledger = Ledger::new("passed");
    let mut trust = ledger.trust();
    let [mut build, mut test] = ledger
        .runs
        .each_ref()
        .map(|raw| serde_json::from_slice::<Value>(raw).unwrap());
    std::mem::swap(&mut build["artifacts"], &mut test["artifacts"]);

    // Authenticate both records so rejection depends on which check owns the output.
    let build = serde_json::to_vec(&build).unwrap();
    let test = serde_json::to_vec(&test).unwrap();
    trust.runs.get_mut(BUILD).unwrap().result_binding = SCOPE.binding(&build);
    trust.runs.get_mut(TEST).unwrap().result_binding = SCOPE.binding(&test);
    assert_unverified_artifact(observed(&trust, &[&build, &test]));
}

fn assert_consumer_invalidated(report: &evidence::Evaluation) {
    assert_eq!(report.components.len(), 1);
    assert_eq!(report.decision["status"], "requires_verification");
    assert_eq!(report.decision["reused"], json!([BUILD]));
    assert_eq!(report.decision["invalidated"], json!([TEST]));
    assert_eq!(
        report.decision["reasons"],
        json!(["Prerequisite requires verification"])
    );
    assert!(report.aggregate.is_none());
}

#[test]
fn artifact_digest_cannot_replace_the_attested_build_component() {
    let ledger = Ledger::new("passed");
    let mut trust = ledger.trust();
    let docs = ledger.runs.each_ref().map(Vec::as_slice);
    let control = assessment::evaluate(A, AT, &observed(&trust, &docs)).unwrap();
    assert_eq!(control.decision["reused"], json!([BUILD, TEST]));
    assert_eq!(
        control.components[BUILD],
        trust.runs[TEST].dependencies[BUILD]
    );
    assert!(control.aggregate.is_some());
    assert_eq!(control.decision["status"], "requires_verification");
    assert_eq!(
        control.decision["reasons"],
        json!(["No current independent aggregate approval"])
    );

    let consumer = trust.runs.get_mut(TEST).unwrap();
    consumer.dependencies.insert(BUILD.into(), sha256(OUTPUT));
    let report = assessment::evaluate(A, AT, &observed(&trust, &docs)).unwrap();
    assert_eq!(report.components[BUILD], control.components[BUILD]);
    assert_consumer_invalidated(&report);
}

#[test]
fn artifact_replacement_invalidates_the_original_consumer() {
    const OTHER: &[u8] = b"OTHER\n";
    let ledger = Ledger::new("passed");
    let mut trust = ledger.trust();
    let docs = ledger.runs.each_ref().map(Vec::as_slice);

    // Change only the attested output digest. The original bytes have the right size.
    let mut build: Value = serde_json::from_slice(docs[0]).unwrap();
    build["artifacts"][0]["digest"] = json!(sha256(OTHER));
    let build = serde_json::to_vec(&build).unwrap();
    trust.runs.get_mut(BUILD).unwrap().result_binding = SCOPE.binding(&build);
    let changed = [build.as_slice(), docs[1]];
    assert_unverified_artifact(observed(&trust, &changed));

    // Even with matching replacement bytes, TEST consumed the original component.
    let replay = EvidenceReplay {
        source: EvidenceSource::Observed {
            trust: &trust,
            artifacts: &[OTHER],
        },
        ..observed(&trust, &changed)
    };
    let report = assessment::evaluate(A, AT, &replay).unwrap();
    assert_ne!(
        report.components[BUILD],
        trust.runs[TEST].dependencies[BUILD]
    );
    assert_consumer_invalidated(&report);
}

#[test]
fn downstream_failure_survives_bad_economics_and_invalid_siblings() {
    let ledger = Ledger::new("failed");
    let mut trust = ledger.trust();
    let [build, test] = ledger.runs.each_ref().map(Vec::as_slice);
    let expensive = Cost {
        read_ms: 10,
        verify_ms: 2,
        recompute_ms: 3,
    };
    trust.costs.insert(BUILD, expensive);
    let pair = [test, build];
    let malformed: [&[u8]; 3] = [build, b"{", test];
    let duplicate = [build, test, build];
    for results in [&pair[..], &malformed[..], &duplicate[..]] {
        let replay = observed(&trust, results);
        let report = assessment::evaluate(A, AT, &replay).unwrap();
        assert_eq!(report.decision["status"], "blocked");
        assert_eq!(report.decision["invalidated"], json!([BUILD, TEST]));
        assert_eq!(report.decision["reused"], json!([]));
        assert!(report.aggregate.is_none() && report.components.is_empty());
        assert_eq!(
            summary(A, replay),
            json!({
                "health":"partial", "detail":"Blocked · Authenticated required check failed"
            })
        );
    }
    trust.costs.clear();
    assert_eq!(
        summary(A, observed(&trust, &pair))["detail"],
        "Blocked · Authenticated required check failed"
    );
    let corrupt: &[&[u8]] = &[b"HELLO?"];
    let oversized = vec![0; 1024 * 1024 + 1];
    let many = [OUTPUT; 65];
    for artifacts in [corrupt, &[][..], &[oversized.as_slice()][..], &many[..]] {
        let replay = EvidenceReplay {
            source: EvidenceSource::Observed {
                trust: &trust,
                artifacts,
            },
            ..observed(&trust, &pair)
        };
        assert_eq!(summary(A, replay)["health"], "unknown");
    }
    trust.runs.remove(TEST);
    assert_eq!(summary(A, observed(&trust, &pair))["health"], "unknown");
}

#[test]
fn unknown_changed_or_stale_executions_cannot_establish_a_block_or_approval() {
    let ledger = Ledger::new("unknown");
    let trust = ledger.trust();
    let docs = ledger.runs.each_ref().map(Vec::as_slice);
    assert_eq!(summary(A, observed(&trust, &docs))["health"], "unknown");

    let mut ledger = Ledger::new("failed");
    // A semantically identical submission with different bytes is not the
    // exact document authenticated by the executor.
    let trust = ledger.trust();
    let mut edited = ledger.runs[1].clone();
    edited.push(b' ');
    let submitted: [&[u8]; 2] = [&ledger.runs[0], &edited];
    assert_eq!(
        summary(A, observed(&trust, &submitted))["health"],
        "unknown"
    );

    // Even authenticating an execution for an old candidate cannot make
    // its failure applicable to the current plan.
    let mut old: Value = serde_json::from_slice(&ledger.runs[1]).unwrap();
    old["integration_candidate"] = json!("e".repeat(40));
    ledger.runs[1] = serde_json::to_vec(&old).unwrap();
    let trust = ledger.trust();
    let docs = ledger.runs.each_ref().map(Vec::as_slice);
    let replay = observed(&trust, &docs);
    let report = assessment::evaluate(A, AT, &replay).unwrap();
    assert_eq!(report.decision["status"], "requires_verification");
    assert!(report.aggregate.is_none());
    assert_eq!(summary(A, replay)["health"], "stale");
}

// Check the redacted snapshot that T206 actually displays. The five-second
// capture window is independent of the fixture's execution and approval TTLs.
fn check_captures(project: Project<'_>, expected: impl Fn(&str) -> Value) {
    let projects = [project];
    for (captured_at_ms, freshness) in [
        (Some(AT), "fresh"),
        (Some(AT - 5_000), "fresh"),
        (Some(AT - 5_001), "stale"),
        (None, "unknown"),
        (Some(AT + 1), "unknown"),
        (Some(0), "unknown"),
    ] {
        let snapshot = render(&Host {
            now_ms: AT,
            captured_at_ms,
            ..host(&projects)
        });
        assert_eq!(snapshot["freshness"], freshness);
        assert_eq!(snapshot["captured_at_ms"].is_null(), freshness == "unknown");
        assert_eq!(
            snapshot["projects"][0]["evidence"],
            expected(freshness),
            "capture {captured_at_ms:?}"
        );
        assert!(!snapshot.to_string().contains("private-"));
    }
}

#[test]
fn capture_freshness_bounds_healthy_summaries() {
    let summary = Project {
        evidence: Some(EvidenceHealth::Healthy),
        ..project(A, 7)
    };
    check_captures(summary, |freshness| {
        let health = if freshness == "fresh" {
            "healthy"
        } else {
            freshness
        };
        json!({"health":health, "detail":null})
    });
}

#[test]
fn capture_freshness_never_hides_a_blocked_replay() {
    let ledger = Ledger::new("failed");
    let mut trust = ledger.trust();
    let docs = ledger.runs.each_ref().map(Vec::as_slice);
    let check = |trust: &Trust<'_>, detail: &str| {
        let replay = Project {
            evidence: Some(EvidenceHealth::Healthy),
            evidence_replay: Some(observed(trust, &docs)),
            ..project(A, 7)
        };
        check_captures(replay, |_| json!({"health":"partial", "detail":detail}));
    };
    check(&trust, "Blocked · Authenticated required check failed");
    let mut conflict = ledger.policy.clone();
    conflict["policy_revision"] = json!(sha256(b"other policy"));
    trust.current_plan = Some(
        SCOPE
            .plan_binding(&serde_json::to_vec(&conflict).unwrap())
            .unwrap(),
    );
    check(&trust, "Blocked · Verification conflict");
}

#[test]
fn only_independent_approval_for_the_exact_current_head_can_show_ready() {
    let ledger = Ledger::new("passed");
    let mut trust = ledger.trust();
    let docs = ledger.runs.each_ref().map(Vec::as_slice);
    let result = assessment::evaluate(A, AT, &observed(&trust, &docs)).unwrap();
    assert_eq!(result.decision["status"], "requires_verification");
    assert_eq!(summary(A, observed(&trust, &docs))["health"], "partial");

    // Simulate an explicit external approval in the test authority only.
    trust.approval = Some(Approval {
        aggregate: result.aggregate.unwrap(),
        valid_until: trust.now + Duration::from_secs(60),
    });
    let replay = Project {
        evidence_replay: Some(observed(&trust, &docs)),
        ..project(A, 7)
    };
    check_captures(replay, |freshness| match freshness {
        "fresh" => json!({"health":"healthy","detail":"Ready · Observation only"}),
        "stale" => json!({"health":"stale","detail":"Stale evidence · Verification required"}),
        "unknown" => {
            json!({"health":"unknown","detail":"Capture time unknown · Verification required"})
        }
        _ => unreachable!(),
    });

    let mut moved = ledger.policy.clone();
    moved["integration_candidate"] = json!("d".repeat(40));
    trust.current_plan = Some(
        SCOPE
            .plan_binding(&serde_json::to_vec(&moved).unwrap())
            .unwrap(),
    );
    trust.head_generation += 1;
    let stale = assessment::evaluate(A, AT, &observed(&trust, &docs)).unwrap();
    assert!(stale.aggregate.is_none());
    assert_eq!(summary(A, observed(&trust, &docs))["health"], "stale");

    // A rollback to identical plan bytes does not revive prior approval.
    trust.current_plan = Some(
        SCOPE
            .plan_binding(&serde_json::to_vec(&ledger.policy).unwrap())
            .unwrap(),
    );
    trust.head_generation += 1;
    assert_eq!(summary(A, observed(&trust, &docs))["health"], "partial");
}

#[test]
fn absent_trust_simulation_and_cross_scope_replays_cannot_approve() {
    let ledger = Ledger::new("passed");
    let mut trust = ledger.trust();
    let docs = ledger.runs.each_ref().map(Vec::as_slice);
    for source in [EvidenceSource::Unknown, EvidenceSource::Simulated] {
        let replay = EvidenceReplay {
            source,
            ..observed(&trust, &docs)
        };
        assert!(assessment::evaluate(A, AT, &replay).is_none());
        assert_eq!(summary(A, replay)["health"], "unknown");
    }
    assert_eq!(summary(B, observed(&trust, &docs))["health"], "unknown");
    let other_domain = EvidenceReplay {
        trust_domain: "other",
        ..observed(&trust, &docs)
    };
    assert_eq!(summary(A, other_domain)["health"], "unknown");
    trust.now -= Duration::from_millis(1);
    assert_eq!(summary(A, observed(&trust, &docs))["health"], "unknown");
    trust.now += Duration::from_millis(1);
    trust.current_plan = None;
    assert_eq!(summary(A, observed(&trust, &docs))["health"], "unknown");
}

#[test]
fn evidence_fixture_stays_project_local_across_simulation_and_rollback() {
    let ledger = Ledger::new("failed");
    let mut trust = ledger.trust();
    trust.costs.insert(
        BUILD,
        Cost {
            read_ms: 7,
            verify_ms: 2,
            recompute_ms: 1,
        },
    );
    let docs = ledger.runs.each_ref().map(Vec::as_slice);
    let mut projects = [project(A, 7), project(B, 12)];
    projects[0].evidence = Some(EvidenceHealth::Missing);
    fn capture<'a>(projects: &'a [Project<'a>]) -> Host<'a> {
        Host {
            now_ms: AT,
            captured_at_ms: Some(AT),
            ..host(projects)
        }
    }
    let before = render(&capture(&projects));
    projects[0].evidence_replay = Some(observed(&trust, &docs));
    projects[1].evidence_replay = Some(EvidenceReplay {
        source: EvidenceSource::Unknown,
        ..observed(&trust, &docs)
    });
    let expected: Value = serde_json::from_str(include_str!("evidence.snapshot.json")).unwrap();
    let mut input = capture(&projects);
    assert_eq!(render(&input), expected);

    // A favorable synthetic comparison and an Admit cannot override a block
    // or fill in unknown evidence. Removing both restores the exact snapshot.
    let mut simulated = batch(A);
    for row in simulated["rows"].as_array_mut().unwrap() {
        row["kind"] = json!("simulated");
    }
    let window = simulated.to_string();
    let windows = [window.as_str()];
    let jobs = [job("private-admit", A), job("private-defer", B)];
    input.verification = Some(&windows);
    input.simulation = Some(simulation(&jobs));
    let mixed = render(&input);
    assert_eq!(mixed["scheduling"]["ready"], 1);
    assert_eq!(mixed["verification"][0]["kind"], "simulated");
    assert_eq!(mixed["verification"][0]["target_30_pct_met"], false);
    for i in 0..2 {
        assert_eq!(
            mixed["projects"][i]["evidence"],
            expected["projects"][i]["evidence"]
        );
        assert!(mixed["projects"][i]["recommendations"][0]["savings"].is_null());
    }
    for private in [
        "private-",
        "example/message",
        "message.build",
        "message.test",
        "sha256:",
        "aggregate",
    ] {
        assert!(!mixed.to_string().contains(private));
    }
    input.verification = None;
    input.simulation = None;
    assert_eq!(render(&input), expected);
    projects[0].evidence_replay = None;
    assert_eq!(
        render(&capture(&projects))["projects"][1],
        expected["projects"][1]
    );
    projects[1].evidence_replay = None;
    assert_eq!(render(&capture(&projects)), before);
}
