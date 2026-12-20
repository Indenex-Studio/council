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
        devices: None,
        providers: None,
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
    ];
    input.simulation = Some(simulation(&jobs));
    let mut replay = render(&input);
    let expected: Value =
        serde_json::from_str(include_str!("mixed-project.snapshot.json")).unwrap();
    assert_eq!(replay, expected);
    assert_eq!(render(&input), replay);
    assert_eq!(jobs[0].project, A);
    assert!(!replay.to_string().contains("private-"));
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
