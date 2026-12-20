// Included by the offline harness next to the production command bodies.
use super::*;
use crate::{
    backends::BackendKind,
    orchestration::events,
    paths::Paths,
    settings::Settings,
    state::AppState,
    store::{ProjectInput, Store},
};
use std::{path::Path, sync::Arc, time::Duration};

fn open(path: &Path) -> Shared {
    let fake = format!("{}/tests/fakes/fake_routed.py", env!("CARGO_MANIFEST_DIR"));
    Arc::new(AppState::new(
        Paths::under(Path::new("/run/media/system/NVME2TB/WAR/council-test")),
        Store::open(path).unwrap(),
        Settings {
            codex_path: fake.clone(),
            claude_path: fake,
            ..Default::default()
        },
    ))
}

async fn queued(action: &str) {
    let uri = format!("file:{}?mode=memory&cache=shared", uuid::Uuid::new_v4());
    let path = Path::new(&uri);
    let _keep = rusqlite::Connection::open(path).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let reopen = || {
        let mut st = open(path);
        Arc::get_mut(&mut st).unwrap().paths = Paths::under(dir.path());
        st
    };
    let mut initial = reopen();
    // Isolated state with no free worker slots. No disk settings are read or written.
    Arc::get_mut(&mut initial)
        .unwrap()
        .settings
        .get_mut()
        .unwrap()
        .max_workers = 0;
    let st = initial;
    let project = st
        .store
        .create_project(&ProjectInput {
            name: "Offline".into(),
            short: "of".into(),
            ..Default::default()
        })
        .unwrap();
    let a = st.store.add_account(BackendKind::Codex, "A", None).unwrap();
    chats::refresh_codex_usage(&st).await;
    let expiry = crate::store::now_ms() + if action == "expire" { 750 } else { 60000 };
    let mut proof = json!({"provider":"codex","model":"fixture-discovered","account_id":a.id,"action":"confirm","transport":"local","subscription_only":true,"expires_at_ms":expiry});
    orchestration_subscription(State(&st), proof.clone()).unwrap();
    let input = json!({"scope":"project","project_id":project.id,"provider":"codex","account_id":a.id,"policy":{"model":"fixture-discovered"}});
    let before = orchestration_preview(State(&st), input.clone()).unwrap();
    assert_eq!(before["status"], "selected", "{before}");
    let n = projects::NewThread {
        project_id: project.id.clone(),
        title: "Queued".into(),
        task: "probe".into(),
        account_id: a.id.clone(),
        profile: "read_only".into(),
        model: Some("fixture-discovered".into()),
        created_by: "user".into(),
        issue: None,
        visual: false,
        cloud: false,
        device: None,
        start_from: None,
    };
    let t = projects::prepare_thread(&st, &n, json!({})).unwrap();
    let scratch = projects::scratch_dir(&st, &t.project_id, &t.id);
    crate::paths::private_dir(&scratch).unwrap();
    st.store
        .set_thread_worktree(&t.id, scratch.to_str().unwrap(), None, None)
        .unwrap();
    st.store.set_thread_kind_status_queued(&t.id).unwrap();
    projects::coordinator::start_queued(&st, &st.sink()).await;
    assert_eq!(st.store.thread(&t.id).unwrap().status, "queued");
    drop(st);
    let st = reopen();
    if action == "after_reservation" {
        proof["action"] = json!("revoke");
        let state = st.clone();
        let sink: chats::Sink = Arc::new(move |_, v| {
            if v["kind"] == "process" && v["running"] == true {
                orchestration_subscription(State(&state), proof.clone()).unwrap();
            }
        });
        projects::coordinator::start_queued(&st, &sink).await;
        for _ in 0..150 {
            if !projects::is_running(&st, &t.id).await {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let denied = st.store.thread(&t.id).unwrap();
        assert_eq!(denied.generation, 1);
        assert!(denied.session_id.is_none() && denied.error.unwrap().contains("Routing blocked"));
        return;
    }
    if action == "before_reservation" {
        let prepared = projects::worker_spec(&st, &st.store.thread(&t.id).unwrap())
            .await
            .unwrap();
        proof["action"] = json!("revoke");
        orchestration_subscription(State(&st), proof).unwrap();
        assert!(projects::worker::spawn(
            st.clone(),
            st.sink(),
            t.id.clone(),
            0,
            prepared,
            Some("probe".into())
        )
        .await
        .is_err());
        assert_eq!(st.store.thread(&t.id).unwrap().generation, 0);
        return;
    }
    if action == "revoke" {
        proof["action"] = json!("revoke");
        orchestration_subscription(State(&st), proof.clone()).unwrap();
    } else if action == "expire" {
        tokio::time::sleep(Duration::from_millis(
            (expiry - crate::store::now_ms()).max(0) as u64 + 5,
        ))
        .await;
    }
    let preview = orchestration_preview(State(&st), input).unwrap();
    projects::coordinator::start_queued(&st, &st.sink()).await;
    let after = st.store.thread(&t.id).unwrap();
    if action != "valid" {
        assert_eq!(preview["status"], "blocked");
        assert_eq!(after.generation, 0, "invalid coverage reserved a process");
        assert_eq!(after.status, "failed");
        assert!(
            orchestration_get(State(&st), json!({"scope":"global"})).unwrap()["agents"]
                .as_array()
                .unwrap()
                .is_empty()
        );
    } else {
        for _ in 0..150 {
            if st.store.thread(&t.id).unwrap().session_id.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let run =
            orchestration_get(State(&st), json!({"scope":"global"})).unwrap()["agents"][0].clone();
        assert_eq!(run["effort"], before["effort"], "{run}");
        assert_eq!(run["confirmed_effort"], before["effort"], "{run}");
        assert_eq!(run["confirmed_model"], "fixture-discovered", "{run}");
        projects::stop(&st, &t.id).await.unwrap();
        for _ in 0..150 {
            if !projects::is_running(&st, &t.id).await {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        proof["action"] = json!("revoke");
        orchestration_subscription(State(&st), proof).unwrap();
        drop(st);
        let reopened = reopen();
        let resumed = projects::resume(
            reopened.clone(),
            reopened.sink(),
            &t.id,
            Some("probe".into()),
        )
        .await;
        assert!(resumed.unwrap_err().to_string().contains("Routing blocked"));
        assert_eq!(reopened.store.thread(&t.id).unwrap().generation, 1);
    }
}
#[tokio::test]
async fn stale_prepared_route() {
    queued("before_reservation").await
}
#[tokio::test]
async fn revoke_during_registration() {
    queued("after_reservation").await
}
#[tokio::test]
async fn revoked_queue() {
    queued("revoke").await
}
#[tokio::test]
async fn expired_queue() {
    queued("expire").await
}
#[tokio::test]
async fn valid_queue() {
    queued("valid").await
}

#[tokio::test]
async fn capability_sources() {
    let dir = tempfile::tempdir().unwrap();
    let mut st = open(Path::new(":memory:"));
    Arc::get_mut(&mut st).unwrap().paths = Paths::under(dir.path());
    let p = st
        .store
        .create_project(&ProjectInput {
            name: "Offline".into(),
            short: "of".into(),
            ..Default::default()
        })
        .unwrap();
    let a = st.store.add_account(BackendKind::Codex, "A", None).unwrap();
    let b = st
        .store
        .add_account(BackendKind::Claude, "B", None)
        .unwrap();
    chats::refresh_codex_usage(&st).await;
    let g = events::begin(&st.store, "observed", Some(&p.id), &b, None, None, None).unwrap();
    events::observe(&st.store,"observed",g,&json!({"type":"system","subtype":"init","session_id":"prior","model":"fixture-claude","tools":["Read"]})).unwrap();
    events::observe(&st.store,"observed",g,&json!({"type":"result","subtype":"success","modelUsage":{"fixture-claude":{"contextWindow":16384}}})).unwrap();
    let cg = events::begin(&st.store, "codex-run", Some(&p.id), &a, None, None, None).unwrap();
    events::observe(
        &st.store,
        "codex-run",
        cg,
        &json!({"id":3,"result":{"thread":{"id":"server-thread"},"model":"fixture-discovered"}}),
    )
    .unwrap();
    let tokens = |thread: &str| json!({"method":"thread/tokenUsage/updated","params":{"threadId":thread,"tokenUsage":{"modelContextWindow":16384,"total":{"inputTokens":5,"outputTokens":2}}}});
    events::observe(&st.store, "codex-run", cg, &tokens("wrong")).unwrap();
    let catalog = |provider: &str| {
        orchestration_get(State(&st), json!({"scope":"provider","provider":provider})).unwrap()
            ["models"][0]
            .clone()
    };
    assert!(catalog("codex")["context_window"].is_null());
    events::observe(&st.store, "codex-run", cg, &tokens("server-thread")).unwrap();
    for account in [&a, &b] {
        let provider = account.kind.as_str();
        let model = if provider == "codex" {
            "fixture-discovered"
        } else {
            "fixture-claude"
        };
        let mut proof = json!({"account_id":account.id,"provider":provider,"model":model,"action":"confirm","transport":"local","expires_at_ms":crate::store::now_ms()+60000,"subscription_only":true,"current_generation":true,"evidence_ref":"offline capability report","capabilities":["coding","review","complex_engineering"],"context_window":8192});
        if provider == "claude" {
            proof["efforts"] = json!(["medium", "high"]);
        }
        let mut q = json!({"scope":"project","project_id":p.id,"account_id":account.id,"provider":provider,"task":{"task_kind":"coding","complexity":"high","context_tokens":8192}});
        let preview = |v: &serde_json::Value| orchestration_preview(State(&st), v.clone()).unwrap();
        assert_eq!(preview(&q)["status"], "blocked");
        let observed = catalog(provider);
        assert_eq!(observed["context_window"], 16384);
        assert_eq!(
            observed["context_source"],
            if provider == "claude" {
                "claude:modelUsage"
            } else {
                "codex:tokenUsage"
            }
        );
        assert_eq!(observed["billing_source"], "unknown");
        for (key, value) in [
            ("context_window", json!(20000)),
            ("efforts", json!(["xhigh"])),
            ("capabilities", json!(["unsupported"])),
            ("evidence_ref", json!("")),
            ("billing", json!("subscription")),
            ("model", json!("Fable")),
        ] {
            let mut bad = proof.clone();
            bad[key] = value;
            assert!(
                orchestration_subscription(State(&st), bad).is_err(),
                "{provider} {key}"
            );
        }
        if provider == "claude" {
            let mut bad = proof.clone();
            bad["transport"] = json!("cloud");
            assert!(orchestration_subscription(State(&st), bad).is_err());
        }
        let mut plain = proof.clone();
        plain.as_object_mut().unwrap().remove("capabilities");
        orchestration_subscription(State(&st), plain).unwrap();
        assert_eq!(preview(&q)["status"], "blocked");
        orchestration_subscription(State(&st), proof.clone()).unwrap();
        let covered = catalog(provider);
        assert_eq!(covered["capability_sources"]["coding"], "owner");
        assert_eq!(covered["context_source"], "owner");
        assert_eq!(
            covered["effort_source"],
            if provider == "claude" {
                "owner"
            } else {
                "codex:model/list"
            }
        );
        for kind in ["coding", "review"] {
            q["task"]["task_kind"] = json!(kind);
            let route = preview(&q);
            assert_eq!(route["model"], model, "{route}");
            assert_eq!(route["provider"], provider);
            let n = projects::NewThread {
                project_id: p.id.clone(),
                title: "Evidence".into(),
                task: "probe".into(),
                account_id: account.id.clone(),
                profile: "read_only".into(),
                model: None,
                created_by: "user".into(),
                issue: None,
                visual: false,
                cloud: false,
                device: None,
                start_from: None,
            };
            let t = projects::prepare_thread(&st, &n, json!({"task":q["task"]})).unwrap();
            let scratch = projects::scratch_dir(&st, &t.project_id, &t.id);
            crate::paths::private_dir(&scratch).unwrap();
            st.store
                .set_thread_worktree(&t.id, scratch.to_str().unwrap(), None, None)
                .unwrap();
            let spec = projects::worker_spec(&st, &st.store.thread(&t.id).unwrap())
                .await
                .unwrap();
            assert_eq!(spec.model.as_deref(), route["model"].as_str());
            assert_eq!(spec.effort.as_deref(), route["effort"].as_str());
            assert_eq!(spec.account.id, account.id);
            projects::worker::spawn(
                st.clone(),
                st.sink(),
                t.id.clone(),
                t.generation,
                spec,
                Some("probe".into()),
            )
            .await
            .unwrap();
            for _ in 0..200 {
                let t = st.store.thread(&t.id).unwrap();
                if t.status == "idle" && t.session_id.is_some() {
                    break;
                }
                assert_ne!(t.status, "failed", "{:?}", t.error);
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            let agent = orchestration_get(
                State(&st),
                json!({"scope":"agent","thread_id":t.id,"provider":provider}),
            )
            .unwrap()["agents"][0]
                .clone();
            assert_eq!(agent["confirmed_model"], model, "{agent}");
            assert_eq!(agent["effort"], route["effort"]);
            if provider == "codex" {
                assert_eq!(agent["confirmed_effort"], route["effort"]);
            }
            projects::stop(&st, &t.id).await.unwrap();
        }
        q["task"]["context_tokens"] = json!(8193);
        assert_eq!(preview(&q)["status"], "blocked");
        proof["action"] = json!("revoke");
        orchestration_subscription(State(&st), proof).unwrap();
        let revoked = catalog(provider);
        assert_eq!(revoked["context_window"], 16384);
        assert!(revoked["capability_sources"]["coding"].is_null());
        q["task"]["context_tokens"] = json!(1);
        assert_eq!(preview(&q)["status"], "blocked");
    }
}

#[tokio::test]
async fn picker_defaults_and_visual_quality_match_preparation() {
    let st = open(Path::new(":memory:"));
    let p = st
        .store
        .create_project(&ProjectInput {
            name: "Offline".into(),
            short: "of".into(),
            ..Default::default()
        })
        .unwrap();
    let a = st.store.add_account(BackendKind::Codex, "A", None).unwrap();
    let mut input = json!({"scope":"project","project_id":p.id,"account_id":a.id,"provider":"codex","cloud":false});
    let preview = |q: &serde_json::Value| orchestration_preview(State(&st), q.clone()).unwrap();
    let mut n = projects::NewThread {
        project_id: p.id.clone(),
        title: "Picker".into(),
        task: "probe".into(),
        account_id: a.id.clone(),
        profile: "read_only".into(),
        model: None,
        created_by: "user".into(),
        issue: None,
        visual: false,
        cloud: false,
        device: None,
        start_from: None,
    };
    let prepare = |n: &projects::NewThread| projects::prepare_thread(&st, n, json!({}));
    let legacy = preview(&input);
    assert!(prepare(&n).unwrap().model.is_none());
    assert_eq!(legacy["status"], "unverified", "{legacy}");
    assert!(legacy["model"].is_null());
    let mut scope = input.clone();
    scope["policy"] = json!({"profile":"balanced","model":"weak"});
    orchestration_set(State(&st), scope.clone()).unwrap();
    assert_eq!(preview(&input)["status"], "blocked");
    assert!(prepare(&n).is_err());
    let row = |id: &str| json!({"id":id,"model":id,"hidden":false,"inputModalities":["image","text"],"supportedReasoningEfforts":[{"reasoningEffort":"high"}]});
    events::catalog(
        &st.store,
        &a.id,
        &json!({"data":[row("weak"),row("strong")],"nextCursor":null}),
    )
    .unwrap();
    for model in ["weak", "strong"] {
        let mut proof = json!({"action":"confirm","account_id":a.id,"provider":"codex","model":model,"transport":"local","subscription_only":true,"current_generation":true,"expires_at_ms":crate::store::now_ms()+60000});
        if model == "strong" {
            proof["capabilities"] = json!(["complex_engineering"]);
            proof["evidence_ref"] = json!("fixture report");
        }
        orchestration_subscription(State(&st), proof).unwrap();
    }
    input["policy"] = json!({"model":"weak"});
    n.model = Some("weak".into());
    assert_eq!(preview(&input)["model"], "weak");
    prepare(&n).unwrap();
    n.visual = true;
    input["task"] = json!({"visual":true});
    let rejected = preview(&input);
    assert_eq!(rejected["status"], "blocked");
    assert!(
        rejected["reason"]
            .as_str()
            .unwrap()
            .contains("quality floor"),
        "{rejected}"
    );
    assert!(prepare(&n).is_err());
    n.model = None;
    input.as_object_mut().unwrap().remove("policy");
    assert_eq!(preview(&input)["model"], "strong");
    assert!(prepare(&n).unwrap().model.is_none());
    scope["policy"] = json!({"model":"weak","pinned":true});
    orchestration_set(State(&st), scope).unwrap();
    assert_eq!(preview(&input)["status"], "blocked");
    assert!(prepare(&n).is_err());
}
