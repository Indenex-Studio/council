//! The first autonomous-orchestration milestone, end to end with real worker processes (a fake
//! Claude CLI), real Git worktrees, the real MCP tools and the real queue:
//!
//! independent and dependent tasks; one implementation fails review, is sent back, corrected and
//! re-reviewed at its new commit; its dependent is released; Council restarts in the middle; and
//! everything finishes with no coordinator seat and no user action.
use super::*;
use crate::mcp::{Grant, Owner};
use serde_json::Value;
use std::time::{Duration, Instant};

pub(super) struct Host {
    pub st: Arc<AppState>,
    pub control: std::path::PathBuf,
}

pub(super) fn host(root: &Path, db: &Path, fake: &Path) -> Host {
    let store = crate::store::Store::open(db).unwrap();
    let paths = crate::paths::Paths::under(&root.join("data"));
    paths.ensure().unwrap();
    let settings = crate::settings::Settings {
        claude_path: fake.display().to_string(),
        codex_path: fake.display().to_string(),
        notifications: false,
        parking_auto: false,
        index_auto: false,
        autonomous_handoffs: true,
        // These follow the older way. `delivery_flow_tests` covers one owner per deliverable.
        single_owner: false,
        max_workers: 3,
        ..Default::default()
    };
    let st = Arc::new(AppState::new(paths, store, settings));
    start_supervisor(st.clone());
    Host { st, control: root.join("control") }
}

pub(super) async fn until<T>(what: &str, limit: Duration, mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + limit;
    loop {
        if let Some(v) = check() {
            return v;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Answer every reviewer whose turn is waiting: fail `fail_once` the first time, pass the rest.
async fn answer_reviews(h: &Host, failed: &mut Vec<String>, fail_once: &str, log: &mut Vec<(String, String, bool)>) -> usize {
    let mut answered = 0;
    for entry in std::fs::read_dir(&h.control).unwrap().flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let Some(pid) = name.strip_prefix("ready.") else { continue };
        let release = h.control.join(format!("release.{pid}"));
        if release.exists() {
            continue;
        }
        let text = std::fs::read_to_string(entry.path()).unwrap();
        let reviewer = h
            .st
            .store
            .threads(None)
            .unwrap()
            .into_iter()
            .find(|t| autopilot::is_reviewer(t) && text.contains(&t.task) && t.status == "working")
            .expect("a working reviewer for this turn");
        let target_id = autopilot::review_target(&h.st, &reviewer).expect("the reviewer's target");
        let target = h.st.store.thread(&target_id).unwrap();
        let sha = current_head(&h.st, &target).await.unwrap();
        assert!(text.contains(&sha), "the reviewer is bound to the exact head");
        let pass = !(target.title == fail_once && !failed.contains(&target.id));
        if !pass {
            failed.push(target.id.clone());
        }
        let grant = Grant { owner: Owner::Worker, project_id: target.project_id.clone(), thread_id: reviewer.id.clone() };
        let summary = if pass { "Checked the diff and the regression; looks right." } else { "Empty input panics in parse(); handle it and add a regression test." };
        crate::mcp::tools::call(&h.st, &grant, "record_review", &json!({"id": target.id, "expected_sha": sha, "passed": pass, "summary": summary}))
            .await
            .unwrap();
        log.push((target.title.clone(), sha, pass));
        std::fs::write(&release, "").unwrap();
        answered += 1;
    }
    answered
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn milestone_review_correction_release_and_restart() {
    let root = tempfile::tempdir().unwrap();
    let control = root.path().join("control");
    std::fs::create_dir_all(&control).unwrap();
    let fake = root.path().join("claude");
    std::fs::write(
        &fake,
        format!(
            "#!/bin/sh\nexec python3 -B {}/tests/fakes/fake_lifecycle_claude.py {} \"$@\"\n",
            env!("CARGO_MANIFEST_DIR"),
            control.display()
        ),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    let db = root.path().join("council.db");
    let h = host(root.path(), &db, &fake);

    let author = h.st.store.add_account(BackendKind::Claude, "author", Some(&root.path().join("acct-a"))).unwrap();
    let reviewer = h.st.store.add_account(BackendKind::Claude, "reviewer", Some(&root.path().join("acct-b"))).unwrap();
    let repo = root.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git::git(&repo, &["init", "-q", "-b", "main"]).unwrap();
    git::git(&repo, &["-c", "user.name=F", "-c", "user.email=f@example.invalid", "commit", "--allow-empty", "-qm", "base"]).unwrap();
    let project = h
        .st
        .store
        .create_project(&crate::store::ProjectInput {
            name: "Milestone".into(),
            short: "ms".into(),
            repo_path: Some(repo.display().to_string()),
            base_branch: Some("main".into()),
            ..Default::default()
        })
        .unwrap();
    assert!(h.st.store.seat_thread(&project.id, "coordinator").unwrap().is_none(), "no coordinator takes part");

    let grant = Grant { owner: Owner::Coordinator, project_id: project.id.clone(), thread_id: "planner".into() };
    let token = h.st.grants.issue(grant);
    let spawn = |args: Value| {
        let st = h.st.clone();
        let token = token.clone();
        async move {
            let line = json!({"token":token,"msg":{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"spawn_worker","arguments":args}}});
            let response = crate::mcp::handle_line(&st, &line.to_string()).await;
            assert_eq!(response["result"]["isError"], false, "{response}");
            serde_json::from_str::<Value>(response["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
        }
    };
    let started = Instant::now();
    let parser = spawn(json!({"title":"Parser","task":"Implement the parser.","account":author.id,"cloud":false,"device":"this"})).await;
    let docs = spawn(json!({"title":"Docs","task":"Write the docs.","account":author.id,"cloud":false,"device":"this"})).await;
    let cli = spawn(json!({"title":"CLI","task":"Wire the parser into the CLI.","account":author.id,"cloud":false,"device":"this","dependencies":[parser["id"]]})).await;
    let (parser, docs, cli) = (parser["id"].as_str().unwrap().to_string(), docs["id"].as_str().unwrap().to_string(), cli["id"].as_str().unwrap().to_string());
    assert_eq!(h.st.store.thread(&cli).unwrap().status, "queued", "the dependent waits for its prerequisite");

    // Phase 1: Parser fails its first review and is corrected; Docs passes; Parser's correction passes.
    let mut failed = vec![];
    let mut log = vec![];
    let mut parser_done_at = None;
    let mut cli_started_at = None;
    let st = h.st.clone();
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        answer_reviews(&h, &mut failed, "Parser", &mut log).await;
        let status = |id: &str| st.store.thread(id).unwrap().status;
        if status(&parser) == "done" && parser_done_at.is_none() {
            parser_done_at = Some(Instant::now());
        }
        if status(&cli) != "queued" && cli_started_at.is_none() {
            cli_started_at = Some(Instant::now());
        }
        if parser_done_at.is_some() && status(&docs) == "done" && cli_started_at.is_some() {
            break;
        }
        if Instant::now() >= deadline {
            let p = st.store.thread(&parser).unwrap();
            let log = p.worktree_path.as_deref().map(|w| git::git(Path::new(w), &["log", "--oneline", "-5"]).unwrap_or_default());
            panic!("phase 1 stalled: {:?}\nparser {:?} {:?} {:?}\nitems {:?}\nhistory {:?}", st.store.threads(Some(&project.id)).unwrap().iter().map(|t| (t.title.clone(), t.status.clone())).collect::<Vec<_>>(),
                p.worktree_path, p.branch, log,
                st.store.items(&parser, None).unwrap().iter().map(|i| (i.kind.clone(), i.text.chars().take(120).collect::<String>())).collect::<Vec<_>>(),
                autopilot::history(&st, &parser));
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let release_latency = cli_started_at.unwrap().saturating_duration_since(parser_done_at.unwrap());

    // Council "crashes": handoffs stop and every in-memory event is lost while CLI finishes its turn.
    // Stop the old process's status loop: its events now go nowhere, as after a crash.
    *h.st.status_tx.lock().unwrap() = None;
    until("CLI to finish its first turn", Duration::from_secs(20), || {
        (st.store.thread(&cli).unwrap().status == "idle").then_some(())
    })
    .await;
    let reviewers_before = st.store.threads(Some(&project.id)).unwrap().iter().filter(|t| autopilot::is_reviewer(t)).count();
    // Restart: a fresh process state on the same database, with no status events to replay.
    let h2 = host(root.path(), &db, &fake);
    let sink = h2.st.sink();
    heartbeat::tick(&h2.st, &sink, crate::store::now_ms(), false).await;
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        answer_reviews(&h2, &mut failed, "Parser", &mut log).await;
        if h2.st.store.thread(&cli).unwrap().status == "done" {
            break;
        }
        // A reconcile tick that repeats every step must not duplicate any of them.
        heartbeat::tick(&h2.st, &sink, crate::store::now_ms(), false).await;
        assert!(Instant::now() < deadline, "after restart: {:?}", h2.st.store.threads(Some(&project.id)).unwrap().iter().map(|t| (t.title.clone(), t.status.clone())).collect::<Vec<_>>());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // Everything finished with independent, exact-head reviews, and nothing ran twice.
    let threads = h2.st.store.threads(Some(&project.id)).unwrap();
    let reviewers: Vec<&Thread> = threads.iter().filter(|t| autopilot::is_reviewer(t)).collect();
    assert_eq!(reviewers.len(), reviewers_before + 1, "one new reviewer after the restart");
    assert_eq!(reviewers.len(), 4, "Parser twice, Docs once, CLI once: {log:?}");
    for r in &reviewers {
        assert_eq!(r.account_id.as_deref(), Some(reviewer.id.as_str()), "reviews avoid the author's account");
        assert_eq!(r.profile, "read_only");
        // The verdict counts once the turn ends; the last reviewer may still be finishing it.
        until("reviewer done", Duration::from_secs(20), || (h2.st.store.thread(&r.id).unwrap().status == "done").then_some(())).await;
    }
    for id in [&parser, &docs, &cli] {
        assert_eq!(h2.st.store.thread(id).unwrap().status, "done");
    }
    assert_eq!(failed, vec![parser.clone()]);
    let parser_reviews: Vec<&(String, String, bool)> = log.iter().filter(|(t, _, _)| t == "Parser").collect();
    assert_eq!(parser_reviews.len(), 2);
    assert!(!parser_reviews[0].2 && parser_reviews[1].2);
    assert_ne!(parser_reviews[0].1, parser_reviews[1].1, "the correction was reviewed at its new commit");
    let parser_head = current_head(&h2.st, &h2.st.store.thread(&parser).unwrap()).await.unwrap();
    assert_eq!(parser_reviews[1].1, parser_head);
    let corrections = autopilot::history(&h2.st, &parser).unwrap().into_iter().filter(|c| c.action == "correct").count();
    assert_eq!(corrections, 1);
    assert!(h2.st.store.items(&parser, None).unwrap().iter().any(|i| i.kind == "user" || i.text.contains("Empty input panics")),
        "the findings went back to the worker");
    eprintln!(
        "milestone: {} workers and {} reviews finished in {:?}; dependent released {:?} after its prerequisite was done",
        3,
        reviewers.len(),
        started.elapsed(),
        release_latency
    );
}
