//! End to end: a coordinator (fake CLI) uses Council's tools through the real `council mcp` helper
//! and the app's Unix socket; it spawns a fake Claude worker and a fake Codex worker, messages one,
//! asks the user something, creates an artifact; we check statuses, the cap queue and the notes the
//! coordinator receives.

use council_lib::backends::BackendKind;
use council_lib::chats::Sink;
use council_lib::paths::Paths;
use council_lib::projects;
use council_lib::settings::Settings;
use council_lib::state::AppState;
use council_lib::store::{ProjectInput, Store};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn fake(name: &str) -> String {
    format!("{}/tests/fakes/{name}", env!("CARGO_MANIFEST_DIR"))
}

struct Helper {
    _child: Child,
    stdin: ChildStdin,
    out: BufReader<ChildStdout>,
    next: u64,
}

impl Helper {
    fn start(env: &[(String, String)]) -> Self {
        let mut c = Command::new(env!("CARGO_BIN_EXE_council"));
        c.arg("mcp").stdin(Stdio::piped()).stdout(Stdio::piped());
        for (k, v) in env {
            c.env(k, v);
        }
        let mut child = c.spawn().unwrap();
        let stdin = child.stdin.take().unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        Helper { _child: child, stdin, out, next: 0 }
    }
    fn call(&mut self, method: &str, params: Value) -> Value {
        self.next += 1;
        writeln!(self.stdin, "{}", json!({"jsonrpc": "2.0", "id": self.next, "method": method, "params": params})).unwrap();
        let mut line = String::new();
        self.out.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }
    fn tool(&mut self, name: &str, args: Value) -> (bool, String) {
        let r = self.call("tools/call", json!({"name": name, "arguments": args}));
        let res = &r["result"];
        let text = res["content"][0]["text"].as_str().unwrap_or("");
        // Council puts notes that arrived meanwhile ahead of a coordinator's tool result.
        let text = match text.split_once("\n\n[Tool result]\n") {
            Some((notes, result)) if notes.starts_with("[Council] Updates that arrived") => result,
            _ => text,
        };
        (res["isError"].as_bool().unwrap_or(true), text.to_string())
    }
}

async fn wait_for(st: &AppState, id: &str, want: &[&str]) -> String {
    for _ in 0..300 {
        let s = st.store.thread(id).unwrap().status;
        // A worker's status changes just before its request is saved, so wait for the request too.
        let asked = || st.store.items(id, None).unwrap().iter().any(|i| i.kind == "approval" && i.status.as_deref() == Some("open"));
        if want.contains(&s.as_str()) && (s != "waiting_for_you" || asked()) {
            return s;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{id} never reached {want:?} (now {})", st.store.thread(id).unwrap().status);
}

/// Ends the worker's own process. When it exits (or retires while idle) Council revokes every token of
/// that worker, which would otherwise hit the one a test issues for itself at a random moment.
async fn end_process(st: &Arc<AppState>, id: &str) {
    projects::stop(st, id).await.ok(); // fails when it already retired
    for _ in 0..200 {
        if !projects::is_running(st, id).await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{id} never stopped");
}

async fn approve_all(st: &AppState, id: &str) {
    for i in st.store.items(id, None).unwrap() {
        if i.kind == "approval" && i.status.as_deref() == Some("open") {
            projects::answer(st, id, &i.id, true, false).await.unwrap();
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn coordinator_runs_workers_through_mcp() {
    let t = tempfile::tempdir().unwrap();
    let p = Paths::under(t.path());
    p.ensure().unwrap();
    let mut s = Settings::default();
    s.claude_path = fake("fake_claude_worker.sh");
    s.codex_path = fake("fake_codex_appserver.py");
    s.max_workers = 1;
    s.notifications = false;
    let store = Store::open(&t.path().join("council.db")).unwrap();
    let claude = store.add_account(BackendKind::Claude, "Claude", None).unwrap();
    let coord_acct = store.add_account(BackendKind::Claude, "Claude coordinator", Some(t.path())).unwrap();
    store.add_account(BackendKind::Codex, "ChatGPT", None).unwrap();
    let mut state = AppState::new(p, store, s);
    state.mcp_helper = Some(env!("CARGO_BIN_EXE_council").into());
    let st = Arc::new(state);
    let events: Arc<Mutex<Vec<(String, Value)>>> = Default::default();
    let e2 = events.clone();
    let sink: Sink = Arc::new(move |n: &str, v| e2.lock().unwrap().push((n.to_string(), v)));
    let _ = st.sink_cell.set(sink.clone());
    council_lib::mcp::serve(st.clone()).unwrap();
    projects::start_supervisor(st.clone());

    // A repo for the workers.
    let repo = t.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    for a in [&["init", "-q", "-b", "main"][..], &["config", "user.email", "t@example.com"], &["config", "user.name", "t"]] {
        projects::git::git(&repo, a).unwrap();
    }
    std::fs::write(repo.join("a.txt"), "a\n").unwrap();
    projects::git::git(&repo, &["add", "."]).unwrap();
    projects::git::git(&repo, &["commit", "-qm", "init"]).unwrap();
    let project = projects::create_project(
        &st,
        ProjectInput {
            name: "Demo".into(),
            short: "dm".into(),
            instructions: "Be brief.".into(),
            repo_path: Some(repo.to_string_lossy().into()),
            base_branch: None,
            github_repo: None,
            coordinator_backend: Some("claude".into()),
            coordinator_account_id: Some(coord_acct.id.clone()),
            default_worker_accounts: vec![claude.id.clone()],
            worker_tools: Default::default(),
            coordinator_prompt: String::new(), coordinator_rules: String::new(),
            reviewer_account_id: None,
            both_reply: false,
            board: None,
        },
    )
    .unwrap();
    // The coordinator account uses the coordinator fake.
    {
        let mut s = st.settings.write().unwrap();
        s.claude_path = fake("fake_claude_coordinator.sh");
    }

    // The user talks in the project chat: the coordinator starts and answers.
    projects::coordinator::chat_send(st.clone(), sink.clone(), &project.id, "Please build the thing").await.unwrap();
    let coord = st.store.seat_thread(&project.id, "coordinator").unwrap().unwrap();
    wait_for(&st, &coord.id, &["idle"]).await;
    assert!(st.store.items(&coord.id, None).unwrap().iter().any(|i| i.kind == "assistant" && i.text == "Noted."));
    {
        let mut s = st.settings.write().unwrap();
        s.claude_path = fake("fake_claude_worker.sh");
    }

    // The coordinator's tools, through the real helper binary and socket.
    let spec = projects::worker_spec(&st, &st.store.thread(&coord.id).unwrap()).await.unwrap();
    // Main defers grants until registration. A preview must not mint one.
    assert!(spec.mcp.is_none());
    let launch = council_lib::mcp::launch_for(&st, council_lib::mcp::Owner::Coordinator, &project.id, &coord.id).unwrap();
    assert_eq!(launch.args, ["mcp"]);
    let mut h = Helper::start(&launch.env);
    let init = h.call("initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "0"}}));
    assert_eq!(init["result"]["serverInfo"]["name"], "council");
    let tools = h.call("tools/list", json!({}));
    let names: Vec<&str> = tools["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert!(names.contains(&"spawn_worker") && names.contains(&"ask_user"));

    let (err, out) = h.tool("spawn_worker", json!({"title": "Fix login", "task": "Fix it", "backend": "claude"}));
    assert!(!err, "{out}");
    let w1: Value = serde_json::from_str(&out).unwrap();
    let (err, out) = h.tool("spawn_worker", json!({"title": "Write docs", "task": "Docs", "backend": "codex", "issue": 42}));
    assert!(!err, "{out}");
    let w2: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(w2["status"], "queued", "cap of 1: the second worker waits");
    assert_eq!(w2["branch"], "codex/dm-42-write-docs", "issue number in the branch");
    let w1id = w1["id"].as_str().unwrap().to_string();
    let w2id = w2["id"].as_str().unwrap().to_string();

    // Worker 1 asks for approval → the coordinator is told it's waiting for the user.
    wait_for(&st, &w1id, &["waiting_for_you"]).await;
    approve_all(&st, &w1id).await;
    wait_for(&st, &w1id, &["idle"]).await;
    // When worker 1 stops running, the queued worker starts.
    wait_for(&st, &w2id, &["starting", "working", "waiting_for_you"]).await;

    // message_worker by number, read_worker, list_workers.
    let (err, out) = h.tool("message_worker", json!({"id": "1", "text": "One more thing"}));
    assert!(!err, "{out}");
    assert!(st.store.items(&w1id, None).unwrap().iter().any(|i| i.kind == "user" && i.label == "Coordinator" && i.text == "One more thing"));
    wait_for(&st, &w1id, &["waiting_for_you"]).await;
    approve_all(&st, &w1id).await;
    let (_, out) = h.tool("read_worker", json!({"id": w1id}));
    assert!(out.contains("Finished: allowed."), "{out}");
    let (_, out) = h.tool("list_workers", json!({}));
    assert!(out.contains("Fix login") && out.contains("Write docs"));

    // Worker 2 (Codex) finishes too.
    wait_for(&st, &w2id, &["waiting_for_you"]).await;
    approve_all(&st, &w2id).await;
    wait_for(&st, &w2id, &["idle"]).await;
    wait_for(&st, &w1id, &["idle"]).await;

    // approve_worker_request: refused while the project setting is off, then allowed for routine requests.
    let open_req = |st: &AppState, id: &str| st.store.items(id, None).unwrap().into_iter().find(|i| i.kind == "approval" && i.status.as_deref() == Some("open")).map(|i| i.id);
    let (err, _) = h.tool("message_worker", json!({"id": "1", "text": "Again"}));
    assert!(!err);
    wait_for(&st, &w1id, &["waiting_for_you"]).await;
    let req = open_req(&st, &w1id).expect("an open request");
    let (err, out) = h.tool("approve_worker_request", json!({"id": "1", "request": req, "allow": true}));
    assert!(err && out.contains("doesn't let the coordinator"), "{out}");
    let mut input = projects::project_input(&st.store.project(&project.id).unwrap());
    input.worker_tools.coordinator_approves = true;
    st.store.update_project(&project.id, &input).unwrap();
    let (err, out) = h.tool("approve_worker_request", json!({"id": "1", "request": req, "allow": true, "reason": "Part of its task"}));
    assert!(!err, "{out}");
    wait_for(&st, &w1id, &["idle"]).await;
    let items = st.store.items(&w1id, None).unwrap();
    assert!(items.iter().any(|i| i.id == req && i.status.as_deref() == Some("approved")), "answered");
    assert!(items.iter().any(|i| i.text == "The coordinator allowed `touch x`: Part of its task"));
    let (err, out) = h.tool("approve_worker_request", json!({"id": "1", "request": req, "allow": true}));
    assert!(err && out.contains("already answered"), "{out}");
    // A request that isn't routine stays with the user.
    let push = st.store.add_item(&w1id, "approval", "Bash", "git push", Some(&json!({"tool": "Bash", "input": {"command": "git push origin main"}})), Some("open"), Some("req-x")).unwrap();
    let (err, out) = h.tool("approve_worker_request", json!({"id": "1", "request": push.id, "allow": true}));
    assert!(err && out.contains("isn't routine"), "{out}");
    st.store.update_item(&push.id, None, None, Some("denied")).unwrap();

    // Reviews gate open_pr.
    let (err, out) = h.tool("open_pr", json!({"id": "1"}));
    assert!(err && out.contains("No review yet"), "{out}");
    let (err, out) = h.tool("record_review", json!({"id": "1", "passed": true, "summary": "x"}));
    assert!(err && out.contains("isn't available"), "the coordinator can't review: {out}");
    let rl = council_lib::mcp::launch_for(&st, council_lib::mcp::Owner::Reviewer, &project.id, &coord.id).unwrap();
    let mut rv = Helper::start(&rl.env);
    rv.call("initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "0"}}));
    let reviewed = projects::current_head(&st, &st.store.thread(&w1id).unwrap()).await.unwrap();
    // Work with one owner needs findings it can act on. A bare failure is refused, and says why.
    let (err, out) = rv.tool("record_review", json!({"id": "1", "expected_sha": reviewed, "passed": false, "summary": "Missing tests for the login path."}));
    assert!(err && out.contains("at least one finding"), "{out}");
    let (err, out) = rv.tool("record_review", json!({"id": "1", "expected_sha": reviewed, "passed": false, "summary": "Missing tests for the login path.",
        "findings": [{"problem": "The login path has no tests", "steps": "Run the tests", "acceptance": "A test logs in", "evidence": "No test mentions login"}]}));
    assert!(!err, "{out}");
    let (err, out) = h.tool("open_pr", json!({"id": "1"}));
    assert!(err && out.contains("latest review failed") && out.contains("Missing tests"), "{out}");
    // A pass has to say what became of each open finding.
    let (err, out) = rv.tool("record_review", json!({"id": "1", "expected_sha": reviewed, "passed": true, "summary": "Looks good; tests pass."}));
    assert!(err && out.contains("F1"), "{out}");
    let (err, out) = rv.tool("record_review", json!({"id": "1", "expected_sha": reviewed, "passed": true, "summary": "Looks good; tests pass.", "resolved": ["F1"]}));
    assert!(err && out.contains("what was checked"), "{out}");
    let checked = json!([{"requirement": "The login path works", "how": "Ran the tests", "evidence": "3 passed"}]);
    let (err, out) = rv.tool("record_review", json!({"id": "1", "expected_sha": reviewed, "passed": true, "summary": "Looks good; tests pass.", "resolved": ["F1"], "checked": checked}));
    assert!(!err, "{out}");
    let rev = st.store.items(&w1id, None).unwrap().into_iter().rev().find(|i| i.kind == "review").unwrap();
    assert_eq!((rev.status.as_deref(), rev.label.as_str()), (Some("passed"), "Reviewer"));
    st.settings.write().unwrap().github_confirm_writes = false;
    let (err, out) = h.tool("open_pr", json!({"id": "1"}));
    assert!(err && out.contains("GitHub repo"), "past the review gate, stopped only by the missing repo: {out}");
    // A new commit after the review needs a new review.
    let wt = std::path::PathBuf::from(st.store.thread(&w1id).unwrap().worktree_path.unwrap());
    std::fs::write(wt.join("b.txt"), "b\n").unwrap();
    projects::git::git(&wt, &["add", "."]).unwrap();
    projects::git::git(&wt, &["commit", "-qm", "more"]).unwrap();
    let (err, out) = h.tool("open_pr", json!({"id": "1"}));
    assert!(err && out.contains("Review it again"), "{out}");
    // Graphical work also needs the user's visual sign-off of the current commit.
    let (err, out) = rv.tool("record_review", json!({"id": "1", "expected_sha": reviewed, "passed": true, "summary": "Stale"}));
    assert!(err && out.contains("branch moved"), "{out}");
    let current = projects::current_head(&st, &st.store.thread(&w1id).unwrap()).await.unwrap();
    let (err, out) = rv.tool("record_review", json!({"id": "1", "expected_sha": current, "passed": true, "summary": "Re-reviewed.", "checked": checked}));
    assert!(!err, "{out}");
    st.store.set_thread_visual(&w1id, true).unwrap();
    let (err, out) = h.tool("open_pr", json!({"id": "1"}));
    assert!(err && out.contains("hasn't signed off"), "{out}");
    let home = st.paths.home.clone();
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(home.join("bridge.png"), b"\x89PNG\r\n\x1a\nfake").unwrap();
    let (err, out) = h.tool("share_media", json!({"id": "1", "path": home.join("bridge.png"), "kind": "final", "caption": "Bridge, final"}));
    assert!(!err, "{out}");
    let vid = serde_json::from_str::<Value>(&out).unwrap()["visual"].as_str().unwrap().to_string();
    assert!(st.store.items(&w1id, None).unwrap().iter().any(|i| i.kind == "image" && i.data.as_ref().unwrap()["visual"] == vid.as_str()));
    // The user reads the project chat, so the coordinator's share shows there too, naming the worker.
    let in_chat = |id: &str| st.store.items(&coord.id, None).unwrap().into_iter().filter(|i| i.kind == "image" && i.data.as_ref().unwrap()["visual"] == id).collect::<Vec<_>>();
    assert_eq!(serde_json::from_str::<Value>(&out).unwrap()["shown_in_project_chat"], true);
    assert_eq!((in_chat(&vid).len(), in_chat(&vid)[0].data.as_ref().unwrap()["worker"].as_i64()), (1, Some(1)));
    // Media that is already shared can be shown again by its ID, without another copy.
    let before = st.store.visuals(&project.id, None).unwrap().len();
    let (err, out) = h.tool("share_media", json!({"path": vid, "kind": "final", "caption": "The bridge again"}));
    assert!(!err, "{out}");
    assert_eq!((in_chat(&vid).len(), in_chat(&vid)[1].text.as_str()), (2, "The bridge again"));
    assert_eq!(st.store.visuals(&project.id, None).unwrap().len(), before);
    // A before and after arrive as two paired files, and a bad pair shares neither.
    std::fs::write(home.join("old.png"), b"\x89PNG\r\n\x1a\nold").unwrap();
    let (err, out) = h.tool("share_media", json!({"id": "1", "path": home.join("bridge.png"), "before": home.join("old.png"), "kind": "progress", "caption": "Railing"}));
    assert!(!err, "{out}");
    let shared: Value = serde_json::from_str(&out).unwrap();
    let (after, old) = (shared["visual"].as_str().unwrap(), shared["before"].as_str().unwrap());
    assert_eq!(st.store.visual(after).unwrap().before_id.as_deref(), Some(old));
    assert_eq!(st.store.visual(old).unwrap().caption, "Before: Railing");
    assert_eq!((in_chat(after)[0].data.as_ref().unwrap()["before"].as_str(), in_chat(old).len()), (Some(old), 0));
    std::fs::write(home.join("old.webm"), b"\x1a\x45\xdf\xa3\x9f\x42\x86\x81\x01\x42\x82\x84webm").unwrap();
    let count = st.store.visuals(&project.id, None).unwrap().len();
    for before in [home.join("missing.png"), home.join("old.webm")] {
        let (err, _) = h.tool("share_media", json!({"path": home.join("bridge.png"), "before": before, "kind": "progress", "caption": "x"}));
        assert!(err);
    }
    let (err, _) = h.tool("share_media", json!({"path": home.join("missing.png"), "before": home.join("old.png"), "kind": "progress", "caption": "x"}));
    assert!(err);
    assert_eq!(st.store.visuals(&project.id, None).unwrap().len(), count);
    // Media already in Council takes a before as well, and a bad one changes nothing.
    for before in [home.join("missing.png"), home.join("old.webm")] {
        let (err, _) = h.tool("share_media", json!({"path": vid, "before": before, "kind": "final", "caption": "x"}));
        assert!(err);
    }
    assert_eq!((st.store.visuals(&project.id, None).unwrap().len(), st.store.visual(&vid).unwrap().before_id, in_chat(&vid).len()), (count, None, 2));
    let (err, out) = h.tool("share_media", json!({"path": vid, "before": old, "kind": "final", "caption": "Bridge, compared"}));
    assert!(!err && serde_json::from_str::<Value>(&out).unwrap()["before"] == old, "{out}");
    assert_eq!(st.store.visual(&vid).unwrap().before_id.as_deref(), Some(old));
    assert_eq!(in_chat(&vid)[2].data.as_ref().unwrap()["before"], old);
    council_lib::visuals::remove(&st, old).unwrap();
    assert_eq!(st.store.visual(&vid).unwrap().before_id, None);
    assert_eq!(st.store.visual(after).unwrap().before_id, None);
    // A question only takes media of this project, and asks nothing otherwise.
    let (err, out) = h.tool("ask_user", json!({"question": "This one?", "images": ["nope"]}));
    assert!(err && out.contains("Nothing was asked"), "{out}");
    let (err, out) = h.tool("share_media", json!({"path": "/etc/hostname", "kind": "final", "caption": "x"}));
    assert!(err && out.contains("home folder"), "{out}");
    let current = projects::current_head(&st, &st.store.thread(&w1id).unwrap()).await.unwrap();
    // The user asks for changes, then approves.
    let coord_thread = st.store.seat_thread(&project.id, "coordinator").unwrap().unwrap();
    let d = st.store.request_signoff(&project.id, &coord_thread.id, "Coordinator", "Approve the bridge?", &[vid.clone()], &w1id, &current).unwrap();
    projects::coordinator::answer_decision(st.clone(), sink.clone(), &d.id, "More cracks on the arches").await.unwrap();
    assert_eq!(st.store.visual(&vid).unwrap().status, "changes");
    let (err, out) = h.tool("open_pr", json!({"id": "1"}));
    assert!(err && out.contains("asked for changes") && out.contains("More cracks"), "{out}");
    let d = st.store.request_signoff(&project.id, &coord_thread.id, "Coordinator", "Approve the bridge now?", &[vid.clone()], &w1id, &current).unwrap();
    projects::coordinator::answer_decision(st.clone(), sink.clone(), &d.id, "Approve").await.unwrap();
    assert_eq!(st.store.visual(&vid).unwrap().status, "approved");
    let (err, out) = h.tool("open_pr", json!({"id": "1"}));
    assert!(err && out.contains("GitHub repo"), "review and sign-off both pass: {out}");
    st.store.set_thread_visual(&w1id, false).unwrap();
    // A worker may only open its own PR; it can't review itself.
    let w2spec = projects::worker_spec(&st, &st.store.thread(&w2id).unwrap()).await.unwrap();
    assert!(w2spec.mcp.is_none());
    end_process(&st, &w2id).await;
    let tools = council_lib::mcp::launch_for(&st, council_lib::mcp::Owner::Worker, &project.id, &w2id).unwrap();
    let mut wk = Helper::start(&tools.env);
    wk.call("initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "0"}}));
    let (err, out) = wk.tool("open_pr", json!({"id": "1"}));
    assert!(err && out.contains("only open their own"), "{out}");
    let (err, out) = wk.tool("open_pr", json!({}));
    assert!(err && out.contains("No review yet"), "{out}");
    let (err, out) = wk.tool("record_review", json!({"id": "2", "passed": true, "summary": "me"}));
    assert!(err && out.contains("own branch"), "{out}");
    let (err, out) = wk.tool("record_review", json!({"id": "1", "passed": true, "summary": "x"}));
    assert!(err && out.contains("Only read-only workers"), "{out}");
    let (err, out) = wk.tool("request_visual_signoff", json!({"id": "1", "question": "ok?"}));
    assert!(err && out.contains("only ask about their own"), "{out}");
    st.settings.write().unwrap().github_confirm_writes = true;

    // Setup tools: read, then propose changes that only apply after the user allows them.
    let (err, out) = h.tool("council_setup", json!({}));
    assert!(!err && out.contains("looks_missing") && out.contains("No second seat"), "{out}");
    let answer_when_asked = |st: Arc<AppState>, sink: Sink, needle: &'static str, reply: &'static str| async move {
        for _ in 0..200 {
            if let Some(d) = st.store.open_decisions().unwrap().into_iter().find(|d| d.question.contains(needle)) {
                projects::coordinator::answer_decision(st.clone(), sink.clone(), &d.id, reply).await.unwrap();
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("no card for {needle}");
    };
    let env = launch.env.clone();
    let th = std::thread::spawn(move || {
        let mut h2 = Helper::start(&env);
        h2.call("initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "0"}}));
        h2.tool("change_settings", json!({"add_allowed_sites": ["tripo3d.ai"], "add_allowed_commands": ["tools/art/tripo/fetch.sh"]}))
    });
    answer_when_asked(st.clone(), sink.clone(), "Allowed websites: add tripo3d.ai", "Allow").await;
    let (err, out) = th.join().unwrap();
    assert!(!err, "{out}");
    assert!(st.settings().allowed_sites.contains(&"tripo3d.ai".to_string()) && st.settings().command_allowlist.contains(&"tools/art/tripo/fetch.sh".to_string()));
    let env = launch.env.clone();
    let th = std::thread::spawn(move || {
        let mut h2 = Helper::start(&env);
        h2.call("initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "0"}}));
        h2.tool("change_project", json!({"second_seat": "ChatGPT", "repo_settings": true}))
    });
    answer_when_asked(st.clone(), sink.clone(), "Second seat: none → ChatGPT", "Deny").await;
    let (err, out) = th.join().unwrap();
    assert!(err && out.contains("declined"), "{out}");
    assert!(st.store.project(&project.id).unwrap().reviewer_account_id.is_none(), "declined: unchanged");
    let (err, out) = h.tool("change_settings", json!({"add_allowed_commands": ["git push"]}));
    assert!(err && out.contains("always need approval"), "{out}");

    // Artifacts.
    let (err, out) = h.tool("create_artifact", json!({"title": "Plan", "kind": "md", "content": "# Plan"}));
    assert!(!err, "{out}");
    let aid = serde_json::from_str::<Value>(&out).unwrap()["id"].as_str().unwrap().to_string();
    let (err, _) = h.tool("update_artifact", json!({"id": aid, "content": "# Plan v2"}));
    assert!(!err);
    let (_, out) = h.tool("read_artifact", json!({"id": aid}));
    assert_eq!(out, "# Plan v2");
    assert_eq!(st.artifacts().list(Some(&project.id)).unwrap()[0].author_label, "Coordinator");

    // ask_user blocks until the user answers.
    let (tx, rx) = std::sync::mpsc::channel();
    let env = launch.env.clone();
    let asked = vid.clone();
    std::thread::spawn(move || {
        let mut h2 = Helper::start(&env);
        h2.call("initialize", json!({}));
        tx.send(h2.tool("ask_user", json!({"question": "Tabs or spaces?", "options": ["Tabs", "Spaces"], "recommended": 1, "images": [asked]}))).unwrap();
    });
    let d = loop {
        if let Some(d) = st.store.decisions(&project.id).unwrap().into_iter().find(|d| d.answer.is_none()) {
            break d;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(d.options, ["Tabs", "Spaces"]);
    assert_eq!((d.images.clone(), d.signoff_for.clone()), (vec![vid.clone()], None));
    // The question is saved just before the status changes.
    for _ in 0..200 {
        if st.store.thread(&coord.id).unwrap().status == "waiting_for_you" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(st.store.thread(&coord.id).unwrap().status, "waiting_for_you");
    projects::coordinator::answer_decision(st.clone(), sink.clone(), &d.id, "Spaces").await.unwrap();
    let (err, out) = tokio::task::spawn_blocking(move || rx.recv_timeout(Duration::from_secs(10)).unwrap()).await.unwrap();
    assert!(!err && out.contains("Spaces"), "{out}");

    // The coordinator got notes about its workers (delivered while it was idle).
    tokio::time::sleep(Duration::from_millis(500)).await;
    let notes: Vec<String> = st.store.items(&coord.id, None).unwrap().into_iter().filter(|i| i.kind == "note").map(|i| i.text).collect();
    assert!(notes.iter().any(|n| n.contains("Thread 1 \"Fix login\" is waiting for the user")), "{notes:?}");
    // Quiet coordination (T299): a finished turn is a pointer to read_worker, not the worker's text.
    assert!(notes.iter().any(|n| n.contains("Thread 1 finished a turn")), "{notes:?}");
    assert!(notes.iter().any(|n| n.contains("Thread 2 finished a turn")), "{notes:?}");

    // Security: unknown token, and a worker's token can't spawn workers.
    let mut bad = Helper::start(&[("COUNCIL_SOCKET".into(), launch.env[0].1.clone()), ("COUNCIL_TOKEN".into(), "nope".into())]);
    let r = bad.call("tools/list", json!({}));
    assert_eq!(r["error"]["code"], -32001);
    let wspec = projects::worker_spec(&st, &st.store.thread(&w1id).unwrap()).await.unwrap();
    assert!(wspec.mcp.is_none());
    end_process(&st, &w1id).await;
    let tools = council_lib::mcp::launch_for(&st, council_lib::mcp::Owner::Worker, &project.id, &w1id).unwrap();
    let mut wh = Helper::start(&tools.env);
    let (err, out) = wh.tool("spawn_worker", json!({"title": "x", "task": "y"}));
    assert!(err && out.contains("isn't available"), "{out}");
    let (err, _) = wh.tool("create_artifact", json!({"title": "W", "kind": "md", "content": "w"}));
    assert!(!err, "workers may create artifacts");
    let (err, out) = h.tool("read_worker", json!({"id": "99"}));
    assert!(err && out.contains("No worker"));

    for id in [&w1id, &w2id, &coord.id] {
        projects::stop(&st, id).await.ok();
    }
}

/// Real CLIs: a Claude coordinator (~/.claude-new) starts a Codex worker through Council's tools, the
/// worker commits, and the coordinator hears about it. `cargo test --test integration real -- --ignored --nocapture`
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore]
async fn real_coordinator() {
    let cache = dirs::cache_dir().unwrap();
    let t = tempfile::tempdir_in(&cache).unwrap();
    let mut p = Paths::under(t.path());
    p.home = dirs::home_dir().unwrap();
    p.ensure().unwrap();
    let store = Store::open(&t.path().join("council.db")).unwrap();
    store.seed_accounts(&p.home).unwrap();
    let mut s = Settings::default();
    s.notifications = false;
    let accounts = store.accounts().unwrap();
    let coord = accounts.iter().find(|a| a.kind == BackendKind::Claude && a.folder.is_some()).unwrap().clone();
    let codex = accounts.iter().find(|a| a.kind == BackendKind::Codex).unwrap().clone();
    let mut state = AppState::new(p, store, s);
    state.mcp_helper = Some(env!("CARGO_BIN_EXE_council").into());
    let st = Arc::new(state);
    let sink: Sink = Arc::new(|_, _| {});
    let _ = st.sink_cell.set(sink.clone());
    council_lib::mcp::serve(st.clone()).unwrap();
    projects::start_supervisor(st.clone());
    let repo = t.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    for a in [&["init", "-q", "-b", "main"][..], &["config", "user.email", "t@example.com"], &["config", "user.name", "t"]] {
        projects::git::git(&repo, a).unwrap();
    }
    std::fs::write(repo.join("README.md"), "# demo\n").unwrap();
    projects::git::git(&repo, &["add", "."]).unwrap();
    projects::git::git(&repo, &["commit", "-qm", "init"]).unwrap();
    let project = projects::create_project(&st, ProjectInput { name: "Real".into(), short: "rl".into(), instructions: "Keep everything tiny.".into(), repo_path: Some(repo.to_string_lossy().into()), base_branch: None, github_repo: None, coordinator_backend: Some("claude".into()), coordinator_account_id: Some(coord.id.clone()), default_worker_accounts: vec![codex.id.clone()], worker_tools: Default::default(), coordinator_prompt: String::new(), coordinator_rules: String::new(), reviewer_account_id: None, both_reply: false, board: None }).unwrap();

    projects::coordinator::chat_send(st.clone(), sink.clone(), &project.id, "Start exactly one codex worker with spawn_worker: it should create hello.txt containing hi and commit it. Then reply in one line. When you get a note that it finished, reply in one line confirming.").await.unwrap();
    let c = st.store.seat_thread(&project.id, "coordinator").unwrap().unwrap();
    let mut worker: Option<String> = None;
    for _ in 0..1200 {
        if worker.is_none() {
            worker = st.store.threads(Some(&project.id)).unwrap().into_iter().find(|t| t.kind == "worker").map(|t| t.id);
        }
        if let Some(w) = &worker {
            for i in st.store.items(w, None).unwrap() {
                if i.kind == "approval" && i.status.as_deref() == Some("open") {
                    println!("APPROVE {}", i.text);
                    projects::answer(&st, w, &i.id, true, true).await.ok();
                }
            }
            let ws = st.store.thread(w).unwrap().status;
            let notes = st.store.items(&c.id, None).unwrap().iter().filter(|i| i.kind == "note").count();
            let cs = st.store.thread(&c.id).unwrap().status;
            if ws == "idle" && notes > 0 && cs == "idle" && st.store.items(&c.id, None).unwrap().iter().filter(|i| i.kind == "assistant").count() >= 2 {
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    println!("== coordinator ({})", st.store.thread(&c.id).unwrap().status);
    for i in st.store.items(&c.id, None).unwrap() {
        println!("  [{}] {}", i.kind, i.text.replace('\n', " ").chars().take(160).collect::<String>());
    }
    let w = worker.expect("the coordinator started a worker");
    let wt = st.store.thread(&w).unwrap();
    println!("== worker {} {} on {:?}", wt.backend, wt.status, wt.branch);
    println!("  log: {}", projects::git::git(std::path::Path::new(wt.worktree_path.as_deref().unwrap()), &["log", "--oneline", "-2"]).unwrap().replace('\n', " | "));
    assert_eq!(wt.backend, "codex");
    assert_eq!(wt.created_by, "coordinator");
    assert!(st.store.items(&c.id, None).unwrap().iter().any(|i| i.kind == "tool" && i.text.contains("spawn_worker")));
    assert!(st.store.items(&c.id, None).unwrap().iter().any(|i| i.kind == "note" && i.text.contains("finished")));
    for id in [&w, &c.id] {
        projects::stop(&st, id).await.ok();
    }
}
