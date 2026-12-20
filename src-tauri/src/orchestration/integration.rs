use super::*;
use crate::{
    backends::{turn, Account},
    paths::Paths,
    projects::{self, worker},
    state::AppState,
    store::{ProjectInput, Thread},
};
use std::{path::Path, sync::Arc, time::Duration};

fn fixture() -> (Arc<AppState>, ProjectInput, String, Account, Account) {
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
        Paths::under(Path::new("/run/media/system/NVME2TB/WAR/council-test")),
        store,
        settings,
    ));
    for account in [&a, &b] {
        let provider = account.kind.as_str();
        let id = format!("fixture-{provider}");
        let row = json!({"id":id,"account_id":account.id,"provider":provider,"available":true,"current":true,"verified":true,"billing":"subscription","efforts":["medium","high"],"speeds":["standard"],"capabilities":["review","coding","leadership"]});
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
    assert!(dispatch::validate_task(&st.store, &p, "read_only", true, &task).is_err());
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
    events::catalog(&st.store,&a.id,&json!({"data":[{"model":"fixture-codex","current":true,"supportedReasoningEfforts":[{"reasoningEffort":"medium"}]}]})).unwrap();
    let input = json!({"scope":"project","project_id":p,"provider":"codex","account_id":a.id,
    "policy":{"model":"fixture-codex","pinned":true},"models":[{"id":"fixture-codex","available":true,"billing":"subscription"}]});
    assert_eq!(ipc::preview_state(&st, input).unwrap()["status"], "blocked");
    let legacy = launch(&st.store, &st.settings(), &a, Some(&p), None, None, None).unwrap();
    assert!(legacy.model.is_none() && legacy.effort.is_none());
}
