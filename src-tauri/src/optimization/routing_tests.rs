//! Synthetic rows matching T208 events::begin, observe and limits at
//! b0e71c48ea7da903ec8c363cd1afb5ce482511ef. No provider or database.
use super::*;
use routing::{Account, CurrentRun};

const ALPHA: CurrentRun = CurrentRun {
    project: A,
    thread: "private-run-a",
    generation: 4,
};
const BETA: CurrentRun = CurrentRun {
    project: B,
    thread: "private-run-b",
    generation: 8,
};
const ACCOUNTS: &[Account] = &[
    Account {
        id: "private-one",
        alias: 4,
        provider: Provider::Codex,
        public_models: &["fixture-codex", "fixture-other"],
        runs: &[ALPHA],
    },
    Account {
        id: "private-two",
        alias: 5,
        provider: Provider::Claude,
        public_models: &["fixture-claude"],
        runs: &[BETA],
    },
];

fn rows() -> Value {
    json!({
        "agents":[
            {"thread_id":ALPHA.thread,"project_id":A,"provider":"codex","account_id":"private-one",
             "generation":4,"requested_model":"private-request","confirmed_model":"fixture-codex",
             "provider_thread_id":"private-session","effort":null,"speed":"standard",
             "reason":"Provider returned a different ID"},
            {"thread_id":BETA.thread,"project_id":B,"provider":"claude","account_id":"private-two",
             "generation":8,"requested_model":"fixture-claude","confirmed_model":null,
             "effort":null,"speed":"standard","reason":"Explicit request"}
        ],
        "usage":[
            {"provider":"codex","account_id":"private-one","thread_id":ALPHA.thread,"generation":4,
             "observed_at_ms":NOW,"remaining_pct":null,"weekly_remaining_pct":null,
             "reset_at_ms":null,"weekly_reset_at_ms":null,"input_tokens":80,"output_tokens":40,"basis":"turn"},
            {"provider":"claude","account_id":"private-two","thread_id":BETA.thread,"generation":8,
             "observed_at_ms":NOW-10,"remaining_pct":null,"weekly_remaining_pct":0,
             "reset_at_ms":null,"weekly_reset_at_ms":NOW+60000,"input_tokens":null,"output_tokens":null},
            {"provider":"codex","account_id":"private-one","thread_id":ALPHA.thread,"generation":4,
             "observed_at_ms":NOW-29000,"remaining_pct":62.5,"weekly_remaining_pct":99,
             "reset_at_ms":NOW+5000,"weekly_reset_at_ms":NOW+60000,"input_tokens":null,"output_tokens":null}
        ]
    })
}

fn capture(
    projects: &[Project<'_>],
    accounts: &[Account<'_>],
    start: Option<u64>,
    input: Option<&str>,
) -> Value {
    let mut h = host(projects);
    h.fresh_for_ms = 30_000;
    serde_json::to_value(routing::snapshot(h, start, accounts, input).unwrap()).unwrap()
}

fn observe(projects: &[Project<'_>], accounts: &[Account<'_>], data: &Value) -> Value {
    capture(projects, accounts, Some(NOW - 100), Some(&data.to_string()))
}

#[test]
fn t208_projection_matches_redacted_desktop_contract() {
    let view = observe(&[project(A, 7), project(B, 12)], ACCOUNTS, &rows());
    let expected: Value = serde_json::from_str(include_str!("routing.snapshot.json")).unwrap();
    assert_eq!(view, expected);
    let wire = view.to_string();
    for private in [
        "private-",
        "fixture-claude",
        "tokens",
        "requested_model",
        "thread_id",
        "generation",
    ] {
        assert!(!wire.contains(private));
    }
}

#[test]
fn only_current_provider_confirmations_can_name_an_account() {
    let projects = [project(A, 7)];
    let mut data = rows();
    let agent = &mut data["agents"][0];
    agent["requested_model"] = json!("fixture-codex");
    agent["model"] = json!("fixture-codex");
    data["models"] = json!([{"id":"fixture-codex","verified":true,"available":true}]);
    for unconfirmed in [Value::Null, json!("private-model"), json!("fixture-claude")] {
        data["agents"][0]["confirmed_model"] = unconfirmed;
        let view = observe(&projects, ACCOUNTS, &data);
        assert_eq!(view["providers"].as_array().unwrap().len(), 1);
        assert!(view["providers"][0]["confirmed_model"].is_null());
        assert_eq!(view["providers"][0]["observed_quota"]["used_pct"], 37.5);
    }
    for (field, wrong) in [
        ("project_id", json!(B)),
        ("thread_id", json!("private-old")),
        ("generation", json!(3)),
        ("provider", json!("claude")),
        ("account_id", json!("private-two")),
    ] {
        let mut data = rows();
        data["agents"][0][field] = wrong;
        assert_eq!(
            observe(&projects, ACCOUNTS, &data)["providers"],
            json!([]),
            "{field}"
        );
    }
}

#[test]
fn shared_account_is_scoped_before_consensus_and_window_selection() {
    let both = [project(A, 7), project(B, 12)];
    let runs = [ALPHA, BETA];
    let shared = [Account {
        runs: &runs,
        ..ACCOUNTS[0]
    }];
    let mut data = rows();
    data["agents"][1]["provider"] = json!("codex");
    data["agents"][1]["account_id"] = json!("private-one");
    data["agents"][1]["confirmed_model"] = json!("fixture-other");
    data["usage"][1]["provider"] = json!("codex");
    data["usage"][1]["account_id"] = json!("private-one");
    data["usage"][1]["remaining_pct"] = json!(100);
    data["usage"][1]["reset_at_ms"] = json!(NOW + 100);
    let a = observe(&both[..1], &shared, &data);
    let b = observe(&both[1..], &shared, &data);
    let ab = observe(&both, &shared, &data);
    assert_eq!(a["providers"][0]["confirmed_model"], "fixture-codex");
    assert_eq!(a["providers"][0]["observed_quota"]["used_pct"], 37.5);
    assert_eq!(b["providers"][0]["confirmed_model"], "fixture-other");
    assert_eq!(b["providers"][0]["observed_quota"]["used_pct"], 0.0);
    assert_eq!(ab["providers"].as_array().unwrap().len(), 1);
    assert!(ab["providers"][0]["confirmed_model"].is_null());
    assert_eq!(
        ab["providers"][0]["observed_quota"],
        b["providers"][0]["observed_quota"]
    );
    assert_eq!(ab["provider_expires_at_ms"], NOW + 100);
    assert_eq!(a["provider_expires_at_ms"], NOW + 1001);
    data["agents"][1]["confirmed_model"] = Value::Null;
    assert!(observe(&both, &shared, &data)["providers"][0]["confirmed_model"].is_null());
}

#[test]
fn quota_needs_a_scoped_five_hour_reading_and_its_own_clock() {
    let projects = [project(A, 7)];
    for (field, wrong) in [
        ("thread_id", json!(BETA.thread)),
        ("generation", json!(3)),
        ("account_id", json!("private-two")),
        ("provider", json!("claude")),
        ("remaining_pct", json!(101)),
        ("observed_at_ms", json!(NOW + 1)),
        ("observed_at_ms", json!(NOW - 30001)),
        ("observed_at_ms", Value::Null),
        ("reset_at_ms", Value::Null),
        ("reset_at_ms", json!(NOW)),
    ] {
        let mut data = rows();
        data["usage"][2][field] = wrong;
        let view = observe(&projects, ACCOUNTS, &data);
        assert!(view["providers"][0]["observed_quota"].is_null(), "{field}");
        assert_eq!(view["providers"][0]["confirmed_model"], "fixture-codex");
    }
    let mut data = rows();
    let limits = data["usage"][2].as_object_mut().unwrap();
    limits.remove("thread_id");
    limits.remove("generation");
    assert!(observe(&projects, ACCOUNTS, &data)["providers"][0]["observed_quota"].is_null());
    let mut data = rows();
    data["usage"][2]["observed_at_ms"] = json!(NOW - 30000);
    assert_eq!(
        observe(&projects, ACCOUNTS, &data)["provider_expires_at_ms"],
        NOW + 1
    );
    // A newer reset must suppress the older unexpired reading, even on a timestamp tie.
    data["usage"][0] = data["usage"][2].clone();
    data["usage"][0]["reset_at_ms"] = json!(NOW);
    assert!(observe(&projects, ACCOUNTS, &data)["providers"][0]["observed_quota"].is_null());
}

#[test]
fn expired_or_incomplete_captures_withhold_routes_without_changing_project_counts() {
    let mut p = project(A, 7);
    p.running = Some(2);
    let projects = [p];
    let input = rows().to_string();
    let read = |start, raw: Option<&str>| capture(&projects, ACCOUNTS, start, raw);
    for start in [None, Some(NOW + 1), Some(NOW - 30001)] {
        let view = read(start, Some(&input));
        assert!(view["providers"].is_null());
        assert_eq!(view["projects"][0]["running"], 2);
    }
    assert_eq!(
        read(Some(NOW - 30000), Some(&input))["provider_expires_at_ms"],
        NOW + 1
    );
    let baseline = read(Some(NOW), None);
    assert_eq!(baseline, render(&host(&projects)));
    let duplicate = json!({"agents":[rows()["agents"][0],rows()["agents"][0]],"usage":[]});
    let excess = json!({"agents":[],"usage":vec![json!({"provider":"codex","account_id":"private-one"});257]});
    for invalid in [
        "{}".into(),
        " ".repeat(65536) + &input,
        duplicate.to_string(),
        excess.to_string(),
    ] {
        assert_eq!(read(Some(NOW), Some(&invalid)), baseline);
    }
}
