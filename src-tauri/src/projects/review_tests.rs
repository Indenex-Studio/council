use super::*;
use crate::{backends, github::fake_gh_tests, mcp};
use base64::Engine;
use serde_json::Value;
use std::fs;

async fn rpc(st: &Arc<AppState>, token: &str, method: &str, params: Value) -> Value {
    let request = json!({"token":token,"msg":{"id":1,"method":method,"params":params}});
    mcp::handle_line(st, &request.to_string()).await
}

async fn call(st: &Arc<AppState>, token: &str, name: &str, args: Value, error: bool) -> String {
    let response = rpc(st, token, "tools/call", json!({"name":name,"arguments":args})).await;
    assert_eq!(response["result"]["isError"], error, "{response}");
    response["result"]["content"][0]["text"].as_str().unwrap().into()
}

async fn read(st: &Arc<AppState>, token: &str, name: &str, args: Value) -> Value {
    serde_json::from_str(&call(st, token, name, args, false).await).unwrap()
}

#[tokio::test]
async fn project_review_reads() {
    let _one = fake_gh_tests::FAKE_GH.lock().unwrap_or_else(|p| p.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let (mut state, log) = fake_gh_tests::state_with_fake_gh(dir.path());
    state.mcp_helper = Some("/bin/council".into());
    let st = Arc::new(state);
    let fake = format!("{}/tests/fakes", env!("CARGO_MANIFEST_DIR"));
    {
        let mut settings = st.settings.write().unwrap();
        settings.claude_path = format!("{fake}/fake_claude_worker.sh");
        settings.codex_path = format!("{fake}/fake_codex_appserver.py");
    }
    let p = st
        .store
        .create_project(&ProjectInput {
            name: "P".into(),
            short: "p".into(),
            instructions: String::new(),
            repo_path: None,
            base_branch: None,
            github_repo: Some("X/H".into()),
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
    let target = st
        .store
        .create_thread(&p.id, "Cloud", "work", "codex", "a", None, "edit_in_worktree", "user")
        .unwrap();
    let branch = "topic/work";
    st.store.set_thread_cloud(&target.id, None, branch, "main").unwrap();
    let base = "a".repeat(40);
    let first = "b".repeat(40);
    let second = "c".repeat(40);
    let path = "src/a b.rs";
    let mut files = vec![json!({"filename":path,"patch":"+a"}); 6];
    files[5]["patch"] = json!("x".repeat(3001));
    fs::write(
        log.with_extension("log.compare"),
        json!({"files":files,"merge_base_commit":{"sha":base}}).to_string(),
    )
    .unwrap();
    let content = "a".repeat(11999) + "é";
    fs::write(
        log.with_extension("log.file"),
        json!({"type":"file","size":content.len(),"encoding":"base64","content":base64::engine::general_purpose::STANDARD.encode(content)})
            .to_string(),
    )
    .unwrap();

    for kind in [BackendKind::Claude, BackendKind::Codex] {
        let account = st.store.add_account(kind, kind.as_str(), None).unwrap();
        let reviewer = st
            .store
            .create_thread(&p.id, "Review", "review", kind.as_str(), &account.id, None, "read_only", "user")
            .unwrap();
        st.store
            .set_thread_worktree(&reviewer.id, dir.path().to_str().unwrap(), None, None)
            .unwrap();
        let reviewer = st.store.thread(&reviewer.id).unwrap();
        let mut spec = worker_spec(&st, &reviewer).await.unwrap();
        attach_worker_tools(&st, &reviewer, &mut spec);
        assert_eq!(spec.profile, PermissionProfile::ReadOnly);
        spec.disable_mcp.push("council".into());
        let args = backends::plan(&spec).args_str();
        let token = &spec.mcp.as_ref().unwrap().env.iter().find(|(k, _)| k == "COUNCIL_TOKEN").unwrap().1;
        assert!(args.iter().any(|s| s.contains(token)));
        if kind == BackendKind::Claude {
            assert!(args
                .windows(2)
                .any(|w| w[0] == "--allowedTools" && w[1].contains("mcp__council__*") && !w[1].contains("gh api")));
        } else {
            assert!(args
                .iter()
                .any(|s| s == "mcp_servers.council.default_tools_approval_mode=\"approve\""));
            assert!(!args.iter().any(|s| s == "mcp_servers.council.enabled=false"));
        }
        let list = rpc(&st, token, "tools/list", json!({})).await;
        for name in ["github_branch_head", "github_compare", "github_file_at_commit"] {
            assert!(list["result"]["tools"].as_array().unwrap().iter().any(|t| t["name"] == name));
        }
        for head in [&first, &second] {
            fs::write(
                log.with_extension("log.head"),
                json!({"name":branch,"commit":{"sha":head}}).to_string(),
            )
            .unwrap();
            assert_eq!(read(&st, token, "github_branch_head", json!({"branch":branch})).await["sha"], *head);
            let diff = read(&st, token, "github_compare", json!({"base":base,"head":head})).await;
            assert_eq!(diff["files"][0]["patch"], "+a");
            assert_eq!(diff["next_page"], 2);
            let diff = read(&st, token, "github_compare", json!({"base":base,"head":head,"page":2})).await;
            assert_eq!(diff["files"][0]["patch_omitted"], true);
            assert!(diff["next_page"].is_null());
            let file = read(&st, token, "github_file_at_commit", json!({"commit":head,"path":path})).await;
            assert_eq!(file["next_offset"], 11999);
            let end = read(
                &st,
                token,
                "github_file_at_commit",
                json!({"commit":head,"path":path,"offset":11999}),
            )
            .await;
            assert_eq!(end["content"], "é");
            assert_eq!(end["truncated"], false);
            let calls = fs::read_to_string(&log).unwrap();
            assert!(calls.contains(&format!("repos/X/H/compare/{base}...{head}?per_page=1&page=1|")));
            assert!(calls.contains(&format!("repos/X/H/contents/src/a%20b.rs?ref={head}|")));
            assert!(calls.lines().all(|s| s.ends_with("|--hostname|github.com|--method|GET")));
        }
        let stale = json!({"id":target.id,"passed":true,"summary":"tested","reviewed_sha":first});
        assert!(call(&st, token, "record_review", stale, true).await.contains("branch changed"));
        let current = json!({"id":target.id,"passed":true,"summary":"tested","reviewed_sha":second});
        assert!(call(&st, token, "record_review", current, false).await.contains("cccccccc"));
        let before = fs::read(&log).unwrap();
        for (name, args) in [
            ("github_branch_head", json!({"branch":branch,"repo":"Y/Z"})),
            ("github_branch_head", json!({"branch":"--hostname"})),
            ("github_branch_head", json!({"branch":"../other"})),
            ("github_branch_head", json!({"branch":"x?ref=evil"})),
            ("github_compare", json!({"base":base,"head":"main"})),
            ("github_compare", json!({"base":base,"head":second,"page":0})),
            ("github_compare", json!({"base":base,"head":second,"method":"POST"})),
            ("github_file_at_commit", json!({"path":path,"commit":"HEAD"})),
            ("github_issue_update", json!({"number":1,"title":"change"})),
            ("open_pr", json!({"id":target.id,"title":"write"})),
        ] {
            call(&st, token, name, args, true).await;
        }
        for invalid in [
            "../a",
            "/etc/passwd",
            "%2e%2e/a",
            "a?ref=x",
            "https://evil",
            "a\\b",
            "a\n",
            "{owner}",
        ] {
            call(&st, token, "github_file_at_commit", json!({"commit":second,"path":invalid}), true).await;
        }
        st.settings.write().unwrap().github_enabled = false;
        call(&st, token, "github_branch_head", json!({"branch":branch}), true).await;
        call(&st, token, "github_compare", json!({"base":base,"head":second}), true).await;
        call(&st, token, "github_file_at_commit", json!({"commit":second,"path":path}), true).await;
        st.settings.write().unwrap().github_enabled = true;
        st.grants.revoke_thread(&reviewer.id);
        assert_eq!(rpc(&st, token, "tools/list", json!({})).await["error"]["code"], -32001);
        assert_eq!(fs::read(&log).unwrap(), before);
        assert!(st.store.decisions(&p.id).unwrap().is_empty());
    }
}
