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
async fn t74_five_reads_one_decision_same_process_then_revoke() {
    let (st, token, g) = fixture("normal");
    let first = decide(&st, &token, "Allow").await;
    assert_eq!(
        first["result"]["content"][0]["text"], "get_text 1",
        "{first}"
    );
    counts(&st, &g, 1, 1);
    let mut next = args();
    next["operation"] = json!("read_page");
    let second = call(&st, &token, "firefox_read", next).await;
    assert_eq!(
        second["result"]["content"][0]["text"], "read_page 2",
        "{second}"
    );
    assert_eq!(st.store.decisions(&g.project_id).unwrap().len(), 1);
    for n in 3..=5 {
        let reply = call(&st, &token, "firefox_read", args()).await;
        assert_eq!(
            reply["result"]["content"][0]["text"],
            format!("get_text {n}")
        );
        counts(&st, &g, 1, 1);
    }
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
    counts(&st, &g, 3, 2);
    st.grants.revoke_thread(&g.thread_id);
    assert_eq!(
        call(&st, &token, "firefox_read", args()).await["error"]["code"],
        -32001
    );
}
fn counts(st: &AppState, g: &Grant, prompts: usize, allows: usize) {
    let decisions = st.store.decisions(&g.project_id).unwrap();
    assert_eq!(decisions.len(), prompts);
    assert_eq!(
        decisions
            .iter()
            .filter(|d| d.answer.as_deref() == Some("Allow"))
            .count(),
        allows
    );
    assert!(st.store.open_decisions().unwrap().is_empty());
}

async fn approve_fresh(st: &Arc<AppState>, token: &str, g: &Grant, total: usize) {
    let reply = decide(st, token, "Allow").await;
    assert_eq!(
        reply["result"]["content"][0]["text"], "get_text 1",
        "{reply}"
    );
    counts(st, g, total, total);
}

async fn reject_then_renew(st: &Arc<AppState>, token: &str, g: &Grant, req: Value, reason: &str) {
    let rejected = call(st, token, "firefox_read", req).await;
    assert_eq!(rejected["result"]["isError"], true, "{rejected}");
    assert!(
        rejected["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains(reason),
        "{rejected}"
    );
    counts(st, g, 1, 1);
    approve_fresh(st, token, g, 2).await;
}

// Each fault is injected only after a successful, approved read.
macro_rules! changed_child {
    ($case:ident, $mode:literal, $reason:literal) => {
        #[tokio::test]
        async fn $case() {
            let (st, token, g) = fixture($mode);
            approve_fresh(&st, &token, &g, 1).await;
            reject_then_renew(&st, &token, &g, args(), $reason).await;
        }
    };
}
changed_child!(
    t74_same_pid_process_replacement,
    "replace",
    "process image expired"
);
changed_child!(
    t74_process_exit,
    "exit",
    "Missing or oversized bridge reply"
);
changed_child!(t74_running_argv_change, "argv", "argv changed");
changed_child!(t74_running_cwd_change, "cwd", "cwd changed");
changed_child!(
    t74_running_security_context_change,
    "security",
    "security context changed"
);
changed_child!(
    t74_changed_bridge_domain,
    "changed-domain",
    "outside approved HTTPS origin"
);
changed_child!(t74_changed_bridge_tab, "changed-tab", "Tab unavailable");
changed_child!(
    t74_conflicting_tab_ids,
    "ambiguous",
    "Ambiguous Firefox tab"
);
changed_child!(t74_changed_tool_catalog, "tools", "Firefox tools changed");

#[tokio::test]
async fn t74_replaced_executable_at_same_path() {
    let (st, token, g) = fixture("normal");
    let folder = tempfile::tempdir().unwrap();
    let program = folder.path().join("python3");
    let replacement = folder.path().join("replacement");
    std::fs::copy("/usr/bin/python3", &program).unwrap();
    st.settings.write().unwrap().mcp_servers[0].command = Some(program.to_str().unwrap().into());
    approve_fresh(&st, &token, &g, 1).await;
    std::fs::copy("/usr/bin/python3", &replacement).unwrap();
    std::fs::rename(replacement, program).unwrap();
    reject_then_renew(&st, &token, &g, args(), "scope changed").await;
}

#[tokio::test]
async fn t74_requested_tab_domain_argv_and_session_changes() {
    for change in ["tab_id", "domain", "argv", "session"] {
        let (st, token, g) = fixture("normal");
        approve_fresh(&st, &token, &g, 1).await;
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
            _ => unreachable!(),
        }
        reject_then_renew(&st, &token, &g, req, "scope changed").await;
    }
}

#[tokio::test]
async fn t74_expiry_requires_new_approval() {
    let (st, token, g) = fixture("normal");
    approve_fresh(&st, &token, &g, 1).await;
    tokio::time::pause();
    tokio::time::advance(GRANT_LIFETIME).await;
    tokio::time::resume();
    approve_fresh(&st, &token, &g, 2).await;
}

#[tokio::test]
async fn t74_explicit_and_policy_revocation() {
    for action in ["explicit", "project", "global", "interrupt"] {
        let (st, token, g) = fixture("normal");
        approve_fresh(&st, &token, &g, 1).await;
        match action {
            "explicit" => assert_eq!(
                call(&st, &token, "firefox_revoke", json!({})).await["result"]["isError"],
                false
            ),
            "project" => st.grants.revoke_managed(Some(&g.project_id)),
            "global" => st.grants.revoke_managed(None),
            "interrupt" => st.grants.revoke_managed_thread(&g.thread_id),
            _ => unreachable!(),
        }
        counts(&st, &g, 1, 1);
        approve_fresh(&st, &token, &g, 2).await;
    }
}

#[tokio::test]
async fn t74_raw_terminal_input_never_authorized() {
    for key in ["stdin", "operation", "command", "arguments", "tool"] {
        let (st, token, g) = fixture("normal");
        let mut req = args();
        req[key] = json!("write_stdin --session-id 74 'get_text\n'");
        assert_eq!(
            call(&st, &token, "firefox_read", req.clone()).await["result"]["isError"],
            true
        );
        counts(&st, &g, 0, 0);
        approve_fresh(&st, &token, &g, 1).await;
        reject_then_renew(&st, &token, &g, req, "Invalid Firefox read").await;
    }
}

#[tokio::test]
async fn fail_closed_on_navigation_or_protocol_change() {
    for mode in ["navigate", "wrong-id"] {
        let (st, token, g) = fixture(mode);
        let response = decide(&st, &token, "Allow").await;
        assert_eq!(response["result"]["isError"], true, "{mode}: {response}");
        counts(&st, &g, 1, 1);
        assert_eq!(
            decide(&st, &token, "Allow once").await["result"]["isError"],
            true
        );
        counts(&st, &g, 2, 1);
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
            s.codex_path = fake_codex();
        }
        std::fs::write(folder.path().join("discovery-mode"), "firefox").unwrap();
        let spec = crate::projects::worker_spec(st, &t).await.unwrap();
        assert!(spec.mcp.is_some() && spec.mcp_servers.is_empty());
        assert!(spec.system_append.unwrap().contains("firefox_read"));
        if kind == BackendKind::Codex {
            assert!(spec.disable_mcp.contains(&"claude-in-firefox".into()));
        }
    }
}

fn fake_codex() -> String {
    format!(
        "{}/tests/fakes/fake_codex_appserver.py",
        env!("CARGO_MANIFEST_DIR")
    )
}

fn discovery(mode: &str) -> (tempfile::TempDir, Arc<AppState>, crate::store::Thread) {
    let (st, _, g) = fixture("normal");
    let folder = tempfile::tempdir().unwrap();
    crate::projects::git::git(folder.path(), &["init", "-q"]).unwrap();
    std::fs::write(folder.path().join("discovery-mode"), mode).unwrap();
    st.settings.write().unwrap().codex_path = fake_codex();
    st.store
        .set_thread_worktree(&g.thread_id, folder.path().to_str().unwrap(), None, None)
        .unwrap();
    let t = st.store.thread(&g.thread_id).unwrap();
    (folder, st, t)
}

#[tokio::test]
async fn t74_account_scoped_discovery_same_executable_and_refresh() {
    use crate::projects::worker_spec;
    let (folder, st, mut t) = discovery("accounts");
    let default = worker_spec(&st, &t).await.unwrap();
    assert_eq!(default.disable_mcp, ["default-tool"]);
    for name in ["first", "second"] {
        std::fs::create_dir(folder.path().join(name)).unwrap();
        let account = st
            .store
            .add_account(BackendKind::Codex, name, Some(&folder.path().join(name)))
            .unwrap();
        t.account_id = Some(account.id);
        let spec = worker_spec(&st, &t).await.unwrap();
        assert_eq!(spec.program, default.program);
        if name == "first" {
            assert_eq!(spec.disable_mcp, ["first-tool"]);
            assert!(!spec.disable_features.contains(&"hooks".into()));
        } else {
            assert_eq!(spec.disable_mcp, ["claude-in-firefox", "second-tool"]);
            assert!(spec.disable_features.contains(&"hooks".into()));
            assert!(crate::backends::plan(&spec)
                .args_str()
                .contains(&"mcp_servers.claude-in-firefox.enabled=false".into()));
        }
    }
    std::fs::write(folder.path().join("discovery-mode"), "normal").unwrap();
    assert_eq!(
        worker_spec(&st, &t).await.unwrap().disable_mcp,
        ["rea", "other"]
    );
    std::fs::write(folder.path().join("discovery-mode"), "discovery-error").unwrap();
    assert!(worker_spec(&st, &t).await.is_err());
}

#[tokio::test]
async fn t74_failed_discovery_or_unverified_disables_block_launch() {
    let (folder, st, t) = discovery("normal");
    for mode in [
        "feature-invalid",
        "feature-error",
        "discovery-error",
        "invalid",
        "missing",
        "unsafe",
        "duplicate",
        "drift",
        "override-error",
        "override-ignored",
    ] {
        std::fs::write(folder.path().join("discovery-mode"), mode).unwrap();
        let error = crate::projects::worker_spec(&st, &t)
            .await
            .err()
            .expect(mode);
        assert!(!format!("{error:#}").contains("private fixture detail"));
    }
}

#[tokio::test]
async fn t74_refused_override_never_retries_unprotected() {
    for name in ["other", "claude-in-firefox", "still-running"] {
        let (folder, st, t) = discovery(&format!("refuse-{name}"));
        crate::projects::worker::spawn(st.clone(), st.sink(), t.id.clone(), Some("fixture".into()))
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(6), async {
            while crate::projects::is_running(&st, &t.id).await {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(st.store.thread(&t.id).unwrap().status, "failed");
        assert_eq!(
            std::fs::read_to_string(folder.path().join("attempts")).unwrap(),
            "protected\n"
        );
    }
}

#[tokio::test]
async fn t74_app_server_session_must_confirm_isolation_before_first_turn() {
    for mode in [
        "session-init-error",
        "session-resume-error",
        "session-reserved",
        "session-disabled",
        "session-drift",
        "session-pagination",
        "session-invalid",
        "session-no-council",
    ] {
        let (folder, mut st, t) = discovery(mode);
        Arc::get_mut(&mut st).unwrap().mcp_helper = Some("/fake/council".into());
        st.store
            .set_thread_session(&t.id, Some("resume-fixture"))
            .unwrap();
        crate::projects::worker::spawn(st.clone(), st.sink(), t.id.clone(), Some("fixture".into()))
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(6), async {
            while crate::projects::is_running(&st, &t.id).await {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect(mode);
        assert_eq!(st.store.thread(&t.id).unwrap().status, "failed", "{mode}");
        let requests = std::fs::read_to_string(folder.path().join("requests")).unwrap();
        assert!(
            !requests.contains("thread/start") && !requests.contains("turn/start"),
            "{mode}: {requests}"
        );
        if !mode.ends_with("error") {
            assert!(requests.contains("mcpServerStatus/list"));
        }
    }
}

#[tokio::test]
async fn t74_effective_feature_disables_require_explicit_false() {
    let (folder, st, t) = discovery("normal");
    let spec = crate::projects::worker_spec(&st, &t).await.unwrap();
    assert_eq!(spec.disable_features, ["apps"]);
    for mode in [
        "feature-ignored",
        "feature-contradictory",
        "feature-verify-error",
        "feature-missing",
        "feature-duplicate",
        "feature-drift",
        "feature-bad-value",
    ] {
        std::fs::write(folder.path().join("discovery-mode"), mode).unwrap();
        let err = crate::projects::worker_spec(&st, &t)
            .await
            .err()
            .expect(mode);
        if mode == "feature-ignored" {
            assert!(err.to_string().contains("disabled worker features"));
        }
        assert!(!crate::projects::is_running(&st, &t.id).await);
    }
}

async fn cancel_startup(stop: bool, blocked: bool) {
    use crate::projects::{self, worker::Cmd};
    use std::time::Duration;
    let (folder, st, t) = discovery(if blocked {
        "session-blocked"
    } else {
        "session-ready"
    });
    let requests = folder.path().join("requests");
    let cancel = move || if stop { Cmd::Stop } else { Cmd::Interrupt };
    let sink: crate::chats::Sink = if blocked {
        st.sink()
    } else {
        // This synchronous event occurs after verification but before dispatch.
        // Inject a second Send followed by cancellation in that exact window.
        let st = st.clone();
        let id = t.id.clone();
        Arc::new(move |_, v| {
            if v["kind"] == "status" && v["status"] == "working" {
                let workers = st.workers.try_lock().unwrap();
                let tx = workers.get(&id).unwrap();
                tx.send(Cmd::Send("second".into())).unwrap();
                tx.send(cancel()).unwrap();
            }
        })
    };
    projects::worker::spawn(st.clone(), sink, t.id.clone(), Some("first".into()))
        .await
        .unwrap();
    if blocked {
        tokio::time::timeout(Duration::from_secs(3), async {
            while !std::fs::read_to_string(&requests)
                .unwrap_or_default()
                .contains("mcpServerStatus/list")
            {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("fixture never received inventory request");
        projects::command(&st, &t.id, Cmd::Send("second".into()))
            .await
            .unwrap();
        projects::command(&st, &t.id, cancel()).await.unwrap();
    }
    let expected = if stop || blocked { "stopped" } else { "idle" };
    tokio::time::timeout(Duration::from_secs(2), async {
        while st.store.thread(&t.id).unwrap().status != expected {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("cancellation waited for inventory timeout");
    if expected == "idle" {
        projects::stop(&st, &t.id).await.unwrap();
    }
    tokio::time::timeout(Duration::from_secs(2), async {
        while projects::is_running(&st, &t.id).await {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        st.store
            .items(&t.id, None)
            .unwrap()
            .iter()
            .filter(|i| i.text.contains("2 queued messages were not sent"))
            .count(),
        1
    );
    let log = std::fs::read_to_string(requests).unwrap();
    assert!(log.ends_with("drained\n"), "{log}");
    assert_eq!(log.matches("mcpServerStatus/list").count(), 1, "{log}");
    assert_eq!(log.matches("turn/start").count(), 0, "{log}");
    assert_eq!(log.matches("turn/steer").count(), 0, "{log}");
}

#[tokio::test]
async fn t74_stop_during_verification_dispatches_zero_prompts() {
    cancel_startup(true, true).await;
}
#[tokio::test]
async fn t74_interrupt_during_verification_dispatches_zero_prompts() {
    cancel_startup(false, true).await;
}
#[tokio::test]
async fn t74_stop_at_dispatch_boundary_sends_zero_prompts() {
    cancel_startup(true, false).await;
}
#[tokio::test]
async fn t74_interrupt_at_dispatch_boundary_sends_zero_prompts() {
    cancel_startup(false, false).await;
}

async fn wait_for_file(path: &Path, expected: &str) {
    // The fixture is an external process. Its wall-time budget must not
    // expire when a test advances the worker's virtual clock.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(4);
    while !std::fs::read_to_string(path)
        .unwrap_or_default()
        .contains(expected)
    {
        assert!(
            std::time::Instant::now() < deadline,
            "fixture did not report {expected} in {}",
            path.display()
        );
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
}

async fn cancel_discovery(stop: bool) {
    use crate::projects;
    for phase in 1..=4 {
        let (folder, st, t) = discovery(&format!("block-probe-{phase}"));
        // Use the same thread for the initial launch and the resume. Both must
        // register before probing, and each gets an independent cancellation.
        for resume in [false, true] {
            let probes = folder.path().join("probes");
            std::fs::write(&probes, "").unwrap();
            let launch = async {
                if resume {
                    st.store
                        .set_thread_session(&t.id, Some("saved-session"))
                        .unwrap();
                    projects::resume(st.clone(), st.sink(), &t.id, Some("resume".into())).await
                } else {
                    projects::send(st.clone(), st.sink(), &t.id, "initial", "Council").await
                }
            };
            let cancel = async {
                wait_for_file(&probes, &format!("{phase}\n")).await;
                assert!(projects::is_running(&st, &t.id).await);
                projects::command(&st, &t.id, projects::worker::Cmd::Send("queued".into()))
                    .await
                    .unwrap();
                if stop {
                    projects::stop(&st, &t.id).await.unwrap();
                } else {
                    projects::interrupt(&st, &t.id).await.unwrap();
                }
            };
            let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
                tokio::join!(launch, cancel)
            })
            .await
            .expect("discovery did not cancel promptly");
            result.unwrap();
            assert!(!projects::is_running(&st, &t.id).await);
            assert_eq!(st.store.thread(&t.id).unwrap().status, "stopped");
            assert_eq!(
                std::fs::read_to_string(&probes).unwrap().lines().count(),
                phase
            );
            assert_eq!(
                st.store
                    .items(&t.id, None)
                    .unwrap()
                    .iter()
                    .filter(|i| i.text.contains("2 queued messages were not sent"))
                    .count(),
                if resume { 2 } else { 1 }
            );
            assert!(!folder.path().join("unexpected-launch").exists());
        }
    }
}

#[tokio::test]
async fn t74_stop_cancels_each_discovery_probe_and_resume() {
    cancel_discovery(true).await;
}

#[tokio::test]
async fn t74_interrupt_cancels_each_discovery_probe_and_resume() {
    cancel_discovery(false).await;
}

async fn delayed_turn(mode: &str, expected: &str) {
    use crate::projects::{self, worker::Cmd};
    use std::time::Duration;
    let (folder, st, t) = discovery(mode);
    let prompts = folder.path().join("prompts");
    projects::worker::spawn(st.clone(), st.sink(), t.id.clone(), Some("first".into()))
        .await
        .unwrap();
    wait_for_file(&prompts, "first").await;
    // The server is holding both ID sources. Queue a steer, discard it,
    // repeat the interrupt, then enqueue new work before releasing the ID.
    for cmd in [
        Cmd::Send("discard".into()),
        Cmd::Interrupt,
        Cmd::Interrupt,
        Cmd::Send("next".into()),
    ] {
        projects::command(&st, &t.id, cmd).await.unwrap();
    }
    std::fs::write(folder.path().join("release"), "").unwrap();
    wait_for_file(&prompts, "next").await;
    tokio::time::timeout(Duration::from_secs(3), async {
        while st.store.thread(&t.id).unwrap().status != "idle" {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        projects::stop(&st, &t.id).await.unwrap();
        while projects::is_running(&st, &t.id).await {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(std::fs::read_to_string(prompts).unwrap(), "first\nnext\n");
    let requests = std::fs::read_to_string(folder.path().join("requests")).unwrap();
    assert!(!requests.contains("turn/steer"));
    assert_eq!(
        requests.matches("turn/interrupt").count(),
        expected.lines().count()
    );
    assert_eq!(
        std::fs::read_to_string(folder.path().join("interrupts")).unwrap_or_default(),
        expected
    );
}

#[tokio::test]
async fn t74_pending_interrupt_matches_delayed_start_response_only_once() {
    delayed_turn("session-delayed-response", "thread-fake-1 turn-1\n").await;
}

#[tokio::test]
async fn t74_pending_interrupt_matches_delayed_started_event_only_once() {
    delayed_turn("session-delayed-event", "thread-fake-1 turn-1\n").await;
}

#[tokio::test]
async fn t74_failed_start_drops_pending_interrupt_before_next_turn() {
    delayed_turn("session-delayed-error", "").await;
}

#[cfg(target_os = "linux")]
fn in_subreaper() -> bool {
    // Only the isolated test process adopts orphans. Never change the app's
    // subreaper setting or collect an unrelated test's child.
    if std::env::var_os("COUNCIL_TEST_PROBE_SUBREAPER").is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", std::thread::current().name().unwrap()])
            .env("COUNCIL_TEST_PROBE_SUBREAPER", "1")
            .status()
            .unwrap();
        assert!(status.success());
        return false;
    }
    // SAFETY: process-local Linux setting with an integer argument.
    assert_eq!(
        unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) },
        0
    );
    true
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn t74_discovery_group_stop_interrupt_timeout_reap_child_and_grandchild() {
    use crate::projects;
    use std::time::Duration;
    if !in_subreaper() {
        return;
    }
    for action in ["stop", "interrupt", "timeout"] {
        let (folder, st, t) = discovery(&format!("probe-tree-{action}"));
        let tree = folder.path().join("tree");
        let launch =
            projects::worker::spawn(st.clone(), st.sink(), t.id.clone(), Some("first".into()));
        let cancel = async {
            wait_for_file(&tree, "ready").await;
            match action {
                "stop" => projects::stop(&st, &t.id).await.unwrap(),
                "interrupt" => projects::interrupt(&st, &t.id).await.unwrap(),
                _ => {
                    tokio::time::pause();
                    tokio::time::advance(Duration::from_secs(11)).await;
                    tokio::time::resume();
                }
            }
        };
        let (result, ()) = tokio::join!(launch, cancel);
        if action == "timeout" {
            assert!(result.unwrap_err().to_string().contains("timed out"));
        } else {
            result.unwrap();
        }
        assert!(!projects::is_running(&st, &t.id).await);
        assert_tree_gone(&tree).await;
    }

    // Preserve the successful launcher's final inventory whether the
    // surviving descendant closes its stdio descriptors or retains them.
    for mode in ["probe-closed", "probe-held"] {
        let (folder, st, t) = discovery(mode);
        tokio::time::timeout(Duration::from_secs(3), projects::worker_spec(&st, &t))
            .await
            .expect(mode)
            .unwrap();
        assert_tree_gone(&folder.path().join("tree")).await;
    }

    for failure in [
        "session-init-error",
        "session-reserved",
        "refuse-still-running",
    ] {
        let (folder, st, t) = discovery(&format!("worker-tree-{failure}"));
        projects::worker::spawn(st.clone(), st.sink(), t.id.clone(), Some("first".into()))
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while projects::is_running(&st, &t.id).await {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect(failure);
        assert_eq!(
            st.store.thread(&t.id).unwrap().status,
            "failed",
            "{failure}"
        );
        assert_tree_gone(&folder.path().join("tree")).await;
    }
}

#[cfg(target_os = "linux")]
async fn assert_tree_gone(tree: &Path) {
    use std::time::Duration;
    let ids: Vec<i32> = std::fs::read_to_string(tree)
        .unwrap()
        .split_whitespace()
        .take(3)
        .map(|s| s.parse().unwrap())
        .collect();
    assert_eq!(ids[0], ids[2]);
    assert!(ids[0] > 1 && ids[1] > 1);
    // The launcher must already have been reaped by discovery.
    let mut status = 0;
    // SAFETY: positive fixture PIDs only, valid status buffer.
    assert_eq!(
        unsafe { libc::waitpid(ids[0], &mut status, libc::WNOHANG) },
        -1
    );
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::ECHILD)
    );
    tokio::time::timeout(Duration::from_secs(2), async {
        while unsafe { libc::waitpid(ids[1], &mut status, libc::WNOHANG) } == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("grandchild survived discovery cleanup");
    assert!(libc::WIFSIGNALED(status));
    assert_eq!(libc::WTERMSIG(status), libc::SIGKILL);
    assert_eq!(unsafe { libc::killpg(ids[0], 0) }, -1);
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::ESRCH)
    );
}

async fn queued_turn(case: &str, retry: bool) {
    use crate::projects::{self, worker::Cmd};
    use std::time::Duration;
    let (folder, st, t) = discovery(&format!("session-queue-{case}"));
    let dispatch = folder.path().join("dispatch");
    let sink: crate::chats::Sink = if case == "overdue" {
        Arc::new(|_, event| {
            if event["kind"] == "delta" && event["text"] == "clock" {
                // Advance synchronously while processing the first frame.
                // Tokio advances the clock before yielding. The rest of the
                // burst stays readable even before timer wakes are serviced.
                use futures_util::FutureExt;
                tokio::time::pause();
                let before = tokio::time::Instant::now();
                let _ = tokio::time::advance(Duration::from_secs(11)).now_or_never();
                assert!(before.elapsed() >= Duration::from_secs(11));
                tokio::time::resume();
            }
        })
    } else {
        st.sink()
    };
    projects::worker::spawn(st.clone(), sink, t.id.clone(), Some("first".into()))
        .await
        .unwrap();
    wait_for_file(&dispatch, "start first").await;
    for text in ["second", "tail"] {
        projects::command(&st, &t.id, Cmd::Send(text.into()))
            .await
            .unwrap();
    }
    std::fs::write(folder.path().join("release"), "").unwrap();
    if case.starts_with("cancel") {
        wait_for_file(&dispatch, "steer second").await;
        if case == "cancel-retry" {
            wait_for_file(&folder.path().join("barrier"), "ready").await;
        }
        projects::interrupt(&st, &t.id).await.unwrap();
        projects::command(&st, &t.id, Cmd::Send("after".into()))
            .await
            .unwrap();
    }
    if case == "missing" {
        wait_for_file(&dispatch, "steer second").await;
        wait_for_file(&folder.path().join("withheld"), "ready").await;
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(11)).await;
        tokio::time::resume();
    }
    let last = if case.starts_with("cancel") {
        "after"
    } else {
        "tail"
    };
    wait_for_file(&dispatch, &format!("start {last}")).await;
    tokio::time::timeout(Duration::from_secs(3), async {
        while st.store.thread(&t.id).unwrap().status != "idle" {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        projects::stop(&st, &t.id).await.unwrap();
        while projects::is_running(&st, &t.id).await {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    let mut expected = String::from("turn/start first\n");
    if case != "immediate" {
        expected.push_str("turn/steer second\n");
    }
    if retry || case == "immediate" {
        expected.push_str("turn/start second\n");
    }
    expected.push_str(&format!("turn/start {last}\n"));
    assert_eq!(
        std::fs::read_to_string(dispatch).unwrap(),
        expected,
        "{case}"
    );
    let uncertain = st
        .store
        .items(&t.id, None)
        .unwrap()
        .iter()
        .filter(|i| i.kind == "error" && i.text.contains("Delivery is uncertain"))
        .count();
    assert_eq!(
        uncertain,
        usize::from(
            case.starts_with("conflict-")
                || matches!(case, "mixed" | "internal" | "missing" | "overdue")
        ),
        "{case}"
    );
}

#[tokio::test]
async fn t74_consecutive_start_and_completion_preserve_queued_prompts_in_order() {
    queued_turn("immediate", false).await;
}

#[tokio::test]
async fn t74_rejected_steer_retries_once_before_or_after_completion() {
    for case in ["early", "late"] {
        queued_turn(case, true).await;
    }
}

#[tokio::test]
async fn t74_interrupt_cancels_pending_steer_and_queued_retry() {
    queued_turn("cancel", false).await;
    queued_turn("cancel-retry", false).await;
}

#[tokio::test]
async fn t74_accepted_or_ambiguous_steer_never_replays() {
    for case in ["accepted", "mixed", "internal", "missing"] {
        queued_turn(case, false).await;
    }
}

async fn queue_boundary(case: &str) {
    use crate::projects::{self, worker::Cmd};
    use std::time::Duration;
    let (folder, st, t) = discovery(&format!("session-queue-{case}"));
    let dir = folder.path();
    let (tx, mut changes) = tokio::sync::mpsc::unbounded_channel();
    *st.status_tx.lock().unwrap() = Some(tx);
    projects::worker::spawn(st.clone(), st.sink(), t.id.clone(), Some("first".into()))
        .await
        .unwrap();
    wait_for_file(&dir.join("dispatch"), "start first").await;
    let scratch = dir.join(".council-tmp").join("still-needed");
    std::fs::create_dir_all(scratch.parent().unwrap()).unwrap();
    std::fs::write(&scratch, "fixture").unwrap();
    projects::command(&st, &t.id, Cmd::Send("second".into()))
        .await
        .unwrap();
    if case == "eof-steer" {
        projects::command(&st, &t.id, Cmd::Send("third".into()))
            .await
            .unwrap();
    }
    std::fs::write(dir.join("release"), "").unwrap();
    if case == "eof" {
        // This test runs on a single-thread runtime. Keep the worker parked
        // until completion and EOF are both readable before dispatch.
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while !dir.join("closed").exists() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    let eof = case.starts_with("eof");
    if !eof {
        wait_for_file(&dir.join("barrier"), "ready").await;
        assert_eq!(st.store.thread(&t.id).unwrap().status, "working");
        assert!(scratch.exists(), "premature scratch cleanup");
        while let Ok(change) = changes.try_recv() {
            assert!(
                matches!(change.new.as_str(), "starting" | "working"),
                "premature supervisor notification: {change:?}"
            );
        }
        std::fs::write(dir.join("finish"), "").unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            while st.store.thread(&t.id).unwrap().status != "idle" {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("missing final completion");
        projects::stop(&st, &t.id).await.unwrap();
    }
    tokio::time::timeout(Duration::from_secs(5), async {
        while projects::is_running(&st, &t.id).await {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    let mut idle = 0;
    while let Ok(change) = changes.try_recv() {
        if change.new == "idle" {
            idle += 1;
        }
    }
    assert!(scratch.exists());
    assert_eq!(idle, if eof { 0 } else { 1 });
    if eof {
        assert_eq!(st.store.thread(&t.id).unwrap().status, "failed");
        let items = st.store.items(&t.id, None).unwrap();
        let warning = items
            .iter()
            .find(|i| i.kind == "error" && i.text.contains("One queued message was not sent"))
            .expect("visible queue warning");
        assert_eq!(
            warning.text.contains("may have been delivered"),
            case == "eof-steer"
        );
        assert!(warning.text.contains("did not replay"));
        assert_eq!(std::fs::read_to_string(dir.join("after-eof")).unwrap(), "");
        assert_eq!(
            std::fs::read_to_string(dir.join("dispatch")).unwrap(),
            if case == "eof" {
                "turn/start first\n"
            } else {
                "turn/start first\nturn/steer second\n"
            }
        );
    }
}

#[tokio::test]
async fn t74_completion_then_eof_reports_unsent_and_uncertain_without_replay() {
    queue_boundary("eof").await;
    queue_boundary("eof-steer").await;
}

#[tokio::test]
async fn t74_idle_scratch_and_supervisor_wait_for_queue_and_steer_reply() {
    queue_boundary("hold-next").await;
    queue_boundary("hold-steer").await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn t74_exited_launcher_drains_final_frames_and_kills_stdout_holder() {
    use crate::projects::{self, worker};
    use std::time::Duration;
    if !in_subreaper() {
        return;
    }
    for cloud in [false, true] {
        let (folder, st, t) = discovery(if cloud {
            "held-cloud-output"
        } else {
            "session-held-output"
        });
        let (tx, mut changes) = tokio::sync::mpsc::unbounded_channel();
        *st.status_tx.lock().unwrap() = Some(tx);
        let first = Some("fixture".into());
        if cloud {
            let launch = worker::CloudLaunch {
                program: fake_codex().into(),
                account: st.store.account(t.account_id.as_deref().unwrap()).unwrap(),
                cwd: folder.path().into(),
                env: None,
                model: None,
            };
            worker::spawn_cloud(st.clone(), st.sink(), t.id.clone(), launch, first)
                .await
                .unwrap();
        } else {
            worker::spawn(st.clone(), st.sink(), t.id.clone(), first)
                .await
                .unwrap();
        }
        wait_for_file(&folder.path().join("tree"), "ready").await;
        tokio::time::timeout(Duration::from_secs(3), async {
            while changes.recv().await.unwrap().new != "idle" {}
            if cloud {
                // The cloud follower stays available for the next turn.
                projects::stop(&st, &t.id).await.unwrap();
            }
            while projects::is_running(&st, &t.id).await {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("worker waited for descendant EOF");
        assert_tree_gone(&folder.path().join("tree")).await;
        assert!(
            st.store
                .items(&t.id, None)
                .unwrap()
                .iter()
                .any(|i| i.text == "final fixture output"),
            "lost final output, cloud={cloud}"
        );
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn t74_stop_cancels_full_pipe_start_and_steer_without_replay() {
    full_pipe(PipeEnd::Stop).await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn t74_interrupt_cancels_full_pipe_start_and_steer_without_replay() {
    full_pipe(PipeEnd::Interrupt).await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn t74_launcher_exit_during_partial_write_kills_stdin_holder_without_replay() {
    if in_subreaper() {
        full_pipe(PipeEnd::Exit).await;
    }
}

#[cfg(target_os = "linux")]
enum PipeEnd {
    Stop,
    Interrupt,
    Exit,
}

#[cfg(target_os = "linux")]
async fn full_pipe(end: PipeEnd) {
    let launcher_exit = matches!(end, PipeEnd::Exit);
    use crate::projects::{self, worker::Cmd};
    use std::time::Duration;
    for steer in [false, true] {
        let behavior = if launcher_exit {
            "partial-exit"
        } else {
            "block"
        };
        let request = if steer { "steer" } else { "start" };
        let (folder, st, t) = discovery(&format!("session-{behavior}-{request}"));
        let requests = folder.path().join("requests");
        let first = steer.then(|| "first".to_string());
        projects::worker::spawn(st.clone(), st.sink(), t.id.clone(), first)
            .await
            .unwrap();
        wait_for_file(
            &requests,
            if steer {
                "turn/start"
            } else {
                "mcpServerStatus/list"
            },
        )
        .await;
        projects::command(&st, &t.id, Cmd::Send("x".repeat(2 << 20)))
            .await
            .unwrap();
        let full = folder.path().join("full");
        wait_for_file(&full, "ready").await;
        let pid: i32 = std::fs::read_to_string(full)
            .unwrap()
            .split_whitespace()
            .next()
            .unwrap()
            .parse()
            .unwrap();
        assert!(pid > 1);
        projects::command(&st, &t.id, Cmd::Send("tail".into()))
            .await
            .unwrap();
        if launcher_exit {
            std::fs::write(folder.path().join("release"), "").unwrap();
        } else if matches!(end, PipeEnd::Interrupt) {
            projects::interrupt(&st, &t.id).await.unwrap();
        } else {
            projects::stop(&st, &t.id).await.unwrap();
        }
        tokio::time::timeout(Duration::from_secs(2), async {
            while projects::is_running(&st, &t.id).await {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("teardown waited for a blocked write");
        if launcher_exit {
            assert_tree_gone(&folder.path().join("tree")).await;
        }
        assert_eq!(
            st.store.thread(&t.id).unwrap().status,
            if launcher_exit { "failed" } else { "stopped" }
        );
        // SAFETY: only test whether our positive fixture PID still exists.
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ESRCH)
        );
        let items = st.store.items(&t.id, None).unwrap();
        let warnings: Vec<_> = items
            .iter()
            .filter(|i| i.kind == "error" && i.text.contains("Delivery is uncertain"))
            .collect();
        assert_eq!(warnings.len(), 1);
        if matches!(end, PipeEnd::Interrupt) {
            assert!(warnings[0].text.contains("Interrupted during input write"));
        }
        assert!(warnings[0].text.contains("One queued message was not sent"));
        assert!(warnings[0].text.contains("did not replay"));
        let log = std::fs::read_to_string(requests).unwrap();
        assert_eq!(log.lines().filter(|m| *m == "initialize").count(), 1);
        assert_eq!(log.matches("turn/start").count(), usize::from(steer));
        assert!(!log.contains("turn/steer"));
    }
}

#[tokio::test]
async fn t74_eof_during_initialization_and_verification_counts_all_unsent() {
    use crate::projects::{self, worker::Cmd};
    use std::time::Duration;
    for (mode, phase, cause) in [
        ("session-eof-init", "initialize", "before initialization"),
        (
            "session-eof-verify",
            "mcpServerStatus/list",
            "closed during isolation check",
        ),
    ] {
        let (folder, st, t) = discovery(mode);
        let requests = folder.path().join("requests");
        projects::worker::spawn(st.clone(), st.sink(), t.id.clone(), Some("first".into()))
            .await
            .unwrap();
        wait_for_file(&requests, phase).await;
        for text in ["second", "third"] {
            projects::command(&st, &t.id, Cmd::Send(text.into()))
                .await
                .unwrap();
        }
        std::fs::write(folder.path().join("release"), "").unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            while projects::is_running(&st, &t.id).await {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect(mode);
        let thread = st.store.thread(&t.id).unwrap();
        assert_eq!(thread.status, "failed");
        let warning = thread.error.unwrap();
        assert!(warning.contains(cause), "{warning}");
        assert!(
            warning.contains("3 queued messages were not sent"),
            "{warning}"
        );
        assert!(!warning.contains("uncertain"));
        assert!(st
            .store
            .items(&t.id, None)
            .unwrap()
            .iter()
            .any(|i| i.kind == "error" && i.text == warning));
        let log = std::fs::read_to_string(requests).unwrap();
        assert_eq!(log.lines().filter(|m| *m == "initialize").count(), 1);
        assert!(!log.contains("turn/"));
    }
}

#[tokio::test]
async fn t74_startup_failures_count_accepted_followups_exactly_once() {
    use crate::projects::{self, worker::Cmd};
    for (stage, cause) in [
        ("discovery", "Codex discovery or isolation override failed"),
        ("account", "Worker account changed after discovery"),
        ("spawn", "could not start"),
    ] {
        let (folder, st, t) = discovery(&format!("startup-fail-{stage}"));
        let executable = folder.path().join("fake-codex");
        std::fs::copy(fake_codex(), &executable).unwrap();
        st.settings.write().unwrap().codex_path = executable.to_str().unwrap().into();
        let launch =
            projects::worker::spawn(st.clone(), st.sink(), t.id.clone(), Some("first".into()));
        let followups = async {
            wait_for_file(&folder.path().join("barrier"), "ready").await;
            for text in ["second", "third"] {
                projects::command(&st, &t.id, Cmd::Send(text.into()))
                    .await
                    .unwrap();
            }
            match stage {
                "account" => {
                    st.store
                        .rename_account(t.account_id.as_deref().unwrap(), "Changed fixture")
                        .unwrap();
                }
                "spawn" => std::fs::rename(&executable, folder.path().join("moved")).unwrap(),
                _ => {}
            }
            std::fs::write(folder.path().join("release"), "").unwrap();
        };
        let (result, ()) = tokio::join!(launch, followups);
        assert_eq!(result.is_err(), stage == "discovery");
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            while projects::is_running(&st, &t.id).await {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        let thread = st.store.thread(&t.id).unwrap();
        assert_eq!(thread.status, "failed");
        let error = thread.error.unwrap();
        assert!(error.contains(cause), "{error}");
        assert_eq!(
            error.matches("3 queued messages were not sent").count(),
            1,
            "{error}"
        );
        assert!(!error.contains("uncertain"));
        let items = st.store.items(&t.id, None).unwrap();
        assert_eq!(
            items
                .iter()
                .filter(|i| i.kind == "error" && i.text == error)
                .count(),
            1
        );
    }
}

#[tokio::test]
async fn t74_continuously_ready_stdout_cannot_replay_overdue_steer() {
    queued_turn("overdue", false).await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn t74_exited_launcher_blocks_queued_start_and_steer_before_next_poll() {
    use crate::projects::{self, worker::Cmd};
    use std::time::Duration;
    if !in_subreaper() {
        return;
    }
    for kind in ["start", "steer"] {
        let (folder, st, t) = discovery(&format!("session-exit-queued-{kind}"));
        let dir = folder.path().to_path_buf();
        let sink: crate::chats::Sink = Arc::new(move |_, event| {
            if event["kind"] != "delta" || event["text"] != "exit barrier" {
                return;
            }
            // Stay in the current poll of the session, while the supervisor
            // is suspended. Only release the callback once the unreaped
            // fixture leader has exited. The descendant still owns both pipes.
            let tree = std::fs::read_to_string(dir.join("tree")).unwrap();
            let pid: u32 = tree.split_whitespace().next().unwrap().parse().unwrap();
            std::fs::write(dir.join("exit-now"), "").unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            loop {
                let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
                if stat.contains(") Z ") {
                    break;
                }
                assert!(std::time::Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(1));
            }
        });
        projects::worker::spawn(st.clone(), sink, t.id.clone(), Some("first".into()))
            .await
            .unwrap();
        let tree = folder.path().join("tree");
        wait_for_file(&tree, "ready").await;
        projects::command(&st, &t.id, Cmd::Send("must stay queued".into()))
            .await
            .unwrap();
        std::fs::write(folder.path().join("release"), "").unwrap();
        tokio::time::timeout(Duration::from_secs(4), async {
            while projects::is_running(&st, &t.id).await {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        assert_tree_gone(&tree).await;
        assert!(folder.path().join("exit-now").exists());
        assert!(!folder.path().join("unexpected-write").exists());
        let thread = st.store.thread(&t.id).unwrap();
        assert_eq!(thread.status, "failed");
        let warning = thread.error.unwrap();
        assert!(
            warning.contains("One queued message was not sent"),
            "{warning}"
        );
        assert_eq!(warning.contains("uncertain"), kind == "steer", "{warning}");
        assert!(warning.contains("did not replay"));
    }
}

#[tokio::test]
async fn t74_conflicting_steer_replies_in_either_order_cancel_only_the_retry() {
    for case in ["conflict-reject-first", "conflict-accept-first"] {
        queued_turn(case, false).await;
    }
}

fn claude_fixture(mode: &str) -> (tempfile::TempDir, Arc<AppState>, crate::store::Thread) {
    let (folder, st, t) = discovery(mode);
    let a = st
        .store
        .add_account(BackendKind::Claude, "Fixture", None)
        .unwrap();
    st.store
        .set_thread_runner(&t.id, "claude", &a.id, None)
        .unwrap();
    st.settings.write().unwrap().claude_path = fake_codex();
    (folder, st, t)
}

#[tokio::test]
async fn t74_claude_eof_reports_accepted_unsent_followups_without_replay() {
    use crate::projects::{self, worker::Cmd};
    use std::time::Duration;
    let (folder, st, t) = claude_fixture("claude-eof");
    let sink: crate::chats::Sink = {
        let st = st.clone();
        let id = t.id.clone();
        let closed = folder.path().join("closed");
        Arc::new(move |_, v| {
            if v["kind"] == "delta" && v["text"] == "last Claude frame" {
                // Inject accepted work in the same worker poll as the last
                // frame. The launcher closes stdout but keeps stdin open.
                let workers = st.workers.try_lock().unwrap();
                let tx = workers.get(&id).unwrap();
                tx.send(Cmd::Send("second".into())).unwrap();
                tx.send(Cmd::Send("third".into())).unwrap();
                let deadline = std::time::Instant::now() + Duration::from_secs(2);
                while !closed.exists() {
                    assert!(std::time::Instant::now() < deadline);
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        })
    };
    projects::worker::spawn(st.clone(), sink, t.id.clone(), Some("first".into()))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(4), async {
        while projects::is_running(&st, &t.id).await {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    let t = st.store.thread(&t.id).unwrap();
    assert_eq!(t.status, "failed");
    let warning = t.error.unwrap();
    assert!(
        warning.contains("Claude output ended unexpectedly"),
        "{warning}"
    );
    assert!(
        warning.contains("2 queued messages were not sent"),
        "{warning}"
    );
    assert!(!warning.contains("uncertain"));
    assert_eq!(
        st.store
            .items(&t.id, None)
            .unwrap()
            .iter()
            .filter(|i| i.kind == "error" && i.text == warning)
            .count(),
        1
    );
    assert_eq!(
        std::fs::read_to_string(folder.path().join("after-eof")).unwrap(),
        ""
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn t74_claude_stdout_eof_aborts_partial_write_with_live_launcher() {
    claude_blocked_write(false).await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn t74_claude_interrupt_aborts_partial_write_without_replay() {
    claude_blocked_write(true).await;
}

#[cfg(target_os = "linux")]
async fn claude_blocked_write(interrupt: bool) {
    use crate::projects::{self, worker::Cmd};
    use std::time::Duration;
    let (folder, st, t) = claude_fixture(if interrupt {
        "claude-block-interrupt"
    } else {
        "claude-block-eof"
    });
    let (tx, mut changes) = tokio::sync::mpsc::unbounded_channel();
    *st.status_tx.lock().unwrap() = Some(tx);
    projects::worker::spawn(
        st.clone(),
        st.sink(),
        t.id.clone(),
        Some("x".repeat(2 << 20)),
    )
    .await
    .unwrap();
    let dir = folder.path();
    wait_for_file(&dir.join("full"), "ready").await;
    let pid: i32 = std::fs::read_to_string(dir.join("launches"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(pid > 1);
    let scratch = dir.join(".council-tmp").join("in-use");
    std::fs::create_dir_all(scratch.parent().unwrap()).unwrap();
    std::fs::write(&scratch, "fixture").unwrap();
    projects::command(&st, &t.id, Cmd::Send("tail".into()))
        .await
        .unwrap();
    if interrupt {
        projects::interrupt(&st, &t.id).await.unwrap();
    } else {
        std::fs::write(dir.join("release"), "").unwrap();
    }
    tokio::time::timeout(Duration::from_secs(2), async {
        while projects::is_running(&st, &t.id).await {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("worker did not wake from a full stdin pipe");
    assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::ESRCH)
    );
    let thread = st.store.thread(&t.id).unwrap();
    let warning = if interrupt {
        assert_eq!(thread.status, "stopped");
        let items = st.store.items(&t.id, None).unwrap();
        let warnings: Vec<_> = items
            .iter()
            .filter(|i| i.text.contains("Delivery is uncertain"))
            .collect();
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].text.contains("Interrupted during input write"));
        warnings[0].text.clone()
    } else {
        assert_eq!(thread.status, "failed");
        let warning = thread.error.unwrap();
        assert!(
            warning.contains("stdout closed during input write"),
            "{warning}"
        );
        warning
    };
    assert!(warning.contains("One queued message was not sent"));
    assert!(warning.contains("One in-flight request may have been delivered"));
    assert!(warning.contains("did not replay"));
    assert_eq!(
        std::fs::read_to_string(dir.join("launches"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    assert!(scratch.exists());
    while let Ok(change) = changes.try_recv() {
        assert_ne!(change.new, "idle");
    }
}

async fn claude_results(variant: &str) {
    use crate::projects::{self, worker::Cmd};
    use std::time::Duration;
    let (folder, st, t) = claude_fixture(&format!("claude-results-{variant}"));
    let dir = folder.path();
    let scratch = dir.join(".council-tmp").join("in-use");
    std::fs::create_dir_all(scratch.parent().unwrap()).unwrap();
    std::fs::write(&scratch, "fixture").unwrap();
    let (tx, mut changes) = tokio::sync::mpsc::unbounded_channel();
    *st.status_tx.lock().unwrap() = Some(tx);
    let startup = variant == "startup";
    let sink: crate::chats::Sink = {
        let st = st.clone();
        let id = t.id.clone();
        Arc::new(move |_, v| {
            // Register the follow-ups before the launch task even starts.
            if v["kind"] == "status" && v["status"] == "starting" {
                let workers = st.workers.try_lock().unwrap();
                let tx = workers.get(&id).unwrap();
                if startup {
                    tx.send(Cmd::Send("initial".into())).unwrap();
                } else {
                    for i in 1..=2 {
                        tx.send(Cmd::Send(format!("follow-up {i}"))).unwrap();
                    }
                }
            }
        })
    };
    projects::worker::spawn(
        st.clone(),
        sink,
        t.id.clone(),
        (!startup).then(|| "initial".into()),
    )
    .await
    .unwrap();
    let approval = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Some(item) = st
                .store
                .items(&t.id, None)
                .unwrap()
                .into_iter()
                .find(|i| i.kind == "approval")
            {
                break item;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    projects::answer(&st, &t.id, &approval.id, false, false)
        .await
        .unwrap();
    wait_for_file(&dir.join("barrier"), "denied").await;
    let log = dir.join("dispatch");
    let mut expected = String::from("initial\n");
    let count = match variant {
        "all" => 3,
        "first" | "limit" => 2,
        _ => 1,
    };
    for index in 1..=count {
        if index > 1 {
            expected.push_str(&format!("follow-up {}\n", index - 1));
            wait_for_file(&log, &expected).await;
        }
        assert_eq!(std::fs::read_to_string(&log).unwrap(), expected);
        assert_eq!(st.store.thread(&t.id).unwrap().status, "working");
        assert!(scratch.exists());
        while let Ok(change) = changes.try_recv() {
            assert!(
                matches!(
                    change.new.as_str(),
                    "starting" | "working" | "waiting_for_you"
                ),
                "{change:?}"
            );
        }
        match variant {
            "interrupt" => projects::interrupt(&st, &t.id).await.unwrap(),
            "stop" => projects::stop(&st, &t.id).await.unwrap(),
            _ => std::fs::write(dir.join(format!("release-{index}")), "").unwrap(),
        }
    }
    let idle = matches!(variant, "startup" | "all" | "interrupt");
    let limited = matches!(variant, "burst" | "limit");
    tokio::time::timeout(Duration::from_secs(5), async {
        if idle {
            while st.store.thread(&t.id).unwrap().status != "idle" {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        } else {
            while projects::is_running(&st, &t.id).await {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
    })
    .await
    .expect("Claude follow-ups did not settle");
    let status = if idle {
        "idle"
    } else if limited {
        "usage_limit"
    } else if variant == "stop" {
        "stopped"
    } else {
        "failed"
    };
    assert_eq!(st.store.thread(&t.id).unwrap().status, status);
    assert_eq!(changes.try_recv().unwrap().new, status);
    assert!(changes.try_recv().is_err());
    assert_eq!(std::fs::read_to_string(&scratch).unwrap(), "fixture");
    if idle {
        projects::stop(&st, &t.id).await.unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            while projects::is_running(&st, &t.id).await {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
    }
    assert_eq!(std::fs::read_to_string(log).unwrap(), expected);
    if !idle && variant != "stop" {
        let tail = if limited { "tail" } else { "after-eof" };
        assert_eq!(std::fs::read_to_string(dir.join(tail)).unwrap(), "");
    }
    let items = st.store.items(&t.id, None).unwrap();
    let warnings: Vec<_> = items
        .iter()
        .filter(|i| i.text.contains("queued message"))
        .collect();
    if matches!(variant, "all" | "startup") {
        assert!(warnings.is_empty());
    } else {
        assert_eq!(warnings.len(), 1);
        let msg = &warnings[0].text;
        let count = if count == 2 {
            "One queued message was not sent"
        } else {
            "2 queued messages were not sent"
        };
        assert!(msg.contains(count), "{msg}");
        if variant != "interrupt" {
            assert!(msg.contains("did not replay"), "{msg}");
        }
    }
    assert_eq!(
        items
            .iter()
            .filter(|i| i.text.contains("Delivery is uncertain"))
            .count(),
        usize::from(matches!(variant, "first" | "stop"))
    );
    if limited {
        assert!(crate::chats::limits(&st).iter().any(|l| l.limited));
    }
}

#[tokio::test]
async fn t74_claude_first_result_does_not_finish_outstanding_followups_on_eof() {
    claude_results("first").await;
}

#[tokio::test]
async fn t74_claude_final_result_publishes_one_idle_and_preserves_legacy_scratch() {
    claude_results("all").await;
}

#[tokio::test]
async fn t74_claude_terminal_limit_supersedes_deferred_idle_and_seals_queue() {
    claude_results("burst").await;
    claude_results("limit").await;
}

#[tokio::test]
async fn t74_claude_startup_followup_prevents_initial_idle() {
    claude_results("startup").await;
}

#[tokio::test]
async fn t74_claude_control_frames_bypass_queued_prompts() {
    claude_results("interrupt").await;
    claude_results("stop").await;
}

#[tokio::test]
async fn t74_claude_empty_startup_publishes_one_idle_without_dispatch() {
    use crate::projects;
    use std::time::Duration;
    let (folder, st, t) = claude_fixture("claude-results-startup");
    let (tx, mut changes) = tokio::sync::mpsc::unbounded_channel();
    *st.status_tx.lock().unwrap() = Some(tx);
    projects::worker::spawn(st.clone(), st.sink(), t.id.clone(), None)
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        assert_eq!(t.status, "starting"); // No duplicate transition for this fixture.
        assert_eq!(changes.recv().await.unwrap().new, "idle");
        projects::stop(&st, &t.id).await.unwrap();
        while projects::is_running(&st, &t.id).await {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(changes.try_recv().unwrap().new, "stopped");
    assert!(changes.try_recv().is_err());
    assert!(!folder.path().join("dispatch").exists());
}

#[tokio::test]
async fn t74_private_scratch_never_walks_existing_or_substituted_roots() {
    use crate::projects;
    use std::{os::unix::fs::symlink, time::Duration};
    let (folder, st, t) = claude_fixture("claude-private-scratch");
    let dir = folder.path();
    let outside = tempfile::tempdir().unwrap();
    let sentinel = outside.path().join("keep");
    std::fs::write(&sentinel, "outside").unwrap();
    let legacy = dir.join(".council-tmp");
    let saved = dir.join("saved");
    let exclude = dir.join(".git/info/exclude");
    let before = std::fs::read(&exclude).ok();
    symlink(outside.path(), &legacy).unwrap();
    for label in ["existing", "substituted"] {
        if label == "substituted" {
            std::fs::rename(&legacy, dir.join("previous-link")).unwrap();
            std::fs::create_dir(&legacy).unwrap();
            std::fs::write(legacy.join("keep"), "original").unwrap();
        }
        projects::worker::spawn(st.clone(), st.sink(), t.id.clone(), Some(label.into()))
            .await
            .unwrap();
        wait_for_file(&dir.join(label), "ready").await;
        if label == "substituted" {
            std::fs::rename(&legacy, &saved).unwrap();
            symlink(outside.path(), &legacy).unwrap();
        }
        std::fs::write(dir.join(format!("release-{label}")), "").unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            while st.store.thread(&t.id).unwrap().status != "idle" {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            projects::stop(&st, &t.id).await.unwrap();
            while projects::is_running(&st, &t.id).await {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        projects::status_changed(&st, &t.id, "stopped", "done");
        assert_eq!(std::fs::read_link(&legacy).unwrap(), outside.path());
        assert_eq!(std::fs::read_to_string(&sentinel).unwrap(), "outside");
        assert_eq!(std::fs::read(&exclude).ok(), before);
    }
    assert_eq!(
        std::fs::read_to_string(saved.join("keep")).unwrap(),
        "original"
    );
}

#[tokio::test]
async fn t74_claude_rejection_without_result_reaps_before_notifying_supervisor() {
    use crate::projects::{self, worker::Cmd};
    use std::time::Duration;
    let (folder, st, t) = claude_fixture("claude-rejected-live");
    let dir = folder.path();
    let (tx, mut changes) = tokio::sync::mpsc::unbounded_channel();
    *st.status_tx.lock().unwrap() = Some(tx);
    let (tx, mut published) = tokio::sync::mpsc::unbounded_channel();
    let sink: crate::chats::Sink = {
        let st = st.clone();
        let id = t.id.clone();
        Arc::new(move |_, v| {
            if v["kind"] == "status" && v["status"] == "usage_limit" {
                tx.send(st.workers.try_lock().is_ok_and(|w| !w.contains_key(&id)))
                    .unwrap();
            }
        })
    };
    projects::worker::spawn(st.clone(), sink, t.id.clone(), Some("first".into()))
        .await
        .unwrap();
    wait_for_file(&dir.join("launches"), "\n").await;
    let pid: i32 = std::fs::read_to_string(dir.join("launches"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(pid > 1);
    projects::command(&st, &t.id, Cmd::Send("tail".into()))
        .await
        .unwrap();
    std::fs::write(dir.join("release"), "").unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let change = changes.recv().await.unwrap();
            if change.new == "usage_limit" {
                break;
            }
            assert!(matches!(change.new.as_str(), "starting" | "working"));
        }
        // At the first supervisor notification the launcher must already be reaped.
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ESRCH)
        );
        assert!(!projects::is_running(&st, &t.id).await);
        assert!(published.recv().await.unwrap());
    })
    .await
    .expect("rejection left a worker running");
    assert!(changes.try_recv().is_err());
    assert!(published.try_recv().is_err());
    assert_eq!(st.store.thread(&t.id).unwrap().status, "usage_limit");
    assert_eq!(std::fs::read_to_string(dir.join("tail")).unwrap(), "");
    assert_eq!(
        std::fs::read_to_string(dir.join("launches"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    let items = st.store.items(&t.id, None).unwrap();
    let warnings: Vec<_> = items
        .iter()
        .filter(|i| i.text.contains("Delivery is uncertain"))
        .collect();
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].text.contains("One queued message was not sent"));
    assert!(warnings[0].text.contains("did not replay"));
    assert!(crate::chats::limits(&st).iter().any(|l| l.limited));
}

#[tokio::test]
async fn t74_private_scratch_rejects_hidden_accounts_before_probe_or_worker() {
    use crate::projects;
    use std::{os::unix::fs::symlink, time::Duration};

    let hidden = tempfile::Builder::new()
        .prefix("council-empty-")
        .tempdir_in("/var/tmp")
        .unwrap();
    for kind in [BackendKind::Claude, BackendKind::Codex] {
        for alias in [false, true] {
            let (folder, st, t) = discovery("block-probe-1");
            st.settings.write().unwrap().claude_path = fake_codex();
            let link = folder.path().join("account-alias");
            symlink(hidden.path(), &link).unwrap();
            let configured = if alias { link.as_path() } else { hidden.path() };
            let a = st
                .store
                .add_account(kind, "Synthetic", Some(configured))
                .unwrap();
            st.store
                .set_thread_runner(&t.id, kind.as_str(), &a.id, None)
                .unwrap();
            let launch =
                projects::worker::spawn(st.clone(), st.sink(), t.id.clone(), Some("unsent".into()));
            let result = tokio::time::timeout(Duration::from_secs(2), launch)
                .await
                .unwrap();
            // Discovery runs before the spawn acknowledgement. Claude's
            // process setup reports failures through the registered worker.
            assert_eq!(result.is_err(), kind == BackendKind::Codex);
            tokio::time::timeout(Duration::from_secs(2), async {
                while projects::is_running(&st, &t.id).await {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .unwrap();
            let thread = st.store.thread(&t.id).unwrap();
            assert_eq!(thread.status, "failed");
            let message = thread.error.unwrap();
            assert!(
                message.contains("hide the configured account directory"),
                "{message}"
            );
            assert!(
                message.contains("One queued message was not sent"),
                "{message}"
            );
            assert!(!message.contains("uncertain"));
            assert!(!folder.path().join("unexpected-launch").exists());
            assert!(!folder.path().join("probes").exists());
        }
    }
}

#[tokio::test]
async fn t74_private_scratch_rechecks_account_alias_after_discovery() {
    use crate::projects::worker_spec;
    use std::os::unix::fs::symlink;
    let (folder, st, mut t) = discovery("accounts");
    let safe = folder.path().join("first");
    std::fs::create_dir(&safe).unwrap();
    let link = folder.path().join("account-alias");
    symlink(&safe, &link).unwrap();
    let a = st
        .store
        .add_account(BackendKind::Codex, "Synthetic", Some(&link))
        .unwrap();
    t.account_id = Some(a.id);
    let spec = worker_spec(&st, &t).await.unwrap();
    assert_eq!(spec.disable_mcp, ["first-tool"]);
    let hidden = tempfile::Builder::new()
        .prefix("council-empty-")
        .tempdir_in("/var/tmp")
        .unwrap();
    std::fs::rename(&link, folder.path().join("original-link")).unwrap();
    let missing = worker_spec(&st, &t).await.unwrap_err();
    assert!(format!("{missing:#}").contains("Cannot resolve configured worker account directory"));
    symlink(hidden.path(), &link).unwrap();
    let error = worker_spec(&st, &t).await.unwrap_err();
    assert!(format!("{error:#}").contains("hide the configured account directory"));
}
