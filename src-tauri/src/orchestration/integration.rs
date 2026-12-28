use super::*;
use crate::{
    backends::{turn, Account},
    paths::Paths,
    projects::{self, worker},
    state::AppState,
    store::{ProjectInput, Thread},
};
use std::{path::Path, sync::Arc, time::Duration};

mod queue_recovery;
mod standard_opus;

fn fake_proof(st: &AppState, a: &Account, id: &str) {
    st.store
        .conn()
        .execute(
            "INSERT INTO orchestration_subscription VALUES(?,?,?,'local',0,?,1)",
            params![a.id, a.kind.as_str(), id, i64::MAX],
        )
        .unwrap();
}

fn fixture() -> (Arc<AppState>, ProjectInput, String, Account, Account) {
    fixture_in(Path::new("/run/media/system/NVME2TB/WAR/council-test"))
}

/// A fixture for a test that writes to Council's folders: each has its own.
fn fixture_in(root: &Path) -> (Arc<AppState>, ProjectInput, String, Account, Account) {
    let store = Store::in_memory().unwrap();
    let a = store
        .add_account(BackendKind::Codex, "fake-a", None)
        .unwrap();
    let b = store
        .add_account(BackendKind::Claude, "fake-b", None)
        .unwrap();
    let input = ProjectInput {
        name: "Fake".into(),
        short: "fk".into(),
        coordinator_account_id: Some(a.id.clone()),
        coordinator_backend: Some("codex".into()),
        ..Default::default()
    };
    let p = store.create_project(&input).unwrap();
    let fake = format!("{}/tests/fakes/fake_routed.py", env!("CARGO_MANIFEST_DIR"));
    let settings = Settings {
        codex_path: fake.clone(),
        claude_path: fake,
        ..Default::default()
    };
    let state = Arc::new(AppState::new(
        Paths::under(root),
        store,
        settings,
    ));
    for account in [&a, &b] {
        let provider = account.kind.as_str();
        let id = format!("fixture-{provider}");
        fake_proof(&state, account, &id);
        let row = json!({"id":id,"account_id":account.id,"provider":provider,"source":"offline_fixture","account_available":true,"verified":true,"billing":"unknown","efforts":["medium","high"],"speeds":["standard"],"capabilities":["review","coding","leadership"]});
        state
            .store
            .conn()
            .execute(
                "INSERT INTO orchestration_models VALUES(?,?,?)",
                params![account.id, id, row.to_string()],
            )
            .unwrap();
    }
    (state, input, p.id, a, b)
}

fn worker_row(st: &AppState, p: &str, a: &Account) -> Thread {
    st.store
        .create_thread(
            p,
            "job",
            "wire objective",
            a.kind.as_str(),
            &a.id,
            None,
            "read_only",
            "user",
        )
        .unwrap()
}

async fn wait_session(st: &AppState, id: &str, session: &str) {
    for _ in 0..300 {
        let t = st.store.thread(id).unwrap();
        assert_ne!(t.status, "failed", "{:?}", t.error);
        if t.session_id.as_deref() == Some(session) && t.status == "idle" {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("No {session}: {:?}", st.store.thread(id).unwrap());
}

#[tokio::test]
async fn ipc_to_real_worker_loop_and_switch_with_fake_stdio() {
    let (st, mut config, p, a, b) = fixture();
    let t = st
        .store
        .create_thread_kind(
            &p,
            "seat",
            "wire objective",
            "codex",
            &a.id,
            None,
            "read_only",
            "user",
            "coordinator",
        )
        .unwrap();
    st.store
        .set_thread_worktree(&t.id, env!("CARGO_MANIFEST_DIR"), None, None)
        .unwrap();
    let input = json!({"scope":"project","project_id":p,"provider":"codex","policy":{"profile":"balanced","role_defaults":{"coordinator":{"model":"fixture-codex","effort":"high"}},"max_parallel":1,"max_retries":0}});
    let view = ipc::set_state(&st, input).unwrap();
    assert_eq!(view["benchmark"]["status"], "ok");
    assert!(view["supported_policy_fields"]
        .as_array()
        .unwrap()
        .contains(&json!("role_defaults")));
    let agent = json!({"scope":"agent","thread_id":t.id,"provider":"codex"});
    let preview = ipc::preview_state(&st, agent.clone()).unwrap();
    assert_eq!(preview["effort"], "high", "{preview}");
    projects::resume(st.clone(), st.sink(), &t.id, Some("probe".into()))
        .await
        .unwrap();
    wait_session(&st, &t.id, "codex-session").await;
    let snapshot = ipc::get_state(&st, agent.clone()).unwrap();
    assert_eq!(snapshot["agents"][0]["confirmed_effort"], "high");
    assert_eq!(snapshot["agents"][0]["confirmed_model"], "fixture-codex");
    let mut bad = agent.clone();
    bad["policy"] = json!({"model":"unknown","pinned":true});
    ipc::set_state(&st, bad).unwrap();
    assert!(projects::switch(st.clone(), st.sink(), &t.id, &a.id, None)
        .await
        .is_err());
    assert!(projects::is_running(&st, &t.id).await);
    let mut clear = agent;
    clear["policy"] = json!({});
    ipc::set_state(&st, clear).unwrap();
    projects::switch(st.clone(), st.sink(), &t.id, &a.id, None)
        .await
        .unwrap();
    wait_session(&st, &t.id, "codex-session").await;
    config.coordinator_backend = Some("claude".into());
    config.coordinator_account_id = Some(b.id.clone());
    st.store.update_project(&p, &config).unwrap();
    ipc::set_state(&st,json!({"scope":"agent","thread_id":t.id,"provider":"claude","policy":{"model":"fixture-claude","pinned":true,"effort":"medium"}})).unwrap();
    projects::switch(st.clone(), st.sink(), &t.id, &b.id, None)
        .await
        .unwrap();
    wait_session(&st, &t.id, "claude-session").await;
    let snapshot = ipc::get_state(&st, json!({"scope":"agent","thread_id":t.id})).unwrap();
    assert_eq!(snapshot["agents"][0]["provider"], "claude");
    assert_eq!(snapshot["agents"][0]["confirmed_model"], "fixture-claude");
    assert_eq!(snapshot["usage"][0]["input_tokens"], 17);
    projects::stop(&st, &t.id).await.unwrap();
}

#[tokio::test]
async fn exec_uses_policy_and_refuses_unverified_and_exhausted_accounts() {
    let (st, _, _, a, _) = fixture();
    let input = json!({"scope":"provider","provider":"codex","policy":{"profile":"balanced","effort":"high"}});
    ipc::set_state(&st, input).unwrap();
    let seat =
        || crate::chats::seat_spec(&st, &a, Path::new(env!("CARGO_MANIFEST_DIR")).to_owned());
    let spec = seat().await.unwrap();
    let out = turn::run(
        &spec,
        "exec probe",
        Default::default(),
        Duration::from_secs(5),
        |_, _| {},
    )
    .await
    .unwrap();
    assert_eq!(out.session_id.as_deref(), Some("exec-session"));
    events::limits(
        &st.store,
        &a.id,
        &json!({"primary":{"usedPercent":100,"windowDurationMins":300}}),
    )
    .unwrap();
    assert!(seat().await.is_err());
    events::catalog(&st.store, &a.id, &json!({"data":[{"model":"unknown"}]})).unwrap();
    let view = ipc::get_state(&st, json!({"scope":"provider","provider":"codex"})).unwrap();
    assert_eq!(view["models"][0]["billing"], "unknown");
    assert_eq!(view["models"][0]["available"], false);
}

#[tokio::test]
async fn dispatch_denies_dependency_capacity_and_exhausted_retries_before_spawn() {
    let (st, _, p, a, b) = fixture();
    let parent = worker_row(&st, &p, &b);
    let t = worker_row(&st, &p, &a);
    let child = || st.store.thread(&t.id).unwrap();
    dispatch::attach(
        &st.store,
        &t,
        &json!({"dependencies":[parent.id],"files":["src/a"]}),
    )
    .unwrap();
    ipc::set_state(
        &st,
        json!({"scope":"project","project_id":p,"policy":{"max_parallel":1,"max_retries":0}}),
    )
    .unwrap();
    let spec =
        crate::backends::LaunchSpec::chat_seat("must-not-start".into(), a.clone(), ".".into());
    let spawn = || worker::spawn(st.clone(), st.sink(), t.id.clone(), 0, spec.clone(), None);
    assert!(spawn()
        .await
        .unwrap_err()
        .to_string()
        .contains("dependencies"));
    st.store
        .set_thread_status(&parent.id, "done", None)
        .unwrap();
    assert_eq!(dispatch::hold(&st, &child()).unwrap(), None);
    let other = worker_row(&st, &p, &b);
    assert!(spawn().await.is_err());
    st.store.set_thread_status(&other.id, "idle", None).unwrap();
    st.store.set_thread_status(&t.id, "failed", None).unwrap();
    assert!(spawn()
        .await
        .unwrap_err()
        .to_string()
        .contains("retries_exhausted"));
    assert_eq!(child().generation, 0);
    assert!(!projects::is_running(&st, &t.id).await);
}

#[test]
fn independent_delegation_uses_the_other_provider_and_keeps_permissions() {
    let (st, _, p, a, b) = fixture();
    let author = worker_row(&st, &p, &b);
    let project = st.store.project(&p).unwrap();
    ipc::set_state(&st,json!({"scope":"project","project_id":p,"policy":{"profile":"balanced","cross_provider_review":"require","role_defaults":{"reviewer":{"effort":"high"}}}})).unwrap();
    let task = json!({"review_of":author.id,"task_kind":"review"});
    assert!(dispatch::validate_task(&st.store, &p, "edit_in_worktree", false, &task).is_err());
    // A read-only Codex cloud reviewer is allowed (projects::autopilot reads its verdict).
    assert!(dispatch::validate_task(&st.store, &p, "read_only", true, &task).is_ok());
    let pick = delegate(&st, &project, &task, &json!({"task":task})).unwrap();
    assert_eq!(pick.id, a.id);
    let reviewer = worker_row(&st, &p, &pick);
    dispatch::attach(&st.store, &reviewer, &task).unwrap();
    let selected = launch(
        &st.store,
        &st.settings(),
        &pick,
        Some(&p),
        Some(&reviewer.id),
        None,
        None,
    )
    .unwrap();
    assert_eq!(selected.effort.as_deref(), Some("high"));
    assert!(launch(
        &st.store,
        &st.settings(),
        &b,
        Some(&p),
        Some(&reviewer.id),
        None,
        None
    )
    .is_err());
}

#[test]
fn partial_limits_cannot_hide_exhaustion_or_mix_accounts() {
    let (st, _, p, a, b) = fixture();
    ipc::set_state(
        &st,
        json!({"scope":"project","project_id":p,"policy":{"profile":"balanced"}}),
    )
    .unwrap();
    let request =
        |acct: &Account| launch(&st.store, &st.settings(), acct, Some(&p), None, None, None);
    assert!(request(&a).is_ok());
    events::limits(
        &st.store,
        &a.id,
        &json!({"primary":{"usedPercent":100,"windowDurationMins":10080}}),
    )
    .unwrap();
    events::limits(
        &st.store,
        &a.id,
        &json!({"primary":{"usedPercent":0,"windowDurationMins":300}}),
    )
    .unwrap();
    assert!(request(&a).is_err());
    assert!(request(&b).is_ok());
}

#[tokio::test]
async fn mcp_refuses_missing_pin_and_wrong_owner_before_thread_creation() {
    use crate::mcp::{tools, Grant, Owner};
    let (st, _, p, _, _) = fixture();
    let mut grant = Grant {
        owner: Owner::Worker,
        project_id: p.clone(),
        thread_id: "caller".into(),
    };
    let args = json!({"backend":"codex","model":"missing","pinned":true,"title":"blocked","task":"no launch"});
    assert!(tools::call(&st, &grant, "spawn_worker", &args)
        .await
        .unwrap_err()
        .to_string()
        .contains("isn't available"));
    grant.owner = Owner::Coordinator;
    assert!(tools::call(&st, &grant, "spawn_worker", &args)
        .await
        .unwrap_err()
        .to_string()
        .contains("Routing blocked"));
    assert!(st.store.threads(Some(&p)).unwrap().is_empty());
}

#[test]
fn account_listing_is_not_a_subscription_attestation() {
    let (st, _, p, a, _) = fixture();
    st.store
        .conn()
        .execute("DELETE FROM orchestration_subscription", [])
        .unwrap();
    events::catalog(&st.store,&a.id,&json!({"data":[{"model":"fixture-codex","current":true,"supportedReasoningEfforts":[{"reasoningEffort":"medium"}]}]})).unwrap();
    let input = json!({"scope":"project","project_id":p,"provider":"codex","account_id":a.id,
    "policy":{"model":"fixture-codex","pinned":true},"models":[{"id":"fixture-codex","available":true,"billing":"subscription"}]});
    assert_eq!(ipc::preview_state(&st, input).unwrap()["status"], "blocked");
    let legacy = launch(&st.store, &st.settings(), &a, Some(&p), None, None, None).unwrap();
    assert!(legacy.model.is_none() && legacy.effort.is_none());
}

fn twin(st: &AppState, a: &Account) -> Account {
    let b = st
        .store
        .add_account(
            a.kind,
            "fake-twin",
            Some(Path::new("/run/media/system/NVME2TB/WAR/council-test/twin")),
        )
        .unwrap();
    st.store.conn().execute("INSERT INTO orchestration_models SELECT ?1,model,json_set(body,'$.account_id',?1) FROM orchestration_models WHERE account=?2",params![b.id,a.id]).unwrap();
    fake_proof(st, &b, "fixture-codex");
    b
}

#[test]
fn same_provider_quota_survives_token_flood_and_selects_only_eligible_account() {
    let (st, _, p, a, _) = fixture();
    let b = twin(&st, &a);
    let project = st.store.project(&p).unwrap();
    let args = json!({"backend":"codex","model":"fixture-codex","task_kind":"coding"});
    let options = json!({"task":{"task_kind":"coding"},"model":"fixture-codex"});
    let pick = |args: &Value| delegate(&st, &project, args, &options);
    events::limits(
        &st.store,
        &a.id,
        &json!({"primary":{"usedPercent":100,"windowDurationMins":300}}),
    )
    .unwrap();
    events::limits(
        &st.store,
        &a.id,
        &json!({"secondary":{"usedPercent":20,"windowDurationMins":10080}}),
    )
    .unwrap();
    events::limits(
        &st.store,
        &b.id,
        &json!({"primary":{"usedPercent":5,"windowDurationMins":300}}),
    )
    .unwrap();
    events::begin(&st.store, "tokens", Some(&p), &a, None, None, None).unwrap();
    for _ in 0..130 {
        events::observe(
            &st.store,
            "tokens",
            1,
            &json!({"type":"turn.completed","usage":{"input_tokens":4}}),
        )
        .unwrap();
    }
    let v = get(&st.store, &json!({"scope":"global"})).unwrap();
    assert_eq!(v["usage"][0]["input_tokens"], 4);
    assert!(v["usage"][0]["remaining_pct"].is_null());
    assert_eq!(pick(&args).unwrap().id, b.id);
    let mut fixed = args.clone();
    fixed["account"] = json!(a.id);
    assert!(pick(&fixed).is_err());
    let preview = |id: &str| {
        ipc::preview_state(&st,json!({"scope":"project","project_id":p,"provider":"codex","account_id":id,"policy":{"model":"fixture-codex"}})).unwrap()
    };
    assert_eq!(preview(&a.id)["status"], "blocked");
    assert_eq!(preview(&b.id)["status"], "selected");
    st.store.conn().execute("UPDATE orchestration_usage SET body=json_set(body,'$.observed_at_ms',1) WHERE account=?",[&a.id]).unwrap();
    assert!(preview(&a.id)["reason"]
        .as_str()
        .unwrap()
        .contains("unknown"));
}

#[test]
fn hard_fields_and_intersecting_restrictions_survive_preferences() {
    let (st, _, p, a, _) = fixture();
    let set =
        |policy: Value| ipc::set_state(&st, json!({"scope":"global","policy":policy})).unwrap();
    set(json!({"allowed":["fixture-codex"],"model":"fixture-codex","pinned":true}));
    ipc::set_state(&st,json!({"scope":"project","project_id":p,"policy":{"model":"missing","effort":"high","allowed":["fixture-codex","missing"]}})).unwrap();
    let preview = |policy: Value| {
        ipc::preview_state(&st,json!({"scope":"project","project_id":p,"provider":"codex","account_id":a.id,"policy":policy})).unwrap()
    };
    assert_eq!(preview(json!({}))["effort"], "high");
    assert_eq!(preview(json!({"effort":"medium"}))["effort"], "medium");
    for policy in [
        json!({"effort":"low"}),
        json!({"model":"missing"}),
        json!({"allowed":["missing"]}),
        json!({"denied":["fixture-codex"]}),
    ] {
        assert_eq!(preview(policy)["status"], "blocked");
    }
    set(json!({"effort":"high","pinned":true}));
    assert_eq!(preview(json!({"effort":"medium"}))["status"], "blocked");
    set(json!({"provider":"claude","denied":["fixture-codex"]}));
    assert_eq!(preview(json!({}))["status"], "blocked");
}

#[tokio::test]
async fn delegated_constraints_atomic_and_failed_switch_preserves_session() {
    let (st, _, p, a, b) = fixture();
    let other = twin(&st, &a);
    let options = json!({"account_id":a.id,"provider":"codex","model":"fixture-codex","effort":"high","speed":"standard","pinned":true,"task":{"risk":"standard"}});
    let n = projects::NewThread {
        project_id: p.clone(),
        title: "job".into(),
        task: "wire objective".into(),
        account_id: a.id.clone(),
        profile: "read_only".into(),
        model: Some("fixture-codex".into()),
        created_by: "coordinator".into(),
        issue: None,
        visual: false,
        cloud: false,
        device: None,
        start_from: None,
    };
    st.store.conn().execute_batch("CREATE TEMP TRIGGER fail_pin BEFORE INSERT ON orchestration_policy BEGIN SELECT RAISE(ABORT,'injected'); END;").unwrap();
    assert!(projects::prepare_thread(&st, &n, options.clone())
        .unwrap_err()
        .to_string()
        .contains("injected"));
    assert!(st.store.threads(Some(&p)).unwrap().is_empty());
    st.store
        .conn()
        .execute_batch("DROP TRIGGER fail_pin")
        .unwrap();
    let t = projects::prepare_thread(&st, &n, options).unwrap();
    let agent = json!({"scope":"agent","thread_id":t.id});
    let saved = ipc::get_state(&st, agent.clone()).unwrap();
    assert_eq!(
        saved["policy"],
        json!({"account_id":a.id,"provider":"codex","model":"fixture-codex","effort":"high","pinned":true,"speed":"standard"})
    );
    st.store
        .set_thread_session(&t.id, Some("original"))
        .unwrap();
    st.store.set_thread_status(&t.id, "stopped", None).unwrap();
    for (account, model) in [(&other, None), (&b, None), (&a, Some("missing".into()))] {
        assert!(
            projects::switch(st.clone(), st.sink(), &t.id, &account.id, model)
                .await
                .is_err()
        );
        let current = st.store.thread(&t.id).unwrap();
        assert_eq!(current.session_id.as_deref(), Some("original"));
        assert_eq!(current.generation, t.generation);
        assert_eq!(current.account_id, t.account_id);
    }
    let request = |acct: &Account| {
        launch(
            &st.store,
            &st.settings(),
            acct,
            Some(&p),
            Some(&t.id),
            None,
            None,
        )
    };
    assert_eq!(request(&a).unwrap().effort.as_deref(), Some("high"));
    assert!(request(&other).is_err());
    ipc::set_state(&st, json!({"scope":"agent","thread_id":t.id,"policy":{}})).unwrap();
    assert!(request(&other).is_ok());
}

#[tokio::test]
async fn assigned_provider_reserves_one_slot_only_after_route_validation() {
    let (st, _, p, a, b) = fixture();
    ipc::set_state(&st,json!({"scope":"project","project_id":p,"policy":{"profile":"balanced","max_parallel":2,"provider_caps":{"codex":1,"claude":1}}})).unwrap();
    let make = |risk: &str| {
        let t = worker_row(&st, &p, &a);
        st.store.set_thread_status(&t.id, "queued", None).unwrap();
        dispatch::attach(&st.store, &t, &json!({"risk":risk,"task_kind":"coding"})).unwrap();
        st.store.thread(&t.id).unwrap()
    };
    let mut ready = vec![];
    for risk in ["routine", "standard", "high", "critical"] {
        let t = make(risk);
        let plan = dispatch::snapshot(&st, &t).unwrap().unwrap();
        assert_eq!(plan["briefs"][&t.id]["risk"], risk);
        assert_eq!(plan["assignments"][&t.id], "codex");
        let route = ipc::preview_state(
            &st,
            json!({"scope":"agent","thread_id":t.id,"provider":"codex","account_id":a.id}),
        )
        .unwrap();
        assert_eq!(route["status"], "selected", "{route}");
        assert_eq!(
            route["effort"],
            if matches!(risk, "high" | "critical") {
                "high"
            } else {
                "medium"
            }
        );
        ready.push(t);
    }
    let x = &ready[2];
    let y = &ready[3];
    let spec = |t: &Thread| {
        let choice = launch(
            &st.store,
            &st.settings(),
            &a,
            Some(&p),
            Some(&t.id),
            None,
            None,
        )
        .unwrap();
        let mut spec = crate::backends::LaunchSpec::chat_seat(
            st.settings().codex_path.into(),
            a.clone(),
            env!("CARGO_MANIFEST_DIR").into(),
        );
        spec.model = choice.model;
        spec.effort = choice.effort;
        spec
    };
    let spawn = |t: &Thread, s| {
        worker::spawn(
            st.clone(),
            st.sink(),
            t.id.clone(),
            0,
            s,
            Some("probe".into()),
        )
    };
    let mut wrong = spec(x);
    wrong.account = b;
    assert!(spawn(x, wrong).await.is_err());
    let stale = spec(x);
    let deny = |policy: Value| {
        ipc::set_state(
            &st,
            json!({"scope":"agent","thread_id":x.id,"policy":policy}),
        )
        .unwrap()
    };
    deny(json!({"denied":["fixture-codex"]}));
    assert!(spawn(x, stale).await.is_err());
    assert_eq!(st.store.thread(&x.id).unwrap().generation, 0);
    assert!(dispatch::hold(&st, y).unwrap().is_none());
    deny(json!({}));
    let (one, two) = tokio::join!(spawn(x, spec(x)), spawn(y, spec(y)));
    assert_ne!(one.is_ok(), two.is_ok(), "{one:?} {two:?}");
    let (winner, waiting) = if one.is_ok() { (x, y) } else { (y, x) };
    wait_session(&st, &winner.id, "codex-session").await;
    let v = ipc::get_state(&st, json!({"scope":"agent","thread_id":winner.id})).unwrap();
    assert_eq!(v["agents"][0]["confirmed_effort"], "high");
    assert_eq!(v["agents"][0]["confirmed_model"], "fixture-codex");
    assert!(dispatch::hold(&st, waiting).unwrap().is_none());
    projects::stop(&st, &winner.id).await.unwrap();
}

#[tokio::test]
async fn switch_preview_and_wire_use_destination_even_on_same_provider() {
    let (st, mut config, p, a, _) = fixture();
    let b = twin(&st, &a);
    let t = st
        .store
        .create_thread_kind(
            &p,
            "seat",
            "wire objective",
            "codex",
            &a.id,
            Some("source-only"),
            "read_only",
            "user",
            "coordinator",
        )
        .unwrap();
    st.store
        .set_thread_worktree(&t.id, env!("CARGO_MANIFEST_DIR"), None, None)
        .unwrap();
    st.store
        .set_thread_session(&t.id, Some("source-session"))
        .unwrap();
    events::limits(
        &st.store,
        &a.id,
        &json!({"primary":{"usedPercent":100,"windowDurationMins":300}}),
    )
    .unwrap();
    ipc::set_state(
        &st,
        json!({"scope":"agent","thread_id":t.id,"provider":"codex","policy":{"effort":"high"}}),
    )
    .unwrap();
    let mut input = json!({"scope":"agent","thread_id":t.id,"provider":"codex","account_id":b.id,"policy":{"model":"fixture-codex"}});
    let route = ipc::preview_state(&st, input.clone()).unwrap();
    assert_eq!(route["account_id"], b.id, "{route}");
    assert_eq!(route["effort"], "high");
    // A copied, unpinned default below the floor must not become an explicit effort.
    let set_default = |effort: &str| {
        ipc::set_state(
            &st,
            json!({"scope":"agent","thread_id":t.id,"provider":"codex","policy":{"effort":effort}}),
        )
        .unwrap()
    };
    set_default("low");
    let mut echoed = input.clone();
    echoed["policy"]["effort"] = json!("low");
    assert_eq!(ipc::preview_state(&st, echoed).unwrap()["effort"], "medium");
    set_default("high");
    input["account_id"] = json!(a.id);
    assert_eq!(ipc::preview_state(&st, input).unwrap()["status"], "blocked");
    // Seat ownership still points to the source. Roll back the runner update on claim failure.
    assert!(projects::switch(
        st.clone(),
        st.sink(),
        &t.id,
        &b.id,
        Some("fixture-codex".into())
    )
    .await
    .is_err());
    let prior = st.store.thread(&t.id).unwrap();
    assert_eq!(prior.session_id.as_deref(), Some("source-session"));
    assert_eq!(prior.account_id, t.account_id);
    config.coordinator_account_id = Some(b.id.clone());
    st.store.update_project(&p, &config).unwrap();
    projects::switch(
        st.clone(),
        st.sink(),
        &t.id,
        &b.id,
        Some("fixture-codex".into()),
    )
    .await
    .unwrap();
    wait_session(&st, &t.id, "codex-session").await;
    let view = ipc::get_state(&st, json!({"scope":"agent","thread_id":t.id})).unwrap();
    let sent = &view["agents"][0];
    for (field, wire) in [
        ("model", "confirmed_model"),
        ("effort", "confirmed_effort"),
        ("speed", "speed"),
        ("provider", "provider"),
        ("account_id", "account_id"),
    ] {
        assert_eq!(route[field], sent[wire], "{field}");
    }
    projects::stop(&st, &t.id).await.unwrap();
}

#[test]
fn visual_preview_and_creation_agree_on_preferences_and_hard_requests() {
    let (st, _, p, a, _) = fixture();
    fake_proof(&st, &a, "fixture-visual");
    st.store
        .conn()
        .execute(
            "INSERT INTO orchestration_models SELECT account,'fixture-visual',
         json_set(body,'$.id','fixture-visual','$.capabilities[#]','vision')
         FROM orchestration_models WHERE account=? AND model='fixture-codex'",
            [&a.id],
        )
        .unwrap();
    let mut input = json!({"scope":"project","project_id":p,"provider":"codex","account_id":a.id,
        "policy":{"model":"fixture-codex"},"preview_kind":"policy"});
    assert_eq!(
        ipc::preview_state(&st, input.clone()).unwrap()["model"],
        "fixture-codex"
    );
    input["task"] = json!({"visual":true});
    let draft = ipc::preview_state(&st, input.clone()).unwrap();
    assert_eq!(draft["model"], "fixture-visual", "{draft}");
    ipc::set_state(&st, input.clone()).unwrap();
    input.as_object_mut().unwrap().remove("preview_kind");
    assert_eq!(
        ipc::preview_state(&st, input.clone()).unwrap()["status"],
        "blocked"
    );
    let mut n = projects::NewThread {
        project_id: p.clone(),
        title: "art".into(),
        task: "visual work".into(),
        account_id: a.id.clone(),
        profile: "read_only".into(),
        model: Some("fixture-codex".into()),
        created_by: "user".into(),
        issue: None,
        visual: true,
        cloud: false,
        device: None,
        start_from: None,
    };
    assert!(projects::prepare_thread(&st, &n, json!({})).is_err());
    n.model = None;
    input.as_object_mut().unwrap().remove("policy");
    let preview = ipc::preview_state(&st, input.clone()).unwrap();
    assert_eq!(preview["model"], draft["model"]);
    let t = projects::prepare_thread(&st, &n, json!({})).unwrap();
    st.store.set_thread_visual(&t.id, true).unwrap();
    let choice = launch(
        &st.store,
        &st.settings(),
        &a,
        Some(&p),
        Some(&t.id),
        None,
        None,
    )
    .unwrap();
    assert_eq!(preview["model"].as_str(), choice.model.as_deref());
    assert_eq!(preview["effort"].as_str(), choice.effort.as_deref());
    let mut pin = input.clone();
    pin["policy"] = json!({"model":"fixture-codex","pinned":true});
    ipc::set_state(&st, pin).unwrap();
    assert_eq!(ipc::preview_state(&st, input).unwrap()["status"], "blocked");
    assert!(projects::prepare_thread(&st, &n, json!({})).is_err());
}

#[test]
fn picker_constraints_include_only_applicable_hard_fields() {
    let (st, _, p, a, _) = fixture();
    let t = worker_row(&st, &p, &a);
    let request = json!({"scope":"project","project_id":p,"provider":"codex","account_id":a.id});
    let set = |v| save(&st.store, &v).unwrap();
    set(
        json!({"scope":"global","policy":{"allowed":["a","b"],"denied":["c"],"model":"preference"}}),
    );
    set(json!({"scope":"provider","provider":"codex","policy":{"effort":"high","pinned":true}}));
    set(
        json!({"scope":"project","project_id":p,"policy":{"allowed":["a"],"model":"a","pinned":true}}),
    );
    let result = ipc::get_state(&st, request.clone()).unwrap();
    assert_eq!(result["policy"], json!({}));
    assert_eq!(
        result["constraints"],
        json!({"model":"a","effort":"high","allowed":["a"],"denied":["c"],"pinned":true})
    );
    let mut agent = request;
    agent["scope"] = json!("agent");
    agent["thread_id"] = json!(t.id);
    assert_eq!(
        ipc::get_state(&st, agent.clone()).unwrap()["constraints"],
        result["constraints"]
    );
    set(json!({"scope":"agent","thread_id":t.id,"policy":{"model":"b","pinned":true}}));
    assert!(ipc::get_state(&st, agent).is_err());
}

#[tokio::test]
async fn t197_resume_existing_alias_only_on_original_runner() {
    let dir = tempfile::tempdir().unwrap();
    let (mut st, _, p, a, b) = fixture();
    Arc::get_mut(&mut st).unwrap().paths = Paths::under(dir.path());
    let t = st
        .store
        .create_thread(
            &p,
            "legacy",
            "resume",
            "claude",
            &b.id,
            Some("sonnet"),
            "read_only",
            "user",
        )
        .unwrap();
    let scratch = projects::scratch_dir(&st, &t.project_id, &t.id);
    crate::paths::private_dir(&scratch).unwrap();
    st.store
        .set_thread_worktree(&t.id, scratch.to_str().unwrap(), None, None)
        .unwrap();
    st.store
        .set_thread_session(&t.id, Some("legacy-session"))
        .unwrap();
    st.store.set_thread_status(&t.id, "stopped", None).unwrap();
    let g = events::begin(
        &st.store,
        &t.id,
        Some(&p),
        &b,
        Some(t.generation),
        Some("sonnet"),
        None,
    )
    .unwrap();
    events::observe(
        &st.store,
        &t.id,
        g,
        &json!({"type":"system","subtype":"init","model":"sonnet"}),
    )
    .unwrap();
    let resume = || projects::resume(st.clone(), st.sink(), &t.id, Some("continue".into()));
    st.store
        .conn()
        .execute("UPDATE threads SET model='Fable' WHERE id=?", [&t.id])
        .unwrap();
    assert!(resume().await.is_err());
    st.store
        .conn()
        .execute("UPDATE threads SET model='sonnet' WHERE id=?", [&t.id])
        .unwrap();
    assert!(
        projects::switch(st.clone(), st.sink(), &t.id, &a.id, Some("sonnet".into()))
            .await
            .is_err()
    );
    for policy in [json!({"profile":"balanced"}), json!({"denied":["sonnet"]})] {
        ipc::set_state(&st, json!({"scope":"global","policy":policy})).unwrap();
        assert!(resume().await.is_err());
    }
    ipc::set_state(&st, json!({"scope":"global","policy":{}})).unwrap();
    st.store.conn().execute("UPDATE orchestration_models SET body=json_set(body,'$.billing','credits') WHERE model='sonnet'",[]).unwrap();
    assert!(resume().await.is_err());
    st.store.conn().execute("UPDATE orchestration_models SET body=json_set(body,'$.billing','unknown') WHERE model='sonnet'",[]).unwrap();
    resume().await.unwrap();
    wait_session(&st, &t.id, "legacy-session").await;
    let view = ipc::get_state(&st, json!({"scope":"agent","thread_id":t.id})).unwrap();
    assert_eq!(view["agents"][0]["confirmed_model"], "sonnet");
    projects::stop(&st, &t.id).await.unwrap();
}

#[tokio::test]
async fn t197_competing_writers_cannot_skip_reservations() {
    for plain_first in [false, true] {
        let (st, _, p, a, _) = fixture();
        let make = || {
            let t = st
                .store
                .create_thread(
                    &p,
                    "writer",
                    "edit",
                    "codex",
                    &a.id,
                    None,
                    "edit_in_worktree",
                    "user",
                )
                .unwrap();
            st.store.set_thread_status(&t.id, "stopped", None).unwrap();
            st.store.thread(&t.id).unwrap()
        };
        let scoped = make();
        let plain = make();
        dispatch::attach(&st.store, &scoped, &json!({"files":["src"]})).unwrap();
        let start = |t: &Thread| {
            worker::spawn(
                st.clone(),
                st.sink(),
                t.id.clone(),
                0,
                crate::backends::LaunchSpec::chat_seat(
                    st.settings().codex_path.into(),
                    a.clone(),
                    env!("CARGO_MANIFEST_DIR").into(),
                ),
                None,
            )
        };
        let (x, y) = if plain_first {
            (&plain, &scoped)
        } else {
            (&scoped, &plain)
        };
        let (first, second) = tokio::join!(biased;start(x),start(y));
        first.unwrap();
        assert!(second.unwrap_err().to_string().contains("file_conflict"));
        assert_eq!(st.store.thread(&y.id).unwrap().generation, 0);
    }
}

#[tokio::test]
async fn t197_refresh_releases_only_expired_account_hold() {
    use crate::chats;
    let (st, _, p, a, b) = fixture();
    let now = crate::store::now_ms() / 1000;
    let project = st.store.project(&p).unwrap();
    let pick = || {
        delegate(
            &st,
            &project,
            &json!({"backend":"codex","account":a.id}),
            &json!({}),
        )
    };
    // The other provider is held too, so a held `a` can't be rerouted there.
    chats::set_limit(&st, &st.sink(), &b.id, true, Some(now + 7 * 86400));
    for reset in [None, Some(now + 3600)] {
        chats::set_limit(&st, &st.sink(), &a.id, true, reset);
        chats::refresh_codex_usage(&st).await;
        assert!(pick().is_err());
        chats::set_limit(&st, &st.sink(), &a.id, false, None);
    }
    for id in [&a.id, &b.id] {
        chats::set_limit(&st, &st.sink(), id, true, Some(now - 1));
    }
    assert!(pick().is_err());
    for (pct, reset) in [
        (20., None),
        (-1., Some(now + 60)),
        (20., Some(now - 1)),
        (100., Some(now + 60)),
    ] {
        chats::set_usage(&st, &st.sink(), &a.id, pct, reset);
        assert!(pick().is_err());
    }
    events::limits(
        &st.store,
        &a.id,
        &json!({"secondary":{"usedPercent":100,"windowDurationMins":10080,"resetsAt":now+86400}}),
    )
    .unwrap();
    events::limits(
        &st.store,
        &a.id,
        &json!({"secondary":{"usedPercent":10,"windowDurationMins":10080}}),
    )
    .unwrap();
    chats::set_usage(&st, &st.sink(), &a.id, 20., Some(now + 60));
    assert!(pick().is_err());
    chats::refresh_codex_usage(&st).await;
    assert_eq!(pick().unwrap().id, a.id);
    assert!(chats::limits(&st)
        .iter()
        .any(|x| x.account_id == b.id && x.limited));
}

#[test]
fn t197_failed_save_leaves_original_after_reopen() {
    let uri = format!("file:{}?mode=memory&cache=shared", uuid::Uuid::new_v4());
    let path = Path::new(&uri);
    let _keep_alive = rusqlite::Connection::open(path).unwrap();
    let store = Store::open(path).unwrap();
    let a = store.add_account(BackendKind::Codex, "A", None).unwrap();
    let b = store.add_account(BackendKind::Claude, "B", None).unwrap();
    let st = AppState::new(
        Paths::under(Path::new("/run/media/system/NVME2TB/WAR/council-test")),
        store,
        Settings::default(),
    );
    let good = json!({"scope":"provider","provider":"codex","account_id":a.id,"policy":{"profile":"balanced"}});
    ipc::set_state(&st, good.clone()).unwrap();
    let mut bad = good.clone();
    bad["policy"] = json!({"account_id":b.id});
    let before = st.store.change_count();
    assert!(ipc::set_state(&st, bad).is_err());
    assert_eq!(
        ipc::get_state(&st, good.clone()).unwrap()["policy"],
        good["policy"]
    );
    let after = st.store.change_count();
    drop(st);
    let reopened = Store::open(path).unwrap();
    assert_eq!(
        get(&reopened, &json!({"scope":"provider","provider":"codex"})).unwrap()["policy"],
        good["policy"]
    );
    assert_eq!(before, after);
}

#[tokio::test]
async fn t197_catalog_to_cloud_argv_and_expiring_owner_evidence() {
    let (st, mut config, p, a, _) = fixture();
    config.github_repo=Some("fake/repo".into());
    st.store.update_project(&p,&config).unwrap();
    st.store
        .conn()
        .execute("DELETE FROM orchestration_subscription", [])
        .unwrap();
    let mut page = json!({"data":[{"model":"fixture-codex","id":"display-id","hidden":false,"isDefault":true,"inputModalities":["text","image"],"supportedReasoningEfforts":[{"reasoningEffort":"high","description":"More reasoning"}]}],"nextCursor":null});
    events::catalog(&st.store, &a.id, &page).unwrap();
    let mut q = json!({"scope":"project","project_id":p,"provider":"codex","account_id":a.id,"cloud":true,"policy":{"model":"fixture-codex"}});
    let preview = |q: &Value| ipc::preview_state(&st, q.clone()).unwrap();
    assert_eq!(preview(&q)["status"], "blocked");
    let mut proof = json!({"account_id":a.id,"provider":"codex","transport":"local","action":"confirm","model":"fixture-codex","expires_at_ms":crate::store::now_ms()+60000});
    let confirm = |v: &Value| subscription::set(&st.store, v);
    assert!(confirm(&proof).is_err());
    proof["subscription_only"] = json!(true);
    confirm(&proof).unwrap();
    assert_eq!(preview(&q)["status"], "blocked");
    q["cloud"] = json!(false);
    assert_eq!(preview(&q)["effort"], "high");
    let spec = crate::chats::seat_spec(&st, &a, Path::new(env!("CARGO_MANIFEST_DIR")).to_owned())
        .await
        .unwrap();
    assert!(spec.model.is_none());
    ipc::set_state(&st,json!({"scope":"provider","provider":"codex","policy":{"model":"fixture-codex","pinned":true}})).unwrap();
    let spec = crate::chats::seat_spec(&st, &a, Path::new(env!("CARGO_MANIFEST_DIR")).to_owned())
        .await
        .unwrap();
    assert_eq!(
        turn::run(
            &spec,
            "exec probe",
            Default::default(),
            Duration::from_secs(5),
            |_, _| {}
        )
        .await
        .unwrap()
        .session_id
        .as_deref(),
        Some("exec-session")
    );
    ipc::set_state(
        &st,
        json!({"scope":"provider","provider":"codex","policy":{}}),
    )
    .unwrap();
    proof["transport"] = json!("cloud");
    confirm(&proof).unwrap();
    q["cloud"] = json!(true);
    let decision = preview(&q);
    assert_eq!(decision["status"], "selected", "{decision}");
    assert!(
        decision["effort"].is_null()
            && decision["reason"]
                .as_str()
                .unwrap()
                .contains("provider-managed")
    );
    q["policy"] = json!({"profile":"balanced"});
    assert_eq!(preview(&q)["status"], "blocked");
    proof["current_generation"] = json!(true);
    confirm(&proof).unwrap();
    assert_eq!(preview(&q)["status"], "selected");
    let n = projects::NewThread {
        project_id: p.clone(),
        title: "cloud".into(),
        task: "probe".into(),
        account_id: a.id.clone(),
        profile: "edit_in_worktree".into(),
        model: Some("fixture-codex".into()),
        created_by: "user".into(),
        issue: None,
        visual: false,
        cloud: true,
        device: None,
        start_from: None,
    };
    assert!(projects::prepare_thread(&st, &n, json!({"effort":"high"})).is_err());
    ipc::set_state(
        &st,
        json!({"scope":"global","policy":{"role_defaults":{"worker":{"effort":"high"}}}}),
    )
    .unwrap();
    assert!(projects::prepare_thread(&st, &n, json!({})).is_err());
    assert_eq!(preview(&q)["status"], "blocked");
    ipc::set_state(&st, json!({"scope":"global","policy":{}})).unwrap();
    let t = projects::prepare_thread(&st, &n, json!({})).unwrap();
    st.store.reserve_branch(&t.id,&st.store.project(&p).unwrap(),"fake","main").unwrap();
    st.store.set_thread_started(&t.id).unwrap();
    st.store
        .set_thread_cloud(&t.id, Some("fake-env"), "fake", "main")
        .unwrap();
    let route = || {
        launch(
            &st.store,
            &st.settings(),
            &a,
            Some(&p),
            Some(&t.id),
            n.model.as_deref(),
            None,
        )
    };
    let model = route().unwrap().model;
    let launcher = tempfile::tempdir().unwrap();
    projects::git::git(launcher.path(), &["init", "-q"]).unwrap();
    projects::git::git(launcher.path(), &["remote", "add", "origin", "https://github.com/fake/repo.git"]).unwrap();
    worker::spawn_cloud(
        st.clone(),
        st.sink(),
        t.id.clone(),
        t.generation,
        worker::CloudLaunch {
            program: st.settings().codex_path.into(),
            account: a.clone(),
            cwd: launcher.path().to_owned(),
            env: Some("fake-env".into()),
            model,
        },
        Some("cloud probe".into()),true,
    )
    .await
    .unwrap();
    wait_session(&st, &t.id, "cloud-session").await;
    st.store
        .conn()
        .execute(
            "UPDATE orchestration_subscription SET expires=1 WHERE transport='cloud'",
            [],
        )
        .unwrap();
    assert!(route().is_err());
    confirm(&proof).unwrap();
    proof["action"] = json!("revoke");
    confirm(&proof).unwrap();
    assert!(route().is_err());
    page["data"][0]["requiresCredits"] = json!(true);
    events::catalog(&st.store, &a.id, &page).unwrap();
    proof["action"] = json!("confirm");
    assert!(confirm(&proof).is_err());
}

#[test]
fn t197_complexity_or_context_alone_requires_routing() {
    let (st, _, p, a, _) = fixture();
    st.store
        .conn()
        .execute("DELETE FROM orchestration_subscription", [])
        .unwrap();
    for task in [json!({"complexity":"medium"}), json!({"context_tokens":1})] {
        let input = json!({"task":task});
        assert!(launch(
            &st.store,
            &st.settings(),
            &a,
            Some(&p),
            None,
            None,
            Some(&input)
        )
        .is_err());
        assert!(routing::delegate(&st, &st.store.project(&p).unwrap(), &task, &input).is_err());
    }
}

#[tokio::test]
async fn t197_critical_publication_requires_current_independent_verdicts() {
    use crate::mcp::{tools, Grant, Owner};
    // Verification records are written there.
    let own = tempfile::tempdir().unwrap();
    let (st, _, p, a, b) = fixture_in(own.path());
    let c = st
        .store
        .add_account(
            BackendKind::Claude,
            "independent",
            Some(Path::new(
                "/run/media/system/NVME2TB/WAR/council-test/independent",
            )),
        )
        .unwrap();
    let root=tempfile::tempdir().unwrap();
    let dir=root.path();
    for args in [&["init","-b","fixture"][..],&["-c","user.name=Fixture","-c","user.email=test@example.invalid","commit","--allow-empty","-m","test"],&["branch","main"],&["remote","add","origin","https://github.com/fake/repo.git"]] {
        projects::git::git(dir,args).unwrap();
    }
    let mut cfg=ProjectInput{name:"Fake".into(),short:"fk".into(),..Default::default()};
    cfg.repo_path=Some(dir.to_str().unwrap().into());
    cfg.github_repo=Some("fake/repo".into());
    let project=st.store.update_project(&p,&cfg).unwrap();
    let target = worker_row(&st, &p, &a);
    st.store.reserve_branch(&target.id,&project,"fixture","main").unwrap();
    st.store.set_thread_worktree(&target.id, dir.to_str().unwrap(),Some("fixture"),Some("main")).unwrap();
    let t = st.store.thread(&target.id).unwrap();
    let head = projects::current_head(&st, &t).await.unwrap();
    assert!(!dispatch::critical(&st.store, &t).unwrap());
    let set_task = |task: Value| {
        st.store
            .conn()
            .execute(
                "INSERT OR REPLACE INTO orchestration_tasks(id,body) VALUES(?,?)",
                params![t.id, task.to_string()],
            )
            .unwrap();
    };
    set_task(json!({"risk":"routine","task_kind":"security"}));
    assert!(dispatch::critical(&st.store, &t).unwrap());
    set_task(json!({"risk":"critical"}));
    let grant = |account: &Account| Grant {
        owner: Owner::Worker,
        project_id: p.clone(),
        thread_id: worker_row(&st, &p, account).id,
    };
    let one = grant(&b);
    let two = grant(&c);
    let args =
        |passed: bool| json!({"id":t.id,"passed":passed,"expected_sha":head,"summary":"offline verdict"});
    let pass = args(true);
    let mut stale = pass.clone();
    stale["expected_sha"] = json!("old");
    assert!(crate::projects::review_rounds::fixture::record(&st, &one, &stale)
        .await
        .is_err());
    assert!(crate::projects::review_rounds::fixture::record(&st, &grant(&a), &pass)
        .await
        .is_err());
    for g in [&one, &one, &grant(&b)] {
        crate::projects::review_rounds::fixture::record(&st, g, &pass).await.unwrap();
    }
    assert!(projects::open_pr(&st, &st.sink(), &t.id, "blocked", false)
        .await
        .err().unwrap()
        .to_string()
        .contains("two independent"));
    crate::projects::review_rounds::fixture::record(&st, &two, &pass)
        .await
        .unwrap();
    let check = || dispatch::critical_verdicts(&st.store, &t, &head);
    check().unwrap();
    assert!(dispatch::critical_verdicts(&st.store, &t, "different").is_err());
    // B already has a pass. Supersede it, invalidate the replacement, then
    // have A pass again at the same head. Neither B verdict may count.
    for (status, invalidated) in [("stale", true), ("passed", true), ("stale", false)] {
        crate::projects::review_rounds::fixture::record(&st, &two, &pass).await.unwrap();
        let latest = st.store.items(&t.id, None).unwrap().into_iter().rev()
            .find(|i| i.kind == "review").unwrap();
        let mut data = latest.data.unwrap();
        data["invalidated"] = json!(invalidated);
        st.store.update_item(&latest.id, None, Some(&data), Some(status)).unwrap();
        crate::projects::review_rounds::fixture::record(&st, &one, &pass).await.unwrap();
        assert!(projects::review_gate(&st, &t).await.is_err());
        crate::projects::review_rounds::fixture::record(&st, &two, &pass).await.unwrap();
        check().unwrap();
    }
    crate::projects::review_rounds::fixture::record(&st, &one, &args(false))
        .await
        .unwrap();
    crate::projects::review_rounds::fixture::record(&st, &two, &pass)
        .await
        .unwrap();
    assert!(projects::review_gate(&st, &t)
        .await
        .err().unwrap()
        .to_string()
        .contains("failed review"));
    crate::projects::review_rounds::fixture::record(&st, &one, &pass)
        .await
        .unwrap();
    check().unwrap();
    // Exercise the unchanged visual and clean-tree gates in a clean checkout.
    if !projects::git::is_dirty(dir).unwrap() {
        assert_eq!(projects::review_gate(&st, &t).await.unwrap().commit, head);
        let mut visual = t.clone();
        visual.visual = true;
        assert!(projects::review_gate(&st, &visual)
            .await
            .err().unwrap()
            .to_string()
            .contains("visuals"));
    }
    st.store
        .add_item(
            &t.id,
            "review",
            "old",
            "other revision",
            Some(&json!({"commit":"other","branch":t.branch,"passed":true})),
            None,
            None,
        )
        .unwrap();
    crate::projects::review_rounds::fixture::record(&st, &one, &pass)
        .await
        .unwrap();
    assert!(check().is_err());
    crate::projects::review_rounds::fixture::record(&st, &two, &pass)
        .await
        .unwrap();
    check().unwrap();
    st.store
        .set_thread_runner(&two.thread_id, "claude", &b.id, None)
        .unwrap();
    assert!(check().is_err());
}

async fn spawn_via_mcp(st: &Arc<AppState>, grant: &crate::mcp::Grant, args: Value) -> Result<Value> {
    let token = st.grants.issue(grant.clone());
    let line = json!({"token":token,"msg":{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"spawn_worker","arguments":args}}});
    let response = crate::mcp::handle_line(st, &line.to_string()).await;
    let result = &response["result"];
    let text = result["content"][0]["text"]
        .as_str()
        .context("Missing tool result")?;
    ensure!(result["isError"] == false, "{text}");
    Ok(serde_json::from_str(text)?)
}

#[tokio::test]
async fn mcp_spawn_explicit_and_automatic_wire() {
    use crate::mcp::{Grant, Owner};
    let dir = tempfile::tempdir().unwrap();
    let (mut st, _, p, a, b) = fixture();
    Arc::get_mut(&mut st).unwrap().paths = Paths::under(dir.path());
    st.paths.ensure().unwrap();
    let grant = Grant {
        owner: Owner::Coordinator,
        project_id: p.clone(),
        thread_id: "caller".into(),
    };
    let token = st.grants.issue(grant.clone());
    let list = crate::mcp::handle_line(
        &st,
        &json!({"token":token,"msg":{"id":1,"method":"tools/list"}}).to_string(),
    )
    .await;
    let tool = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["name"] == "spawn_worker")
        .unwrap();
    let schema = &tool["inputSchema"];
    for field in [
        "backend", "provider", "model", "account", "pinned", "effort", "speed",
    ] {
        assert!(schema["properties"][field].is_object(), "{field}");
    }
    assert_eq!(schema["properties"]["speed"]["enum"], json!(["standard"]));
    let policy = json!({"profile":"balanced","preferred":["fixture-codex"],"effort":"high"});
    ipc::set_state(&st, json!({"scope":"project","project_id":p,"policy":policy})).unwrap();
    for (args, account, model, effort, session) in [
        (
            json!({"title":"explicit","task":"probe","backend":"claude","account":b.name,"model":"fixture-claude","effort":"medium","pinned":true,"speed":"standard"}),
            &b,
            "fixture-claude",
            "medium",
            "claude-session",
        ),
        (
            json!({"title":"automatic","task":"probe"}),
            &a,
            "fixture-codex",
            "high",
            "codex-session",
        ),
    ] {
        let reply = spawn_via_mcp(&st, &grant, args.clone()).await.unwrap();
        assert_eq!(reply["provider"], account.kind.as_str(), "{reply}");
        let id = reply["id"].as_str().unwrap();
        wait_session(&st, id, session).await;
        let t = st.store.thread(id).unwrap();
        assert_eq!(t.model.as_deref(), args["model"].as_str());
        let view = ipc::get_state(&st, json!({"scope":"agent","thread_id":id})).unwrap();
        let run = &view["agents"][0];
        assert_eq!(run["account_id"], account.id);
        assert_eq!(run["requested_model"], model);
        assert_eq!(run["confirmed_model"], model);
        assert_eq!(run["effort"], effort);
        if account.kind == BackendKind::Claude {
            assert!(run["confirmed_effort"].is_null());
            assert_eq!(
                view["policy"],
                json!({"provider":"claude","account_id":b.id,"model":model,"effort":effort,"speed":"standard","pinned":true})
            );
        } else {
            assert_eq!(run["confirmed_effort"], effort);
            assert_eq!(view["policy"], json!({}));
        }
        projects::stop(&st, id).await.unwrap();
    }
}

#[tokio::test]
async fn mcp_spawn_provider_and_account_pins() {
    use crate::mcp::{Grant, Owner};
    let dir = tempfile::tempdir().unwrap();
    let (mut st, _, p, a, _) = fixture();
    Arc::get_mut(&mut st).unwrap().paths = Paths::under(dir.path());
    st.paths.ensure().unwrap();
    let grant = Grant {
        owner: Owner::Coordinator,
        project_id: p.clone(),
        thread_id: "caller".into(),
    };
    ipc::set_state(&st,json!({"scope":"project","project_id":p,"policy":{"profile":"balanced","preferred":["fixture-claude"],"effort":"high"}})).unwrap();
    for (n, mut args) in [
        json!({"backend":"codex","pinned":true}),
        json!({"account":a.name,"pinned":true}),
        json!({"provider":"codex"}),
    ]
    .into_iter()
    .enumerate()
    {
        args["title"] = json!("hard");
        args["task"] = json!("probe");
        let reply = spawn_via_mcp(&st, &grant, args.clone()).await.unwrap();
        assert_eq!(reply["provider"], "codex");
        let id = reply["id"].as_str().unwrap();
        wait_session(&st, id, "codex-session").await;
        let view = ipc::get_state(&st, json!({"scope":"agent","thread_id":id})).unwrap();
        let saved = &view["policy"];
        if n == 1 {
            assert_eq!(saved["account_id"], a.id);
        } else {
            assert_eq!(saved["provider"], "codex");
        }
        assert!(saved["model"].is_null() && saved["effort"].is_null());
        projects::stop(&st, id).await.unwrap();
    }
}

#[tokio::test]
async fn mcp_spawn_refuses_conflicts_uncovered_and_unsupported() {
    use crate::mcp::{Grant, Owner};
    let dir = tempfile::tempdir().unwrap();
    let (mut st, _, p, a, _) = fixture();
    Arc::get_mut(&mut st).unwrap().paths = Paths::under(dir.path());
    let grant = Grant {
        owner: Owner::Coordinator,
        project_id: p.clone(),
        thread_id: "caller".into(),
    };
    for mut args in [
        json!({"backend":"claude","provider":"codex"}),
        json!({"provider":"claude","account":a.id}),
        json!({"backend":"codex","pin":true}),
        json!({"pinned":true}),
        json!({"model":"fixture-codex","provider":"claude"}),
        json!({"model":"fixture-codex","effort":"xhigh"}),
        json!({"model":"fixture-codex","speed":"fast"}),
        json!({"backend":"codex","cloud":true,"effort":"medium"}),
        json!({"backend":"claude","cloud":true,"model":"fixture-claude"}),
    ] {
        args["title"] = json!("refused");
        args["task"] = json!("probe");
        assert!(spawn_via_mcp(&st, &grant, args.clone()).await.is_err(), "{args}");
    }
    let args = json!({"title":"refused","task":"probe","provider":"codex","model":"fixture-codex","effort":"high","pinned":true});
    ipc::set_state(
        &st,
        json!({"scope":"global","policy":{"effort":"medium","pinned":true}}),
    )
    .unwrap();
    assert!(spawn_via_mcp(&st, &grant, args.clone()).await.is_err());
    ipc::set_state(&st, json!({"scope":"global","policy":{}})).unwrap();
    subscription::set(&st.store,&json!({"account_id":a.id,"provider":"codex","model":"fixture-codex","action":"revoke","transport":"local"})).unwrap();
    assert!(spawn_via_mcp(&st, &grant, args).await.is_err());
    assert!(st.store.threads(Some(&p)).unwrap().is_empty());
}

#[tokio::test]
async fn mcp_spawn_local_cap_and_cloud_argv() {
    check_mcp_launches(false).await;
}

#[tokio::test]
async fn mcp_spawn_held_cloud_across_migration_24() {
    check_mcp_launches(true).await;
}

async fn check_mcp_launches(upgrade_queued: bool) {
    use crate::mcp::{Grant, Owner};
    let dir = tempfile::tempdir().unwrap();
    // Even the offline launcher must pass the origin check at spawn.
    let launcher = tempfile::tempdir().unwrap();
    projects::git::git(launcher.path(), &["init", "-q"]).unwrap();
    projects::git::git(
        launcher.path(),
        &["remote", "add", "origin", "https://github.com/fixture/repo.git"],
    )
    .unwrap();
    let (mut st, mut project, p, a, b) = fixture();
    let state = Arc::get_mut(&mut st).unwrap();
    state.paths = Paths::under(dir.path());
    state.paths.ensure().unwrap();
    state.selftest = Some("offline-cloud-queue".into());
    state.settings.get_mut().unwrap().max_workers = 1;
    // These probe an explicit local spawn, which cloud first would send to the cloud.
    state.settings.get_mut().unwrap().cloud_first = false;
    project.github_repo = Some("fixture/repo".into());
    project.repo_path = Some(launcher.path().display().to_string());
    project.worker_tools.codex_cloud_env = "fake-env".into();
    st.store.update_project(&p, &project).unwrap();
    let grant = Grant {
        owner: Owner::Coordinator,
        project_id: p.clone(),
        thread_id: "caller".into(),
    };
    let busy = worker_row(&st, &p, &b);
    assert_eq!(projects::coordinator::running_workers(&st, None), 1);
    let local=spawn_via_mcp(&st,&grant,json!({"title":"local","task":"probe","provider":"claude","model":"fixture-claude","effort":"medium","cloud":false})).await.unwrap();
    assert_eq!(local["status"], "queued");
    let local_id = local["id"].as_str().unwrap();
    assert_eq!(st.store.thread(local_id).unwrap().generation, 0);
    assert!(!projects::is_running(&st, local_id).await);
    events::catalog(&st.store,&a.id,&json!({"data":[{"model":"fixture-codex","hidden":false,"inputModalities":["text"],"supportedReasoningEfforts":[{"reasoningEffort":"high"}]}],"nextCursor":null})).unwrap();
    let cloud = json!({"title":"cloud","task":"MCP cloud probe","provider":"codex","model":"fixture-codex","pinned":true,"cloud":true});
    assert!(
        spawn_via_mcp(&st, &grant, cloud.clone()).await.is_err(),
        "local proof cannot cover cloud"
    );
    subscription::set(&st.store,&json!({"account_id":a.id,"provider":"codex","model":"fixture-codex","action":"confirm","transport":"cloud","subscription_only":true,"expires_at_ms":crate::store::now_ms()+60000})).unwrap();
    let mut unsupported = cloud.clone();
    unsupported["effort"] = json!("high");
    assert!(spawn_via_mcp(&st, &grant, unsupported).await.is_err());
    let mut cloud = cloud;
    let dependency = upgrade_queued.then(|| worker_row(&st, &p, &b));
    if let Some(dep) = &dependency {
        cloud["dependencies"] = json!([dep.id]);
    }
    let reply = spawn_via_mcp(&st, &grant, cloud).await.unwrap();
    let id = reply["id"].as_str().unwrap();
    if let Some(dep) = dependency {
        assert_eq!(reply["status"], "queued");
        assert!(reply["branch"].is_string());
        // Recreate the T191 layout on a snapshot of the two pending MCP requests.
        let db = dir.path().join("pending.sqlite");
        st.store.snapshot_to(&db).unwrap();
        rusqlite::Connection::open(&db)
            .unwrap()
            .execute_batch("ALTER TABLE threads DROP COLUMN cloud_monitor; PRAGMA user_version=23;")
            .unwrap();
        Arc::get_mut(&mut st).unwrap().store = Store::open(&db).unwrap();
        let version: i64 = st.store.conn().query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(version, 24);
        projects::coordinator::start_queued(&st, &st.sink()).await;
        let held = st.store.thread(id).unwrap();
        assert_eq!(held.status, "queued");
        assert_eq!(held.generation, 0);
        assert_eq!(json!(held.branch), reply["branch"]);
        assert!(held.started_at.is_none() && held.cloud_monitor.is_none());
        assert!(!projects::is_running(&st, id).await);
        st.store.mark_worker_done(&dep.id, dep.generation).unwrap();
        projects::coordinator::start_queued(&st, &st.sink()).await;
    }
    wait_session(&st, id, "cloud-session").await;
    assert_eq!(st.store.thread(id).unwrap().cloud_monitor.unwrap().state, "completed");
    assert!(st.store.claim_cloud_queue(id).unwrap().is_none());
    let view = ipc::get_state(&st, json!({"scope":"agent","thread_id":id})).unwrap();
    let run = &view["agents"][0];
    assert_eq!(run["requested_model"], "fixture-codex");
    assert!(run["confirmed_model"].is_null() && run["effort"].is_null() && run["confirmed_effort"].is_null());
    assert_eq!(st.store.thread(local_id).unwrap().status, "queued");
    st.store.mark_worker_done(&busy.id, busy.generation).unwrap();
    projects::coordinator::start_queued(&st, &st.sink()).await;
    wait_session(&st, local_id, "claude-session").await;
    projects::coordinator::start_queued(&st, &st.sink()).await;
    for worker in [id, local_id] {
        let row = st.store.thread(worker).unwrap();
        assert_eq!(row.created_by, "coordinator");
        assert_eq!(row.generation, 1);
        assert!(projects::is_running(&st, worker).await);
        projects::stop(&st, worker).await.unwrap();
    }
}

/// Work for an account (or the default Claude) that's at a usage limit goes to an account with
/// usage left, including when only the stored balance remembers the limit (after a restart).
#[tokio::test]
async fn exhausted_accounts_reroute_to_one_with_usage() {
    use crate::chats;
    let (st, _, p, a, b) = fixture();
    let project = st.store.project(&p).unwrap();
    let now = crate::store::now_ms();
    let pick = |args: Value| delegate(&st, &project, &args, &json!({}));
    assert_eq!(pick(json!({"backend":"claude"})).unwrap().id, b.id);
    // Only the stored balance knows: Claude's weekly window is used up until tomorrow.
    let row = json!({"account_id":b.id,"provider":"claude","observed_at_ms":now,"weekly_remaining_pct":0.0,"weekly_reset_at_ms":now+86_400_000});
    st.store.conn().execute("INSERT INTO orchestration_usage VALUES(?1,?2)", params![b.id, row.to_string()]).unwrap();
    assert!(chats::exhausted(&st, &b.id));
    for args in [json!({"backend":"claude"}), json!({"account":b.name}), json!({})] {
        let got = pick(args.clone()).unwrap();
        assert_eq!(got.id, a.id, "{args}");
    }
    assert_eq!(crate::orchestration::rerouted_from(&json!({"account":b.name}), &a).as_deref(), Some(b.name.as_str()));
    assert_eq!(crate::orchestration::rerouted_from(&json!({"backend":"claude"}), &a).as_deref(), Some("claude"));
    assert_eq!(crate::orchestration::rerouted_from(&json!({}), &a), None);
    // With nowhere to go, the original refusal stands.
    chats::set_limit(&st, &st.sink(), &a.id, true, Some(now / 1000 + 3600));
    assert!(pick(json!({"backend":"claude"})).is_err());
    // An undated 0% reading holds an account for an hour, not until some later reading.
    chats::set_limit(&st, &st.sink(), &a.id, false, None);
    let old = json!({"account_id":a.id,"provider":"codex","observed_at_ms":now-2*3_600_000,"remaining_pct":0.0});
    st.store.conn().execute("INSERT INTO orchestration_usage VALUES(?1,?2)", params![a.id, old.to_string()]).unwrap();
    assert!(!chats::exhausted(&st, &a.id));
    let fresh = json!({"account_id":a.id,"provider":"codex","observed_at_ms":now,"remaining_pct":0.0});
    st.store.conn().execute("INSERT INTO orchestration_usage VALUES(?1,?2)", params![a.id, fresh.to_string()]).unwrap();
    assert!(chats::exhausted(&st, &a.id));
}
