use super::*;
use crate::{backends, github::fake_gh_tests, mcp};
use base64::Engine;
use serde_json::Value;
use std::fs;

async fn rpc(st: &Arc<AppState>, token: &str, method: &str, params: Value) -> Value {
    let request = json!({"token":token,"msg":{"id":1,"method":method,"params":params}});
    mcp::handle_line(st, &request.to_string()).await
}

async fn call(st: &Arc<AppState>, token: &str, name: &str, mut args: Value, error: bool) -> String {
    // A pass hands in a complete report, if the commit is one it can be made for.
    if let (true, None, Some(g), Some(sha)) = (name == "record_review" && !error, args.get("report"), st.grants.get(token), args["expected_sha"].as_str()) {
        let round = review_rounds::fixture::round(st, &g.thread_id, args["id"].as_str().unwrap(), sha).await.unwrap();
        args["report"] = review_rounds::fixture::report(&round.spec, "PASS", "tested");
    }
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
    let repo = dir.path().join("repo");
    fs::create_dir(&repo).unwrap();
    let branch = "topic/work";
    git::git(&repo, &["init", "-q", "-b", branch]).unwrap();
    git::git(&repo, &["remote", "add", "origin", "https://github.com/X/H.git"]).unwrap();
    let commit = |msg: &str| {
        git::git(
            &repo,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.com",
                "commit",
                "--allow-empty",
                "-qm",
                msg,
            ],
        )
        .unwrap();
        git::git(&repo, &["rev-parse", "HEAD"]).unwrap().trim().to_owned()
    };
    let first = commit("first");
    git::git(&repo, &["branch", "main"]).unwrap();
    let second = commit("second");
    let p = st
        .store
        .create_project(&ProjectInput {
            name: "P".into(),
            short: "p".into(),
            instructions: String::new(),
            repo_path: Some(repo.display().to_string()),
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
        .create_thread(&p.id, "Local", "work", "codex", "a", None, "edit_in_worktree", "user")
        .unwrap();
    // Exercise the same reservation and destination checks as publication.
    st.store.reserve_branch(&target.id, &p, branch, "main").unwrap();
    st.store
        .set_thread_worktree(&target.id, repo.to_str().unwrap(), Some(branch), Some("main"))
        .unwrap();
    let target = st.store.thread(&target.id).unwrap();
    let base = "a".repeat(40);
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
        let scratch = scratch_dir(&st, &p.id, &reviewer.id);
        fs::create_dir_all(&scratch).unwrap();
        st.store
            .set_thread_worktree(&reviewer.id, scratch.to_str().unwrap(), None, None)
            .unwrap();
        let reviewer = st.store.thread(&reviewer.id).unwrap();
        let mut spec = worker_spec(&st, &reviewer).await.unwrap();
        let brief = spec.system_append.as_ref().unwrap();
        assert!(!brief.contains("Commit your work") && !brief.contains("Edit files"));
        for tool in ["github_branch_head", "github_compare", "github_file_at_commit", "expected_sha"] {
            assert!(brief.contains(tool));
            assert!(coordinator::prompt(&st, &p, "coordinator").contains(tool));
        }
        assert!(!coordinator::prompt(&st, &p, "coordinator").contains("git fetch origin"));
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
        let schema = &list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == "record_review")
            .unwrap()["inputSchema"];
        assert!(schema["required"].as_array().unwrap().iter().any(|s| s == "expected_sha"));
        assert_eq!(schema["properties"]["expected_sha"]["pattern"], "^[a-f0-9]{40}$");
        for name in ["github_branch_head", "github_compare", "github_file_at_commit"] {
            assert!(list["result"]["tools"].as_array().unwrap().iter().any(|t| t["name"] == name));
        }
        // A branch that isn't pushed yet is an answer, not a failed call.
        let missing = read(&st, token, "github_branch_head", json!({"branch":"not/pushed"})).await;
        assert_eq!(missing["exists"], false, "{missing}");
        assert!(missing["sha"].is_null());
        for head in [&first, &second] {
            fs::write(log.with_extension("log.head"), head).unwrap();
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
        let count = || {
            st.store
                .items(&target.id, None)
                .unwrap()
                .iter()
                .filter(|i| i.kind == "review")
                .count()
        };
        let previous = count();
        let mut verdict = json!({"id":target.id,"passed":true,"summary":"tested","commit":second});
        assert!(call(&st, token, "record_review", verdict.clone(), true)
            .await
            .contains("expected_sha"));
        verdict["expected_sha"] = json!(first);
        assert!(call(&st, token, "record_review", verdict.clone(), true)
            .await
            .contains("branch moved"));
        assert_eq!(count(), previous);
        verdict["expected_sha"] = json!(second);
        verdict["commit"] = json!(first);
        call(&st, token, "record_review", verdict, false).await;
        let data = st
            .store
            .items(&target.id, None)
            .unwrap()
            .into_iter()
            .rev()
            .find(|i| i.kind == "review")
            .unwrap()
            .data
            .unwrap();
        assert_eq!(data["commit"], second);
        assert_eq!(data["expected_sha"], second);
        assert_eq!(review_gate(&st, &target).await.unwrap().commit, second);
        st.store
            .add_item(
                &target.id,
                "review",
                "old",
                "legacy",
                Some(&json!({"passed":true,"commit":second,"branch":branch})),
                Some("passed"),
                None,
            )
            .unwrap();
        assert!(review_gate(&st, &target).await.is_err());
        fs::write(log.with_extension("log.head"), "a".repeat(39)).unwrap();
        call(&st, token, "github_branch_head", json!({"branch":branch}), true).await;
        let before = fs::read(&log).unwrap();
        for invalid in ["../other", "a?b", "bad.lock", ".hidden", "x//y", "a%2fb", "refs/x#frag", "x\\y"] {
            assert!(crate::github::branch_head(&st, "X/H", invalid).await.is_err());
        }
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

fn review_fixture(facts: Value) -> (tempfile::TempDir, Arc<AppState>, Sink, Thread, mcp::Grant) {
    let (dir, st, sink, _, project) = super::tests::setup(true);
    {
        let mut settings = st.settings.write().unwrap();
        settings.notifications = false;
        settings.github_enabled = false;
    }
    let mut input = project_input(&project);
    input.github_repo = Some("org/demo".into());
    let project = update_project(&st, &project.id, input).unwrap();
    let repo = dir.path().join("repo");
    let wt = dir.path().join("worker");
    let branch = "codex/art";
    git::git(&repo, &["remote", "add", "origin", "https://github.com/org/demo.git"]).unwrap();
    git::add_worktree(&repo, &wt, branch, "main").unwrap();
    let accounts = st.store.accounts().unwrap();
    let author = accounts.iter().find(|a| a.kind == BackendKind::Codex).unwrap();
    let reviewer = accounts.iter().find(|a| a.kind == BackendKind::Claude).unwrap();
    let t = st
        .store
        .create_configured_thread(
            &project.id, "Art", "Draw", "codex", &author.id, None, "edit_in_worktree",
            "user", "worker", &facts, &json!({}), false, false,
        )
        .unwrap();
    st.store.reserve_branch(&t.id, &project, branch, "main").unwrap();
    st.store
        .set_thread_worktree(&t.id, wt.to_str().unwrap(), Some(branch), Some("main"))
        .unwrap();
    let t = st.store.thread(&t.id).unwrap();
    let seat = st.store.create_thread_kind(
        &project.id, "Reviewer", "Review work", "claude", &reviewer.id,
        None, "read_only", "user", "reviewer",
    ).unwrap();
    let grant = mcp::Grant {
        owner: mcp::Owner::Reviewer,
        project_id: project.id,
        thread_id: seat.id,
    };
    (dir, st, sink, t, grant)
}

fn passing_review(t: &Thread, sha: &str) -> Value {
    json!({"id":t.id, "passed":true, "summary":"Checked", "expected_sha":sha})
}

#[tokio::test]
async fn missing_reviewer_cannot_record_a_verdict() {
    let (_dir, st, _, t, reviewer) = review_fixture(json!({}));
    let head = current_head(&st, &t).await.unwrap();
    // A still-valid MCP grant cannot substitute for a deleted reviewer.
    let token = st.grants.issue(reviewer.clone());
    st.store.delete_thread(&reviewer.thread_id).unwrap();
    let error = call(&st, &token, "record_review", passing_review(&t, &head), true).await;
    assert!(error.contains("no thread with id") && error.contains(reviewer.thread_id.as_str()), "{error}");
    assert!(!st.store.items(&t.id, None).unwrap().iter().any(|i| i.kind == "review"));
    let blocked = review_gate(&st, &t).await.err().expect("missing reviewer passed the gate");
    assert!(blocked.to_string().contains("No review yet"), "{blocked}");
}

#[tokio::test]
async fn critical_publication_requires_two_distinct_reviewers_on_the_current_sha() {
    let (dir, st, _, t, reviewer) = review_fixture(json!({"risk":"critical"}));
    let expect_insufficient_reviews = || async {
        let error = review_gate(&st, &t).await.err().expect("insufficient reviews accepted");
        assert!(error.to_string().contains("two independent"), "{error}");
    };
    let first = st.grants.issue(reviewer.clone());
    let seat = st.store.thread(&reviewer.thread_id).unwrap();
    let worker_token = |account: &str| {
        let worker = st.store.create_thread(
            &t.project_id, "Review", "Inspect", "claude", account, None, "read_only", "user",
        ).unwrap();
        st.grants.issue(mcp::Grant {
            owner: mcp::Owner::Worker,
            project_id: t.project_id.clone(),
            thread_id: worker.id,
        })
    };
    let same_account = worker_token(seat.account_id.as_deref().unwrap());
    let other = st.store.add_account(BackendKind::Claude, "Independent", Some(dir.path())).unwrap();
    let second = worker_token(&other.id);
    let old = current_head(&st, &t).await.unwrap();
    for token in [&first, &same_account] {
        call(&st, token, "record_review", passing_review(&t, &old), false).await;
    }
    expect_insufficient_reviews().await;
    call(&st, &second, "record_review", passing_review(&t, &old), false).await;
    assert_eq!(review_gate(&st, &t).await.unwrap().commit, old);

    let wt = Path::new(t.worktree_path.as_deref().unwrap());
    git::git(wt, &["commit", "--allow-empty", "-qm", "new revision"]).unwrap();
    let head = current_head(&st, &t).await.unwrap();
    assert_ne!(head, old);
    expect_insufficient_reviews().await;
    let before = st.store.items(&t.id, None).unwrap();
    let stale = call(&st, &first, "record_review", passing_review(&t, &old), true).await;
    assert!(stale.contains("branch moved"), "{stale}");
    assert_eq!(st.store.items(&t.id, None).unwrap(), before);
    call(&st, &first, "record_review", passing_review(&t, &head), false).await;
    expect_insufficient_reviews().await;
    call(&st, &second, "record_review", passing_review(&t, &head), false).await;
    assert_eq!(review_gate(&st, &t).await.unwrap().commit, head);

    // The latest pass is still valid, but its independent peer has disappeared.
    st.store.delete_thread(&reviewer.thread_id).unwrap();
    expect_insufficient_reviews().await;
}

#[tokio::test]
async fn persisted_owner_visual_signoff_gates_publication() {
    let (_dir, st, sink, t, reviewer) = review_fixture(json!({}));
    let reviewer_account = st.store.thread(&reviewer.thread_id).unwrap().account_id.unwrap();
    st.store.set_thread_visual(&t.id, true).unwrap();
    let t = st.store.thread(&t.id).unwrap();
    let wt = PathBuf::from(t.worktree_path.as_deref().unwrap());
    st.store
        .add_visual(crate::store::NewVisual {
            id: "preview",
            project_id: &t.project_id,
            thread_id: Some(&t.id),
            kind: "final",
            caption: "Final",
            file: "preview",
            mime: "image/png",
            by_label: "Worker",
            by_backend: "codex",
        })
        .unwrap();
    let worker = mcp::Grant {
        owner: mcp::Owner::Worker,
        project_id: t.project_id.clone(),
        thread_id: t.id.clone(),
    };
    let record = || async {
        let sha = current_head(&st, &t).await.unwrap();
        crate::projects::review_rounds::fixture::record(&st, &reviewer, &passing_review(&t, &sha)).await.unwrap();
    };
    let args = json!({"question":"Approve this final?", "images":["preview"]});
    let answer = |choice: &'static str, move_before_answer: bool| {
        let request = mcp::tools::call(&st, &worker, "request_visual_signoff", &args);
        let st = st.clone();
        let sink = sink.clone();
        let wt = &wt;
        async move {
            let owner = async {
                let card = st.store.open_decisions().unwrap().pop().unwrap();
                let head = git::git(wt, &["rev-parse", "HEAD"]).unwrap();
                assert_eq!(card.signoff_sha.as_deref(), Some(head.trim()));
                if move_before_answer {
                    git::git(wt, &["commit", "--allow-empty", "-qm", "moved while waiting"]).unwrap();
                }
                coordinator::answer_decision(st.clone(), sink, &card.id, choice).await.unwrap();
                st.store.decision(&card.id).unwrap()
            };
            let (reply, saved) = tokio::join!(biased; request, owner);
            assert!(reply.unwrap().contains(saved.answer.as_deref().unwrap()));
            saved
        }
    };
    record().await;
    assert!(review_gate(&st, &t).await.is_err());
    let approved = answer("Approve", false).await;
    assert_eq!(approved.answer.as_deref(), Some("Approve"));
    assert_eq!(st.store.visual("preview").unwrap().status, "approved");
    let approval = review_gate(&st, &t).await.unwrap();
    assert_eq!(approval.review.data.unwrap()["by_account"], reviewer_account);

    let rejected = answer("Request changes", false).await;
    assert_eq!(rejected.answer.as_deref(), Some("Request changes"));
    assert!(review_gate(&st, &t).await.is_err());

    answer("Approve", false).await;
    review_gate(&st, &t).await.unwrap();
    git::git(&wt, &["commit", "--allow-empty", "-qm", "after approval"]).unwrap();
    record().await; // Isolate the visual check from the code review.
    assert!(review_gate(&st, &t).await.is_err());
    let expired = answer("Approve", true).await;
    assert!(expired.answer.unwrap().contains("Expired"));
    record().await;
    assert!(review_gate(&st, &t).await.is_err());
    answer("Approve", false).await;
    review_gate(&st, &t).await.unwrap();
}
