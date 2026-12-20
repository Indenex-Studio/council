//! In-memory harness for the observation module. To run in isolation, use
//! a separate Rust 2021 test crate with `[lib]` path pointing to this folder's
//! `mod.rs`, Council's serde (derive), serde_json, libc, rusqlite and sha2 dependencies,
//! and a copy of its lockfile. Run `cargo test --lib -- --skip discovery::tests::`
//! on that manifest. This excludes T200's filesystem suite. The bridge tests
//! exercise refresh decisions with in-memory profiles only.
//!
//! T206's frozen Dashboard.mounted.test.ts uses it.runIf on the original
//! mixed-project.snapshot.json at this path. Verify that the named test
//! "keeps T211 observations independent of simulation across projects and
//! rollback" passes explicitly. It expects the summary without detail tables.
//! verification.snapshot.json exercises T203 and one shared T207 sample.

#[path = "evidence_tests.rs"]
mod evidence_tests;
#[path = "routing_tests.rs"]
mod routing_tests;

use super::*;
use serde_json::{json, Value};

const NOW: u64 = 1_760_000_000_000;
const A: &str = "private-alpha";
const B: &str = "private-beta";

fn host<'a>(projects: &'a [Project<'a>]) -> Host<'a> {
    Host {
        now_ms: NOW,
        captured_at_ms: Some(NOW),
        fresh_for_ms: 5_000,
        projects,
        local_resources: None,
        devices: None,
        providers: None,
        verification: None,
        job_observations: None,
        simulation: None,
    }
}

fn render(input: &Host<'_>) -> Value {
    serde_json::to_value(snapshot(input).unwrap()).unwrap()
}

// Synthetic T203 observations with two fully matched merges. The comparison
// shows a real numerical difference in the fixture but cannot establish any
// savings attributable to the independent scheduling simulation.
fn batch(key: &str) -> Value {
    let mut rows = Vec::new();
    for id in ["private-1", "private-2"] {
        for (side, ms) in [("baseline", 100), ("candidate", 50)] {
            rows.push(json!({
                "project":key, "id":id, "kind":"observed", "side":side,
                "cohort":"private-cohort", "provider":"codex", "model":"demo-model",
                "model_confirmed":true, "subscription":"private-plan", "task":"fix",
                "concurrency":2, "required":["private-unit"], "checks":{"private-unit":"pass"},
                "outcome":"merged", "attempt_ms":[ms], "latency_ms":150, "queue_ms":1,
                "interventions":0, "corrections":0, "duplicates":0, "artifact_hits":0,
                "restore_ms":0, "adopted":true, "bottleneck":"private-label"
            }));
        }
    }
    json!({"baseline_window_ms":7_200_000,"candidate_window_ms":3_600_000,"rows":rows})
}

fn job(id: &'static str, project: &'static str) -> Job<'static> {
    Job {
        id,
        project,
        domain: "private-domain",
        state: State::Eligible,
        ready_ms: NOW - 100,
        critical_path_ms: 1,
        request: Request {
            device: "private-device",
            needs: Resources {
                compile_slots: 1,
                ..Default::default()
            },
            provider: Some("private-provider"),
            exclusive: None,
        },
        verification: None,
    }
}

fn simulation<'a>(jobs: &'a [Job<'a>]) -> Simulation<'a> {
    const DEVICE: Device = Device {
        available: true,
        capacity: Resources {
            cpu_millis: 2000,
            memory_mib: 4096,
            disk_mib: 0,
            io_slots: 0,
            gpu_slots: 0,
            network_slots: 0,
            compile_slots: 2,
        },
        reserved: Resources {
            cpu_millis: 0,
            memory_mib: 0,
            disk_mib: 0,
            io_slots: 0,
            gpu_slots: 0,
            network_slots: 0,
            compile_slots: 0,
        },
    };
    Simulation {
        reconciled: true,
        jobs,
        devices: &[("private-device", DEVICE)],
        providers: &[("private-provider", Some(2))],
        max_workers: 2,
        max_compile_slots: Some(1),
        ..Default::default()
    }
}

#[test]
fn mixed_project_replay_matches_t206_fixture_and_rolls_back() {
    let metrics = batch(A).to_string();
    assert_eq!(
        metrics::aggregate(&metrics).unwrap()["compute_per_merge_savings_pct"],
        50.0
    );
    let projects = [
        Project {
            key: A,
            alias: 7,
            running: Some(1),
            queued: Some(2),
            queue_reasons: Some(&[Reason::Dependencies]),
            bottlenecks: Some(&[]),
            evidence: Some(EvidenceHealth::Partial),
            evidence_replay: None,
            observed_metrics: Some(&metrics),
        },
        Project {
            key: B,
            alias: 12,
            running: Some(0),
            queued: Some(1),
            queue_reasons: Some(&[]),
            evidence: Some(EvidenceHealth::Missing),
            ..Default::default()
        },
    ];
    let mut input = host(&projects);
    input.devices = Some(&[DeviceSample {
        alias: 3,
        observed_at_ms: Some(NOW - 5_000),
        cpu_used_pct: Some(0.0),
        memory_used_pct: Some(42.5),
        expensive_builds: Some(Workload {
            active: Some(0),
            capacity: Some(2),
        }),
        reasoning: Some(Workload {
            active: Some(1),
            capacity: None,
        }),
    }]);
    input.providers = Some(&[
        ProviderSample {
            provider: Provider::Codex,
            account_alias: Some(4),
            confirmed_model: Some("demo-model"),
            public_models: &["demo-model"],
            observed_quota: Some((0.0, NOW - 6_000)),
        },
        ProviderSample {
            provider: Provider::Claude,
            account_alias: None,
            confirmed_model: None,
            public_models: &[],
            observed_quota: None,
        },
    ]);
    let observed = render(&input);

    // B wins the hypothetical shared build slot despite A being first in FIFO.
    let jobs = [
        job("private-a", A),
        Job {
            critical_path_ms: 10,
            ..job("private-b", B)
        },
        Job {
            state: State::Held,
            ..job("private-dependency", A)
        },
    ];
    // Account for the running reasoning worker as well as both queued A jobs.
    let leases = [Lease {
        id: "private-running",
        request: Request {
            needs: Resources {
                cpu_millis: 500,
                ..Default::default()
            },
            ..jobs[0].request
        },
        expires_ms: NOW + 1_000,
        interrupted: false,
    }];
    input.simulation = Some(Simulation {
        leases: &leases,
        ..simulation(&jobs)
    });
    let mut replay = render(&input);
    let expected: Value =
        serde_json::from_str(include_str!("mixed-project.snapshot.json")).unwrap();
    assert_eq!(render(&input), replay);
    assert_eq!(jobs[0].project, A);
    assert!(!replay.to_string().contains("private-"));
    // T206 also consumes this summary fixture from before the optional table.
    let report = replay
        .as_object_mut()
        .unwrap()
        .remove("scheduling")
        .unwrap();
    assert_eq!(report["ready"], 1);
    assert_eq!(report["queued"], 1);
    assert!(report["decisions"]
        .as_array()
        .unwrap()
        .iter()
        .all(|d| d["actual"].is_null()));
    assert_eq!(replay, expected);
    for p in replay["projects"].as_array_mut().unwrap() {
        let proposal = &p["recommendations"][0];
        assert_eq!(proposal["adoption"], "proposed");
        assert!(proposal["savings"].is_null());
        p["recommendations"] = Value::Null;
    }
    assert_eq!(replay, observed);
    input.simulation = None;
    assert_eq!(render(&input), observed);
}

fn project(key: &'static str, alias: u32) -> Project<'static> {
    Project {
        key,
        alias,
        ..Default::default()
    }
}

#[test]
fn offline_and_missing_telemetry_are_not_zero_or_inferred_from_requests() {
    let projects = [project(A, 1)];
    let jobs = [job("private-a", A)];
    let mut input = host(&projects);
    input.captured_at_ms = None;
    let unavailable = render(&input);
    assert_eq!(unavailable["freshness"], "unknown");
    assert!(unavailable["devices"].is_null() && unavailable["providers"].is_null());

    let mut offline = simulation(&jobs).devices[0];
    offline.1.available = false;
    let devices = [offline];
    input.simulation = Some(Simulation {
        devices: &devices,
        ..simulation(&jobs)
    });
    assert_eq!(render(&input), unavailable);
    input.captured_at_ms = Some(NOW);
    let samples = [
        DeviceSample {
            alias: 1,
            ..Default::default()
        },
        DeviceSample {
            alias: 2,
            observed_at_ms: Some(NOW - 5_001),
            cpu_used_pct: Some(12.5),
            memory_used_pct: Some(f64::INFINITY),
            ..Default::default()
        },
    ];
    input.devices = Some(&samples);
    input.providers = Some(&[]);
    let result = render(&input);
    assert_eq!(result["providers"], json!([]));
    assert_eq!(result["devices"][0]["freshness"], "unknown");
    assert!(result["devices"][0]["expensive_builds"].is_null());
    assert_eq!(result["devices"][1]["freshness"], "stale");
    assert_eq!(result["devices"][1]["cpu_used_pct"], 12.5);
    assert!(result["devices"][1]["memory_used_pct"].is_null());
    let p = &result["projects"][0];
    for field in [
        "running",
        "queued",
        "queue_reasons",
        "bottlenecks",
        "evidence",
        "cohort",
        "recent",
    ] {
        assert!(p[field].is_null(), "{field}");
    }
    assert!(p["recommendations"][0]["reason"]
        .as_str()
        .unwrap()
        .contains("Device unavailable"));
    assert!(p["recommendations"][0]["savings"].is_null());
}

#[test]
fn only_confirmed_public_models_and_timestamped_account_usage_are_visible() {
    let samples = [
        (None, (0.0, 0)),
        (Some("UNKNOWN"), (101.0, NOW - 10_000)),
        (Some("default"), (-1.0, NOW - 10_000)),
        (Some("private-token"), (f64::NAN, NOW - 10_000)),
        (Some("private@example.org"), (45.0, NOW + 1)),
        (Some("unconfirmed"), (45.0, NOW)),
    ]
    .map(|(confirmed_model, quota)| ProviderSample {
        provider: Provider::Claude,
        account_alias: None,
        confirmed_model,
        public_models: &["demo-model", "UNKNOWN", "default", "unconfirmed"],
        observed_quota: Some(quota),
    });
    let mut input = host(&[]);
    input.captured_at_ms = Some(NOW - 10_000);
    input.providers = Some(&samples);
    let devices = [DeviceSample {
        alias: 1,
        observed_at_ms: Some(NOW),
        cpu_used_pct: Some(55.0),
        ..Default::default()
    }];
    input.devices = Some(&devices);
    let result = render(&input);
    assert_eq!(result["freshness"], "stale");
    assert!(result["devices"][0]["cpu_used_pct"].is_null());
    for p in result["providers"].as_array().unwrap() {
        assert!(p["confirmed_model"].is_null() && p["observed_quota"].is_null());
    }
    assert!(!result.to_string().contains("private"));
}

#[test]
fn repeated_task_ids_are_local_and_a_bad_batch_cannot_poison_its_neighbor() {
    let a = batch(A).to_string();
    let render_pair = |b: &str| {
        let projects = [
            Project {
                observed_metrics: Some(&a),
                ..project(A, 1)
            },
            Project {
                observed_metrics: Some(b),
                ..project(B, 2)
            },
        ];
        render(&host(&projects))["projects"].take()
    };
    let mut b = batch(B);
    for row in b["rows"].as_array_mut().unwrap() {
        if row["side"] == "candidate" {
            row["outcome"] = json!("failed");
        }
    }
    let observed = render_pair(&b.to_string());
    assert_eq!(observed[0]["recent"]["completed"], 2);
    assert_eq!(observed[1]["recent"]["completed"], 0);
    assert_eq!(observed[1]["recent"]["tasks_per_hour"], 0.0);
    assert_eq!(observed[1]["cohort"]["completed"], 2);

    let reject = |batch: &str| {
        let result = render_pair(batch);
        assert_eq!(result[0], observed[0]);
        assert!(result[1]["recent"].is_null() && result[1]["cohort"].is_null());
        assert!(result[1]["evidence"].is_null());
    };
    reject(&a);
    reject("{");
    reject(&format!("{b}{}", " ".repeat(64 * 1024)));
    for (field, value) in [
        ("project", json!(A)),
        ("model_confirmed", json!(false)),
        ("model", json!("unknown")),
        ("model", json!("default")),
        ("model", json!("other")),
        ("outcome", json!("unknown")),
        ("kind", json!("simulated")),
    ] {
        let mut invalid = b.clone();
        invalid["rows"][1][field] = value;
        reject(&invalid.to_string());
    }
    for kind in ["simulated", "projected"] {
        let mut hypothetical = b.clone();
        for row in hypothetical["rows"].as_array_mut().unwrap() {
            row["kind"] = json!(kind);
        }
        reject(&hypothetical.to_string());
    }
    b["rows"].as_array_mut().unwrap().pop();
    reject(&b.to_string());
}

#[test]
fn verification_v1_is_a_private_audit_even_alongside_valid_task_rows() {
    // T203 checks only the join fields. Even a joined "ready" report cannot
    // mint task outcomes, publish decision text or override host evidence.
    let binding = json!({
        "schema_version": 1, "repository": A, "integration_candidate": "private-candidate",
        "source_revision": "private-head", "base_revision": "private-base",
        "policy_revision": "private-policy"
    });
    let mut plan = binding.clone();
    plan["required_checks"] = json!([{"check_id":"private-check"}]);
    let mut result = binding.clone();
    result["check_id"] = json!("private-check");
    result["outcome"] = json!("passed");
    result["duration_ms"] = json!(120);
    let mut decision = binding;
    decision["status"] = json!("ready");
    decision["reasons"] = json!(["private-reason"]);
    let exchange = json!({"plan":plan, "results":[result], "decision":decision});
    let audit = json!({"kind":"observed","verification_v1":exchange}).to_string();
    let report = metrics::aggregate(&audit).unwrap();
    assert_eq!(report["verification_v1"]["reported_duration_sum_ms"], 120);
    assert!(report["candidate"].is_null());
    let mut mixed = batch(A);
    mixed["verification_v1"] = exchange;

    let observe = |observed_metrics: Option<&str>| {
        render(&host(&[Project {
            observed_metrics,
            evidence: Some(EvidenceHealth::Missing),
            ..project(A, 1)
        }]))
    };
    let expected = observe(None);
    assert_eq!(expected["projects"][0]["evidence"]["health"], "missing");
    assert_eq!(observe(Some(&audit)), expected);
    assert_eq!(observe(Some(&mixed.to_string())), expected);
}

fn verify(id: &'static str, key: &'static str) -> Job<'static> {
    Job {
        verification: Some(Verification {
            digest: Some([7; 32]),
            trusted: true,
            independent: true,
            share_authorized: true,
            isolated_output: Some(id),
        }),
        ..job(id, key)
    }
}

#[test]
fn scheduling_matches_t206_without_promoting_placement_to_actual_state() {
    let projects = [
        Project {
            running: Some(0),
            queued: Some(2),
            ..project(A, 7)
        },
        Project {
            running: Some(1),
            queued: Some(1),
            ..project(B, 12)
        },
    ];
    let local = Request {
        device: "",
        provider: None,
        ..job("private-template", A).request
    };
    let jobs = [
        Job {
            state: State::Held,
            ready_ms: NOW,
            request: local,
            ..job("private-hold", A)
        },
        Job {
            ready_ms: NOW - 8,
            request: local,
            ..verify("private-leader", A)
        },
        Job {
            ready_ms: NOW - 6,
            request: Request {
                needs: Resources::default(),
                exclusive: Some("private-lock"),
                ..job("private-template", B).request
            },
            ..job("private-reason", B)
        },
        Job {
            ready_ms: NOW - 4,
            request: local,
            ..verify("private-join", A)
        },
        Job {
            ready_ms: NOW - 2,
            ..job("private-other", B)
        },
    ];
    let device = simulation(&jobs).devices[0].1;
    let devices = [("", device), ("private-device", device)];
    let observations = [
        JobObservation {
            project: B,
            id: "private-reason",
            status: Some(JobStatus::Working),
            device: Some(""),
        },
        JobObservation {
            project: A,
            id: "private-leader",
            status: Some(JobStatus::Queued),
            device: Some("private-device"),
        },
    ];
    let mut input = host(&projects);
    input.job_observations = Some(&observations);
    let actual = render(&input);
    input.simulation = Some(Simulation {
        coalesce: true,
        devices: &devices,
        providers: &[("private-provider", None)],
        ..simulation(&jobs)
    });
    let mut replay = render(&input);
    let expected: Value = serde_json::from_str(include_str!("scheduling.snapshot.json")).unwrap();
    assert_eq!(replay, expected);
    assert!(!replay.to_string().contains("private-"));

    // Changing telemetry cannot affect any part of the hypothetical allocation.
    let mut moved = observations;
    moved[1].device = Some("private-second-device");
    input.job_observations = Some(&moved);
    replay["scheduling"]["decisions"][1]["actual"]["device"] = json!("Remote 2");
    assert_eq!(render(&input), replay);
    input.job_observations = None;
    for row in replay["scheduling"]["decisions"].as_array_mut().unwrap() {
        row["actual"] = Value::Null;
    }
    assert_eq!(render(&input), replay);
    input.job_observations = Some(&observations);
    input.simulation = None;
    assert_eq!(render(&input), actual);
}

#[test]
fn observations_require_exact_project_and_attempt_and_unambiguous_bounded_input() {
    let projects = [project(A, 7), project(B, 12)];
    let jobs = [job("private-job", A)];
    let mut input = host(&projects);
    input.simulation = Some(simulation(&jobs));
    let advice = render(&input);
    let row = JobObservation {
        project: A,
        id: jobs[0].id,
        device: Some("private-device"),
        status: Some(JobStatus::Working),
    };
    let mismatches = [
        JobObservation { project: B, ..row },
        JobObservation {
            id: "private-old",
            ..row
        },
    ];
    let duplicates = [
        row,
        JobObservation {
            status: Some(JobStatus::Stopped),
            ..row
        },
    ];
    let mut excess = [mismatches[0]; 257];
    excess[0] = row;
    for observations in [&mismatches[..], &duplicates[..], &excess[..]] {
        input.job_observations = Some(observations);
        assert_eq!(render(&input), advice);
    }
    let too_long = "x".repeat(129);
    let partial = [JobObservation {
        device: Some(&too_long),
        ..row
    }];
    input.job_observations = Some(&partial);
    assert_eq!(
        render(&input)["scheduling"]["decisions"][0]["actual"],
        json!({"status":"working","device":null})
    );
    let placement_only = [JobObservation {
        status: None,
        device: Some(""),
        ..row
    }];
    input.job_observations = Some(&placement_only);
    assert_eq!(
        render(&input)["scheduling"]["decisions"][0]["actual"],
        json!({"status":null,"device":""})
    );
}

#[test]
fn reconciliation_uses_attempt_aliases_and_never_supplies_actual_status() {
    let projects = [project(A, 7)];
    let mut jobs = [job("private-attempt", A)];
    jobs[0].request.needs.compile_slots = u64::MAX;
    let expired = Lease {
        id: jobs[0].id,
        request: jobs[0].request,
        expires_ms: NOW,
        interrupted: false,
    };
    let leases = [
        expired,
        Lease {
            id: "private-orphan",
            ..expired
        },
    ];
    let mut input = host(&projects);
    input.simulation = Some(Simulation {
        leases: &leases,
        ..simulation(&jobs)
    });
    let result = render(&input);
    let schedule = &result["scheduling"];
    let row = &schedule["decisions"][0];
    assert_eq!(schedule["reconcile"], json!([row["id"], "Job 2"]));
    assert_eq!(row["action"], json!({"Defer":"Outstanding"}));
    assert!(row["actual"].is_null());
    assert!(row["request"]["needs"]["compile_slots"].is_null());
    assert!(!result.to_string().contains("private-"));
    input.simulation = Some(simulation(&[]));
    assert_eq!(
        render(&input)["scheduling"],
        json!({"ready":0,"queued":0,"decisions":[],"reconcile":[]})
    );
}

#[test]
fn hypothetical_sharing_is_project_local_and_leader_ids_stay_private() {
    let projects = [project(A, 1), project(B, 2)];
    let jobs = [
        verify("private-a1", A),
        verify("private-a2", A),
        verify("private-b", B),
    ];
    let mut input = host(&projects);
    input.simulation = Some(Simulation {
        coalesce: true,
        ..simulation(&jobs)
    });
    let result = render(&input);
    let first = &result["projects"][0]["recommendations"][0];
    let second = &result["projects"][1]["recommendations"][0];
    assert!(first["action"]
        .as_str()
        .unwrap()
        .contains("1 waiting for shared results"));
    assert!(second["action"].as_str().unwrap().contains("1 deferred"));
    assert!(second["reason"]
        .as_str()
        .unwrap()
        .contains("Shared build limit"));
    assert!(!result.to_string().contains("private"));
}

#[test]
fn incomplete_recovery_or_excess_input_suppresses_the_whole_simulation() {
    let projects = [Project {
        running: Some(1),
        ..project(A, 1)
    }];
    let jobs = [job("private-a", A)];
    let mut input = host(&projects);
    let actual = render(&input);
    let expired = Lease {
        id: "private-lease",
        request: jobs[0].request,
        expires_ms: NOW - 1,
        interrupted: true,
    };
    let leases = [expired];
    input.simulation = Some(Simulation {
        leases: &leases,
        ..simulation(&jobs)
    });
    let held = render(&input);
    assert!(held["projects"][0]["recommendations"][0]["reason"]
        .as_str()
        .unwrap()
        .contains("Shared build limit"));
    assert!(!held.to_string().contains("private"));

    let excess_leases = [expired; 257];
    let duplicates = [expired; 2];
    let excess_jobs = [jobs[0]; 257];
    let foreign = [job("private-b", B)];
    let repeated = [jobs[0], job("private-a", A)];
    let blank = [job(" ", A)];
    for sim in [
        Simulation {
            reconciled: false,
            ..simulation(&jobs)
        },
        Simulation {
            leases: &duplicates,
            ..simulation(&jobs)
        },
        Simulation {
            leases: &excess_leases,
            ..simulation(&jobs)
        },
        simulation(&excess_jobs),
        simulation(&foreign),
        simulation(&repeated),
        simulation(&blank),
    ] {
        input.simulation = Some(sim);
        assert_eq!(render(&input), actual);
    }
}

#[test]
fn reject_ambiguous_or_unbounded_project_lists_instead_of_truncating() {
    assert!(snapshot(&host(&[project(A, 1), project(A, 2)])).is_none());
    // An unavailable snapshot serializes as the null branch of T206's prop.
    let ambiguous = [project(A, 1), project(B, 1)];
    assert_eq!(
        serde_json::to_value(snapshot(&host(&ambiguous))).unwrap(),
        Value::Null
    );
    let keys: Vec<_> = (0..33).map(|i| format!("private-{i}")).collect();
    let projects: Vec<_> = keys
        .iter()
        .enumerate()
        .map(|(i, key)| Project {
            key,
            alias: i as u32,
            queue_reasons: Some(&[Reason::Cpu; 17]),
            ..Default::default()
        })
        .collect();
    let at_limit = render(&host(&projects[..32]));
    assert_eq!(at_limit["projects"].as_array().unwrap().len(), 32);
    assert!(at_limit["projects"][0]["queue_reasons"].is_null());
    assert!(snapshot(&host(&projects)).is_none());
}

#[test]
fn one_local_report_is_shared_without_changing_other_devices_or_project_advice() {
    let projects = [project(A, 1), project(B, 2)];
    let jobs = [job("private-a", A), job("private-b", B)];
    let remote = [DeviceSample {
        alias: 7,
        observed_at_ms: Some(NOW),
        cpu_used_pct: Some(15.0),
        ..Default::default()
    }];
    let mut input = host(&projects);
    input.devices = Some(&remote);
    input.simulation = Some(simulation(&jobs));
    let before = render(&input);
    let report = json!({
        "sampled_at_ms": NOW - 30_000, "interval_ms": 2_000, "cpu_percent": 40.0,
        "memory_total_bytes": 1_048_576, "memory_available_bytes": 102_400,
        "gpu_percent": 93, "device": "private-device", "pressure":{"cpu_some_avg10":98},
        "cgroup":{"memory_current_bytes":500, "memory_max_bytes":1024}
    });
    input.local_resources = Some(&report);
    let mut after = render(&input);
    let devices = after["devices"].as_array_mut().unwrap();
    assert_eq!(devices.len(), 2);
    assert_eq!(
        devices.remove(0),
        json!({
            "device":"Local", "observed_at_ms": NOW - 30_000, "freshness":"fresh",
            "cpu_used_pct":40.0, "memory_used_pct":90.234375,
            "expensive_builds":null, "reasoning":null
        })
    );
    assert_eq!(after, before);
    input.local_resources = None;
    assert_eq!(render(&input), before);
}

#[test]
fn local_telemetry_expires_at_thirty_seconds_even_with_a_longer_host_window() {
    for (time, expected) in [
        (json!(NOW - 30_001), "stale"),
        (json!(NOW), "unknown"),
        (json!(NOW + 1), "unknown"),
        (json!(0), "unknown"),
        (Value::Null, "unknown"),
    ] {
        let report = json!({
            "sampled_at_ms":time, "interval_ms":2_000, "cpu_percent":70,
            "memory_total_bytes":200, "memory_available_bytes":50
        });
        let mut input = host(&[]);
        input.captured_at_ms = Some(NOW - 1);
        input.fresh_for_ms = 120_000;
        input.local_resources = Some(&report);
        let local = &render(&input)["devices"][0];
        assert_eq!(local["freshness"], expected);
        assert_eq!(
            local["observed_at_ms"],
            if expected == "stale" {
                time
            } else {
                Value::Null
            }
        );
        assert!(local["cpu_used_pct"].is_null() && local["memory_used_pct"].is_null());
    }
}

#[test]
fn local_cpu_and_memory_are_independent_and_only_measured_zero_survives() {
    let usage = |sample: Value| {
        let mut input = host(&[]);
        input.local_resources = Some(&sample);
        let local = &render(&input)["devices"][0];
        assert_eq!(local["device"], "Local");
        json!([local["cpu_used_pct"], local["memory_used_pct"]])
    };
    let base = json!({"sampled_at_ms":NOW,"interval_ms":1,"cpu_percent":0,
        "memory_total_bytes":200,"memory_available_bytes":200});
    assert_eq!(usage(base.clone()), json!([0.0, 0.0]));
    assert_eq!(
        usage(
            json!({"sampled_at_ms":NOW,"interval_ms":null,"cpu_percent":null,
        "memory_total_bytes":200,"memory_available_bytes":0})
        ),
        json!([null, 100.0])
    );
    for invalid in [
        Value::Null,
        json!({}),
        json!({"sampled_at_ms":NOW,
        "gpu_percent":100,"cgroup":{"memory_current_bytes":10,"memory_max_bytes":20}}),
    ] {
        assert_eq!(usage(invalid), json!([null, null]));
    }
    for (field, bad) in [
        ("interval_ms", json!(0)),
        ("interval_ms", json!(30_001)),
        ("interval_ms", Value::Null),
        ("cpu_percent", json!(101)),
        ("cpu_percent", json!(-1)),
        ("cpu_percent", Value::Null),
    ] {
        let mut report = base.clone();
        report[field] = bad;
        assert_eq!(usage(report), json!([null, 0.0]));
    }
    for (field, bad) in [
        ("memory_total_bytes", json!(0)),
        ("memory_total_bytes", Value::Null),
        ("memory_available_bytes", json!(201)),
        ("memory_available_bytes", Value::Null),
    ] {
        let mut report = base.clone();
        report[field] = bad;
        assert_eq!(usage(report), json!([0.0, null]));
    }
}

#[test]
fn local_device_counts_against_the_shared_device_bound() {
    let others: Vec<_> = (1..=32)
        .map(|alias| DeviceSample {
            alias,
            ..Default::default()
        })
        .collect();
    let mut input = host(&[]);
    input.local_resources = Some(&Value::Null);
    input.devices = Some(&others[..31]);
    assert_eq!(render(&input)["devices"].as_array().unwrap().len(), 32);
    input.devices = Some(&others);
    assert!(render(&input)["devices"].is_null());
}

fn discovery_profile(digit: &str) -> Value {
    json!({
        "version": 1, "catalog_version": discovery::CATALOG_VERSION,
        "fingerprint": digit.repeat(64), "complete": true,
        "requirements": ["full", "check"], "impact": {"scope":"full_project"},
        "suggestions": {"check":[{"cwd":"private-dir","argv":["npm", "run", "check"]}]}
    })
}

#[test]
fn discovery_deferrals_preserve_the_entire_last_good_state() {
    let project = project(A, 1);
    let saved = json!({
        "profile":discovery_profile("a"), "previous":discovery_profile("b"),
        "overrides":{"checks":["private-custom"]}, "caller_field":42
    });
    let mut replay = DiscoveryReplay::new(&project, &saved).unwrap();
    for event in [Refresh::Inactive, Refresh::Offline, Refresh::Active(None)] {
        assert!(!replay.observe(&project, event));
        assert_eq!(replay.state(), &saved);
    }
    let mut partial = discovery_profile("c");
    partial["complete"] = json!(false);
    partial["gaps"] = json!(["root unavailable or unsafe"]);
    let mut newer = discovery_profile("d");
    newer["version"] = json!(2);
    for candidate in [
        Value::Null,
        json!({}),
        partial,
        newer,
        discovery_profile("x"),
    ] {
        assert!(!replay.observe(&project, Refresh::Active(Some(&candidate))));
        assert_eq!(replay.state(), &saved);
    }
    let mut invalid_checkpoint = saved.clone();
    invalid_checkpoint["previous"]["complete"] = json!(false);
    let mut replay = DiscoveryReplay::new(&project, &invalid_checkpoint).unwrap();
    assert!(!replay.observe(&project, Refresh::Rollback));
    assert_eq!(replay.state(), &invalid_checkpoint);
}

#[test]
fn discovery_replays_private_profiles_and_rollback_holds_per_project() {
    let projects = [project(A, 1), project(B, 2)];
    let [a, b] = &projects;
    let mut input = host(&projects);
    let local = json!({"sampled_at_ms":NOW,"interval_ms":1000,"cpu_percent":25});
    input.local_resources = Some(&local);
    let before = render(&input);

    let first = discovery_profile("a");
    let next = discovery_profile("b");
    let saved = json!({"overrides":{"tool":"private-user"},"other":42});
    let mut replay = DiscoveryReplay::new(a, &saved).unwrap();
    assert!(replay.observe(a, Refresh::Active(Some(&first))));
    assert!(!replay.observe(a, Refresh::Active(Some(&first))));
    assert!(!replay.observe(b, Refresh::Active(Some(&next))));
    assert_eq!(replay.state()["profile"], first);
    assert!(replay.observe(a, Refresh::Active(Some(&next))));
    assert_eq!(replay.state()["previous"], first);
    assert_eq!(replay.state()["profile"], next);
    assert_eq!(replay.state()["overrides"], saved["overrides"]);

    // Resume with the host's latest overrides, independent of the profile.
    let mut resumed = replay.state().clone();
    resumed["overrides"]["tool"] = json!("private-edited");
    let mut replay = DiscoveryReplay::new(a, &resumed).unwrap();
    assert!(!replay.observe(b, Refresh::Rollback));
    assert!(replay.observe(a, Refresh::Rollback));
    assert!(!replay.observe(a, Refresh::Rollback));
    assert!(!replay.observe(a, Refresh::Active(Some(&next))));
    assert_eq!(replay.state()["profile"], first);
    assert_eq!(replay.state()["overrides"], resumed["overrides"]);
    assert_eq!(replay.state()["other"], 42);

    let mut independent = DiscoveryReplay::new(b, &Value::Null).unwrap();
    assert!(independent.observe(b, Refresh::Active(Some(&next))));
    assert!(replay.observe(a, Refresh::Active(Some(&discovery_profile("c")))));
    assert_eq!(independent.state()["profile"], next);
    assert_eq!(render(&input), before);
    assert!(!before.to_string().contains("private"));
}

#[test]
fn discovery_rejects_excess_input_or_output_without_losing_the_checkpoint() {
    let project = project(A, 1);
    let profile = discovery_profile("a");
    let saved = json!({"profile":profile,"overrides":{"note":"x".repeat(1_900_000)}});
    let mut replay = DiscoveryReplay::new(&project, &saved).unwrap();
    let mut candidate = discovery_profile("b");
    // Fits the candidate budget alone but cannot fit with the saved overrides.
    candidate["notes"] = json!("x".repeat(300_000));
    assert!(!replay.observe(&project, Refresh::Active(Some(&candidate))));
    assert_eq!(replay.state(), &saved);

    let mut small = DiscoveryReplay::new(&project, &Value::Null).unwrap();
    candidate["notes"] = json!("x".repeat(512 * 1024));
    assert!(!small.observe(&project, Refresh::Active(Some(&candidate))));
    let mut nested = Value::Null;
    for _ in 0..33 {
        nested = Value::Array(vec![nested]);
    }
    candidate["notes"] = nested;
    assert!(!small.observe(&project, Refresh::Active(Some(&candidate))));
    assert!(small.state().is_null());
}

#[test]
fn verification_windows_match_the_dashboard_fixture_without_changing_live_fields() {
    let projects = [project(A, 7), project(B, 12)];
    let mut input = host(&projects);
    // One synthetic T207 reading at the last fresh millisecond. Measured
    // zero CPU is distinct from an expired reading and unknown workloads.
    let local = json!({
        "sampled_at_ms": NOW - 30_000, "interval_ms": 2_000, "cpu_percent": 0.0,
        "memory_total_bytes": 1_048_576, "memory_available_bytes": 262_144,
        "device": "private-device", "gpu_percent": 93
    });
    input.local_resources = Some(&local);
    input.providers = Some(&[ProviderSample {
        provider: Provider::Codex,
        account_alias: None,
        confirmed_model: None,
        public_models: &["demo-model"],
        observed_quota: None,
    }]);
    let before = render(&input);

    // Repeated pair IDs across projects must still yield four separate pairs.
    let mut observed = batch(A);
    let mut second = batch(B);
    observed["rows"]
        .as_array_mut()
        .unwrap()
        .append(second["rows"].as_array_mut().unwrap());
    for row in observed["rows"].as_array_mut().unwrap() {
        row["expenditure_usd_micros"] = json!(0);
    }
    let mut simulated = batch(A);
    simulated["compare_models"] = json!(true);
    for row in simulated["rows"].as_array_mut().unwrap() {
        row["kind"] = json!("simulated");
        if row["side"] == "candidate" {
            row["model"] = json!("private-variant");
        }
    }
    let mut projected = batch(B);
    for row in projected["rows"].as_array_mut().unwrap() {
        row["kind"] = json!("projected");
    }
    projected["rows"][1]["model"] = json!("default");
    let windows = [observed, simulated, projected].map(|v| v.to_string());
    let batches = windows.each_ref().map(String::as_str);
    input.verification = Some(&batches);
    let mut result = render(&input);
    let expected: Value = serde_json::from_str(include_str!("verification.snapshot.json")).unwrap();
    assert_eq!(result, expected);
    let reports = &result["verification"];
    assert_eq!(reports[0]["matched_merges"], 4);
    assert_eq!(reports[0]["candidate"]["expenditure_usd_micros"], 0);
    assert_eq!(reports[1]["compare_models"], true);
    assert_eq!(reports[1]["target_30_pct_met"], false);
    assert!(reports[1]["candidate"]["expenditure_usd_micros"].is_null());
    assert_eq!(reports[2]["matched_merges"], 1);
    assert!(reports[2]["compute_per_merge_savings_pct"].is_null());
    assert_eq!(
        reports[2]["unconfirmed_models"],
        json!([{"id":"Pair 1","side":"candidate","reported_model":null}])
    );
    assert!(!result.to_string().contains("private"));
    result.as_object_mut().unwrap().remove("verification");
    assert_eq!(result, before);

    // Expiring the shared sample cannot change either project's comparisons.
    input.now_ms += 1;
    let expired = render(&input);
    assert_eq!(expired["verification"], expected["verification"]);
    assert_eq!(expired["projects"], expected["projects"]);
    let device = &expired["devices"][0];
    assert_eq!(device["freshness"], "stale");
    assert!(device["cpu_used_pct"].is_null() && device["memory_used_pct"].is_null());
}

#[test]
fn verification_preserves_t203_vetoes_losses_and_unmatched_unknowns() {
    let projects = [project(A, 1), project(B, 2)];
    let compare = |batch: Value| {
        let serialized = batch.to_string();
        let batches = [serialized.as_str()];
        let mut input = host(&projects);
        input.verification = Some(&batches);
        render(&input)["verification"][0].take()
    };
    let mut failing = batch(A);
    failing["rows"][1]["checks"]["private-unit"] = json!("fail");
    let report = compare(failing);
    assert_eq!(report["regressions"], json!(["failed_check", "first_pass"]));
    assert_eq!(report["target_30_pct_met"], false);
    assert_eq!(report["compute_per_merge_savings_pct"], 50.0);
    assert!(report.get("pairs").is_none());
    let mut loss = batch(A);
    for row in loss["rows"].as_array_mut().unwrap() {
        row["provider"] = json!("private-provider");
        if row["side"] == "candidate" {
            row["attempt_ms"] = json!([125]);
        }
    }
    let report = compare(loss);
    assert_eq!(report["compute_per_merge_savings_pct"], -25.0);
    assert!(!report.to_string().contains("private"));
    let mut unmatched = batch(A);
    for row in unmatched["rows"].as_array_mut().unwrap() {
        if row["side"] == "candidate" {
            row["project"] = json!(B);
        }
    }
    let report = compare(unmatched);
    assert_eq!(report["matched_merges"], 0);
    assert_eq!(report["insufficient_coverage"], true);
    assert_eq!(report["cohorts"], json!([]));
    assert!(report["baseline"]["accepted_per_hour"].is_null());
    assert!(report["candidate"]["compute_ms_per_merge"].is_null());
}

#[test]
fn verification_refuses_invalid_windows_without_cherry_picking_or_publishing_v1() {
    let projects = [project(A, 1)];
    let render_windows = |batches: &[&str]| {
        let mut input = host(&projects);
        input.verification = Some(batches);
        render(&input)
    };
    let absent = render(&host(&projects));
    assert_eq!(render_windows(&[])["verification"], json!([]));
    let valid = batch(A).to_string();
    let mut mixed = batch(A);
    mixed["rows"][0]["kind"] = json!("projected");
    let mut audit = batch(A);
    audit["verification_v1"] = json!({"decision":{"reasons":["private"]}});
    for bad in [
        "[]",
        "{",
        &mixed.to_string(),
        &batch(B).to_string(),
        &audit.to_string(),
        &format!("{valid}{}", " ".repeat(64 * 1024)),
    ] {
        assert_eq!(render_windows(&[&valid, bad]), absent);
    }
    assert_eq!(render_windows(&[valid.as_str(); 9]), absent);
}
