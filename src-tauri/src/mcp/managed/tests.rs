use super::*;
use crate::{
    backends::BackendKind,
    mcp::{handle_line, tools},
    paths::Paths,
    settings::McpServer,
    store::{ProjectInput, Store},
};
use std::path::Path;

fn fixture(mode: &str) -> (Arc<AppState>, String, Grant) {
    let mut settings = Settings::default();
    settings.notifications = false;
    settings.allowed_sites = vec!["example.org".into()];
    settings.mcp_servers.push(McpServer {
        name: "claude-in-firefox".into(),
        command: Some("/usr/bin/python3".into()),
        args: vec![
            format!("{}/tests/fakes/firefox_mcp.py", env!("CARGO_MANIFEST_DIR")),
            mode.into(),
        ],
        env: Default::default(),
        url: None,
        enabled: true,
    });
    let st = Arc::new(AppState::new(
        Paths::under(Path::new("/nonexistent")),
        Store::in_memory().unwrap(),
        settings,
    ));
    let p = st
        .store
        .create_project(&ProjectInput {
            name: "Firefox".into(),
            short: "fx".into(),
            instructions: String::new(),
            repo_path: None,
            base_branch: None,
            github_repo: None,
            coordinator_backend: None,
            coordinator_account_id: None,
            default_worker_accounts: vec![],
            worker_tools: Default::default(),
            coordinator_prompt: String::new(),
            coordinator_rules: String::new(),
            reviewer_account_id: None,
            both_reply: false,
            board: None,
        })
        .unwrap();
    let a = st
        .store
        .add_account(BackendKind::Codex, "Fake", None)
        .unwrap();
    let t = st
        .store
        .create_thread(
            &p.id,
            "test",
            "read",
            "codex",
            &a.id,
            None,
            "read_only",
            "user",
        )
        .unwrap();
    st.store
        .set_thread_worktree(&t.id, "/nonexistent", None, None)
        .unwrap();
    let g = Grant {
        owner: Owner::Worker,
        thread_id: t.id,
        project_id: p.id,
    };
    let token = st.grants.issue(g.clone());
    (st, token, g)
}
fn args() -> Value {
    json!({"domain":"app.example.org","tab_id":74,"operation":"get_text"})
}
async fn call(st: &Arc<AppState>, token: &str, name: &str, args: Value) -> Value {
    let line = json!({"token":token,"msg":{"id":1,"method":"tools/call","params":{"name":name,"arguments":args}}});
    tokio::time::timeout(Duration::from_secs(5), handle_line(st, &line.to_string()))
        .await
        .unwrap()
}
async fn decide(st: &Arc<AppState>, token: &str, answer: &str) -> Value {
    let respond = async {
        loop {
            let mut waiters = st.decision_waiters.lock().await;
            if let Some((id, tx)) = waiters.drain().next() {
                assert!(st
                    .store
                    .decision(&id)
                    .unwrap()
                    .question
                    .contains("https://app.example.org"));
                st.store.answer_decision(&id, answer).unwrap();
                tx.send(answer.into()).unwrap();
                break;
            }
            drop(waiters);
            tokio::task::yield_now().await;
        }
    };
    tokio::time::timeout(Duration::from_secs(6), async {
        tokio::join!(call(st, token, "firefox_read", args()), respond).0
    })
    .await
    .unwrap()
}
#[tokio::test]
async fn t74_two_reads_one_decision_same_process_then_revoke() {
    let (st, token, g) = fixture("normal");
    let first = decide(&st, &token, "Allow").await;
    assert_eq!(
        first["result"]["content"][0]["text"], "get_text 1",
        "{first}"
    );
    let mut next = args();
    next["operation"] = json!("read_page");
    let second = call(&st, &token, "firefox_read", next).await;
    assert_eq!(
        second["result"]["content"][0]["text"], "read_page 2",
        "{second}"
    );
    assert_eq!(st.store.decisions(&g.project_id).unwrap().len(), 1);
    let other = st.grants.issue(g.clone());
    assert_eq!(decide(&st, &other, "Deny").await["result"]["isError"], true);
    assert_eq!(
        call(&st, &token, "firefox_revoke", json!({})).await["result"]["isError"],
        false
    );
    assert_eq!(
        decide(&st, &token, "Allow").await["result"]["content"][0]["text"],
        "get_text 1"
    );
    st.grants.revoke_thread(&g.thread_id);
    assert_eq!(
        call(&st, &token, "firefox_read", args()).await["error"]["code"],
        -32001
    );
}
#[tokio::test]
async fn t74_changed_scope_or_policy_drops_grant() {
    let (st, token, g) = fixture("normal");
    for change in [
        "tab_id",
        "domain",
        "operation",
        "stdin",
        "argv",
        "session",
        "revoke",
    ] {
        let ok = decide(&st, &token, "Allow").await;
        assert_eq!(ok["result"]["isError"], false, "{ok}");
        let mut req = args();
        match change {
            "tab_id" => req[change] = json!(75),
            "domain" => req[change] = json!("other.example.org"),
            "argv" => st.settings.write().unwrap().mcp_servers[0]
                .args
                .push("new".into()),
            "session" => st
                .store
                .set_thread_session(&g.thread_id, Some("next"))
                .unwrap(),
            "revoke" => {
                st.grants.revoke_managed(Some(&g.project_id));
                break;
            }
            _ => req[change] = json!("write_stdin"),
        }
        assert_eq!(
            call(&st, &token, "firefox_read", req).await["result"]["isError"],
            true
        );
    }
    assert_eq!(
        decide(&st, &token, "Allow once").await["result"]["isError"],
        true
    );
}
#[tokio::test]
async fn fail_closed_on_navigation_process_or_protocol_change() {
    for mode in ["navigate", "cwd", "exit", "wrong-id", "tools"] {
        let (st, token, _) = fixture(mode);
        let response = decide(&st, &token, "Allow").await;
        assert_eq!(response["result"]["isError"], true, "{mode}: {response}");
        assert_eq!(decide(&st, &token, "Deny").await["result"]["isError"], true);
    }
}
#[test]
fn exact_origin_and_worker_only() {
    for owner in [Owner::Worker, Owner::Coordinator, Owner::Reviewer] {
        assert_eq!(
            tools::list(owner)
                .iter()
                .any(|t| t["name"] == "firefox_read"),
            owner == Owner::Worker
        );
    }
    let sites = vec!["*.example.org".into()];
    assert!(allowed("app.example.org", &sites));
    for host in [
        "*.example.org",
        "example.org",
        "app.example.org.test",
        "badexample.org",
        "a@example.org",
        "https://app.example.org",
        "app.example.org:444",
    ] {
        assert!(!allowed(host, &sites));
    }
}

#[tokio::test]
async fn revoke_while_awaiting_user_closes_decision() {
    let (st, token, g) = fixture("normal");
    let revoke = async {
        while st.decision_waiters.lock().await.is_empty() {
            tokio::task::yield_now().await;
        }
        st.grants.revoke_managed_thread(&g.thread_id);
    };
    let (reply, ()) = tokio::join!(call(&st, &token, "firefox_read", args()), revoke);
    assert_eq!(reply["result"]["isError"], true);
    assert!(st.store.open_decisions().unwrap().is_empty());
    assert!(st.decision_waiters.lock().await.is_empty());
}

#[test]
fn shell_and_interpreter_input_are_never_bridge_launches() {
    for program in ["/bin/sh", "/usr/bin/python3"] {
        assert!(Launch::new(program, &["-c".into(), "unused".into()], Path::new("/")).is_err());
    }
}

#[tokio::test]
async fn worker_launch_routes_both_clis_through_council() {
    let (mut st, _, g) = fixture("normal");
    let st = Arc::get_mut(&mut st).unwrap();
    st.mcp_helper = Some("/fake/council".into());
    let mut t = st.store.thread(&g.thread_id).unwrap();
    let folder = tempfile::tempdir().unwrap();
    crate::projects::git::git(folder.path(), &["init", "-q"]).unwrap();
    t.worktree_path = Some(folder.path().to_string_lossy().into_owned());
    st.store
        .add_account(BackendKind::Claude, "Fake Claude", None)
        .unwrap();
    for kind in [BackendKind::Claude, BackendKind::Codex] {
        let account = st
            .store
            .accounts()
            .unwrap()
            .into_iter()
            .find(|a| a.kind == kind)
            .unwrap();
        t.account_id = Some(account.id);
        t.backend = kind.as_str().into();
        {
            let mut s = st.settings.write().unwrap();
            s.claude_path = "/usr/bin/true".into();
            s.codex_path = "/usr/bin/true".into();
        }
        *st.codex_worker_env.lock().await = Some((
            "/usr/bin/true".into(),
            vec![],
            vec!["claude-in-firefox".into()],
        ));
        let spec = crate::projects::worker_spec(st, &t).await.unwrap();
        assert!(spec.mcp.is_some() && spec.mcp_servers.is_empty());
        assert!(spec.system_append.unwrap().contains("firefox_read"));
        if kind == BackendKind::Codex {
            assert!(spec.disable_mcp.contains(&"claude-in-firefox".into()));
        }
    }
}
