//! The coordinator's reviews when no model has confirmed subscription coverage, which is how every
//! installation starts: `review_of` asks the router for evidence that nobody has given.
use super::*;
use super::cloud_autopilot_tests::CHECKED;
use std::fs;

/// A pushed Codex cloud worker with both "run on the web" project settings and cloud first on.
async fn pushed() -> (tempfile::TempDir, Arc<AppState>, Thread, String) {
    let (d, mut st, _sink, t) = delivered_cloud_fixture(BackendKind::Codex).await;
    Arc::get_mut(&mut st).unwrap().selftest = Some("offline-cloud-queue".into());
    let root = d.path();
    let p = st.store.project(&t.project_id).unwrap();
    let mut config = project_input(&p);
    config.worker_tools.cloud_default = true;
    config.worker_tools.claude_cloud_default = true;
    config.worker_tools.codex_cloud_env = "frozen".into();
    st.store.update_project(&p.id, &config).unwrap();
    {
        let mut s = st.settings.write().unwrap();
        s.notifications = false;
        s.cloud_first = true;
        s.autonomous_handoffs = false;
        s.codex_path = s.claude_path.clone();
        s.claude_path = fake("fake_claude_worker.sh");
    }
    let (repo, origin, work) = (root.join("repo"), root.join("origin.git"), root.join("cloud"));
    git::git(root, &["init", "-q", "--bare", "-b", "main", origin.to_str().unwrap()]).unwrap();
    git::git(&repo, &["remote", "add", "origin", origin.to_str().unwrap()]).unwrap();
    git::git(&repo, &["push", "-q", "origin", "main"]).unwrap();
    git::git(root, &["clone", "-q", origin.to_str().unwrap(), work.to_str().unwrap()]).unwrap();
    fs::write(work.join("feature"), "x").unwrap();
    git::git(&work, &["add", "."]).unwrap();
    git::git(&work, &["-c", "user.name=W", "-c", "user.email=w@example.invalid", "commit", "-qm", "feature"]).unwrap();
    git::git(&work, &["push", "-q", "origin", "HEAD:refs/heads/codex/work"]).unwrap();
    let head = git::git(&work, &["rev-parse", "HEAD"]).unwrap().trim().to_string();
    fs::write(root.join("head"), &head).unwrap();
    fs::write(root.join("comparison"), "1").unwrap();
    st.store.conn().execute("UPDATE threads SET status='idle' WHERE id=?1", [&t.id]).unwrap();
    (d, st, t, head)
}

async fn spawn(st: &Arc<AppState>, t: &Thread, args: serde_json::Value) -> Result<(Thread, serde_json::Value)> {
    let grant = crate::mcp::Grant { owner: crate::mcp::Owner::Coordinator, project_id: t.project_id.clone(), thread_id: "fixture".into() };
    let row: serde_json::Value = serde_json::from_str(&crate::mcp::tools::call(st, &grant, "spawn_worker", &args).await?)?;
    Ok((st.store.thread(row["id"].as_str().unwrap())?, row))
}

/// The way out on 0.1.61: a read-only Claude worker started from the reviewed branch, without a
/// review assignment, runs on this computer and its verdict counts.
#[tokio::test(flavor = "multi_thread")]
async fn a_read_only_claude_worker_on_the_branch_can_review_without_routing_evidence() {
    let (_d, st, t, head) = pushed().await;
    let (r, row) = spawn(&st, &t, json!({"title":"Review","task":format!("Review worker {} at {head}.", t.id),
        "backend":"claude","permission_profile":"read_only","cloud":false,"start_from_branch":"codex/work"})).await.unwrap();
    assert!(!r.cloud && r.backend == "claude" && r.profile == "read_only", "{row}");
    assert_eq!(git::git(Path::new(r.worktree_path.as_deref().unwrap()), &["rev-parse", "HEAD"]).unwrap().trim(), head);
    let grant = crate::mcp::Grant { owner: crate::mcp::Owner::Worker, thread_id: r.id.clone(), project_id: t.project_id.clone() };
    crate::mcp::tools::call(&st, &grant, "record_review", &json!({"id":t.id,"passed":true,"summary":"ok","expected_sha":head})).await.unwrap();
    let items = st.store.items(&t.id, None).unwrap();
    assert!(items.iter().any(|i| i.kind == "review" && i.status.as_deref() == Some("passed")));
    review_gate(&st, &t).await.unwrap();
    stop_and_wait(&st, &r.id).await;
}

pub(super) fn weekly_left(st: &AppState, account: &Account, pct: f64) {
    let row = json!({"account_id":account.id,"provider":account.kind.as_str(),"observed_at_ms":crate::store::now_ms(),
        "weekly_remaining_pct":pct,"weekly_reset_at_ms":crate::store::now_ms() + 86_400_000,"thread_id":null});
    st.store.conn().execute("INSERT INTO orchestration_usage VALUES(?1,?2)", rusqlite::params![account.id, row.to_string()]).unwrap();
}

fn account(st: &AppState, kind: BackendKind) -> Account {
    st.store.accounts().unwrap().into_iter().find(|a| a.kind == kind).unwrap()
}

fn review(t: &Thread, extra: serde_json::Value) -> serde_json::Value {
    let mut a = json!({"title":"Review","task":"Review it","permission_profile":"read_only","review_of":t.id,"task_kind":"review","risk":"high"});
    a.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    a
}

fn texts(st: &AppState, id: &str) -> Vec<String> {
    st.store.items(id, None).unwrap().into_iter().map(|i| i.text).collect()
}

/// What refused Hearthwood's reviews: no account has a model with confirmed coverage. The review
/// starts on the account's defaults, keeps its assignment and is pinned to the commit.
#[tokio::test(flavor = "multi_thread")]
async fn an_assigned_review_starts_without_confirmed_coverage() {
    for extra in [json!({}), json!({"backend":"codex"})] {
        let (_d, st, t, head) = pushed().await;
        let (r, row) = spawn(&st, &t, review(&t, extra.clone())).await.unwrap();
        assert!(r.cloud && r.backend == "codex" && r.created_by == "cloud-review", "{extra}: {row}");
        assert!(r.task.contains(&head), "{}", r.task);
        let facts = crate::orchestration::dispatch::facts(&st.store, &r.id).unwrap();
        assert_eq!((facts["review_of"].as_str(), &facts["routing_fallback"]), (Some(t.id.as_str()), &json!(true)));
        assert!(texts(&st, &r.id).iter().any(|x| x.contains("No model has confirmed subscription coverage")));
        stop_and_wait(&st, &r.id).await;
    }
}

/// Each branch gets its own head on the fake GitHub, and Claude its web sessions.
fn web(d: &tempfile::TempDir, st: &AppState, head: &str) {
    fs::create_dir(d.path().join("branches")).unwrap();
    fs::create_dir(d.path().join("messages")).unwrap();
    fs::write(d.path().join("branches/codex+work"), head).unwrap();
    fs::write(d.path().join("comparison"), "ahead").unwrap();
    st.settings.write().unwrap().claude_path = d.path().join("fake").display().to_string();
    st.claude_poll_ms.store(0, std::sync::atomic::Ordering::Relaxed);
}

/// The web session pushes a commit with this message to `branch`.
fn commit(d: &tempfile::TempDir, branch: &str, sha: &str, message: &str) {
    fs::write(d.path().join("messages").join(sha), message).unwrap();
    fs::write(d.path().join("branches").join(branch.replace('/', "+")), sha).unwrap();
}

fn verdicts(st: &AppState, t: &Thread) -> Vec<(String, String)> {
    st.store.items(&t.id, None).unwrap().into_iter().filter(|i| i.kind == "review")
        .map(|i| (i.status.unwrap(), i.data.unwrap()["by_thread"].as_str().unwrap().to_string())).collect()
}

/// With Codex nearly out, a review moves to a Claude web session by itself, whoever it was asked
/// for. Only a commit signed with the reviewer's own trailer is its verdict, and it counts for the
/// commit the review was started on.
#[tokio::test(flavor = "multi_thread")]
async fn a_review_moves_to_claude_on_the_web_when_codex_is_nearly_out() {
    for extra in [json!({}), json!({"backend":"codex"}), json!({"backend":"claude"})] {
        let (d, st, t, head) = pushed().await;
        web(&d, &st, &head);
        weekly_left(&st, &account(&st, BackendKind::Codex), 1.);
        let (r, row) = spawn(&st, &t, review(&t, extra.clone())).await.unwrap();
        assert!(r.cloud && r.backend == "claude" && r.created_by == "cloud-review" && r.status == "cloud_pending", "{extra}: {row} {:?}", r.error);
        assert!(r.task.contains(&head), "{}", r.task);
        let branch = r.branch.clone().unwrap();

        // Nothing yet, then a commit that isn't signed, then someone else's trailer.
        autopilot::advance(&st, &st.sink(), &r.id).await;
        commit(&d, &branch, &"1".repeat(40), &format!("Review\n\nCOUNCIL_VERDICT: PASS {head}"));
        autopilot::advance(&st, &st.sink(), &r.id).await;
        commit(&d, &branch, &"2".repeat(40), &format!("Review\n\n{}\nCOUNCIL_VERDICT: PASS {head}", claude_cloud::done_line(&t, 0)));
        autopilot::advance(&st, &st.sink(), &r.id).await;
        assert!(verdicts(&st, &t).is_empty());
        assert_eq!(st.store.thread(&r.id).unwrap().status, "cloud_pending");

        commit(&d, &branch, &"3".repeat(40), &format!("Review\n\nRead it all.\n\n{}\nCOUNCIL_VERDICT: PASS {head}\n\nCo-Authored-By: Claude <noreply@anthropic.com>\nClaude-Session: https://claude.ai/code/session_x", claude_cloud::done_line(&r, 0)));
        autopilot::advance(&st, &st.sink(), &r.id).await;
        assert_eq!(verdicts(&st, &t), [("passed".to_string(), r.id.clone())]);
        assert_eq!(st.store.thread(&r.id).unwrap().status, "done");
        assert!(texts(&st, &r.id).iter().any(|x| x.contains("Read it all.") && !x.contains("Council-Done") && !x.contains("Claude-Session")));
        review_gate(&st, &t).await.unwrap();
    }
}

/// A review asked of Claude goes there while Codex has usage left too, by provider or by account.
#[tokio::test(flavor = "multi_thread")]
async fn a_review_asked_of_claude_runs_on_claude() {
    for extra in [json!({"backend":"claude"}), json!({"provider":"claude"}), json!({"account":"Claude"}), json!({"backend":"claude","cloud":false})] {
        let (d, st, t, head) = pushed().await;
        web(&d, &st, &head);
        weekly_left(&st, &account(&st, BackendKind::Codex), 99.);
        let mut args = extra.clone();
        if args["account"].is_string() {
            args["account"] = json!(account(&st, BackendKind::Claude).name);
        }
        let (r, row) = spawn(&st, &t, review(&t, args)).await.unwrap();
        assert!(r.cloud && r.backend == "claude" && r.created_by == "cloud-review" && r.status == "cloud_pending", "{extra}: {row} {:?}", r.error);
        assert!(!row.to_string().contains("not the Claude account"), "{row}");
    }
}

/// A verdict on another commit than the one it was started on is never recorded.
#[tokio::test(flavor = "multi_thread")]
async fn a_web_reviewers_verdict_on_another_commit_does_not_count() {
    let (d, st, t, head) = pushed().await;
    web(&d, &st, &head);
    weekly_left(&st, &account(&st, BackendKind::Codex), 1.);
    let (r, _) = spawn(&st, &t, review(&t, json!({}))).await.unwrap();
    let moved = "4".repeat(40);
    commit(&d, "codex/work", &moved, "more");
    commit(&d, r.branch.as_deref().unwrap(), &"5".repeat(40), &format!("Review\n\n{}\nCOUNCIL_VERDICT: PASS {moved}", claude_cloud::done_line(&r, 0)));
    autopilot::advance(&st, &st.sink(), &r.id).await;
    assert!(verdicts(&st, &t).is_empty());
}

/// One that finishes without a verdict is asked once, answers with that message's own trailer, and
/// is retired if it never answers.
#[tokio::test(flavor = "multi_thread")]
async fn a_web_reviewer_without_a_verdict_is_asked_once_then_retired() {
    for answers in [true, false] {
        let (d, st, t, head) = pushed().await;
        web(&d, &st, &head);
        weekly_left(&st, &account(&st, BackendKind::Codex), 1.);
        let (r, _) = spawn(&st, &t, review(&t, json!({}))).await.unwrap();
        let branch = r.branch.clone().unwrap();
        commit(&d, &branch, &"6".repeat(40), &format!("Review\n\n{}", claude_cloud::done_line(&r, 0)));
        autopilot::advance(&st, &st.sink(), &r.id).await;
        let sent = fs::read_to_string(d.path().join("followups")).unwrap();
        assert!(sent.contains("haven't given a verdict") && sent.contains(&claude_cloud::done_line(&r, 1)), "{sent}");
        // It is working on that: nothing more is sent, and it isn't retired.
        autopilot::advance(&st, &st.sink(), &r.id).await;
        assert_eq!(st.store.thread(&r.id).unwrap().status, "cloud_pending");
        let last = if answers { format!("\nCOUNCIL_VERDICT: FAIL {head}") } else { String::new() };
        commit(&d, &branch, &"7".repeat(40), &format!("Review\n\n{}{last}", claude_cloud::done_line(&r, 1)));
        autopilot::advance(&st, &st.sink(), &r.id).await;
        assert_eq!(st.store.thread(&r.id).unwrap().status, "done");
        assert_eq!(verdicts(&st, &t).len(), answers as usize);
        assert_eq!(fs::read_to_string(d.path().join("followups")).unwrap(), sent, "asked once");
    }
}

/// An ordinary web review gives its verdict in one turn. Nothing public names what signs it before
/// then, and no status branch stays behind.
#[tokio::test(flavor = "multi_thread")]
async fn a_web_reviewers_turn_report_gives_nothing_away_and_goes() {
    use crate::projects::web_watch::public_id;
    let (d, st, t, head) = pushed().await;
    web(&d, &st, &head);
    weekly_left(&st, &account(&st, BackendKind::Codex), 1.);
    let (r, _) = spawn(&st, &t, review(&t, json!({}))).await.unwrap();
    let (turns, branch) = (d.path().join("turns"), r.branch.clone().unwrap());
    fs::write(&turns, format!("Council-Turn: {} 0 background", public_id(&r))).unwrap();
    commit(&d, &branch, &"3".repeat(40), &format!("x\n\nCouncil-Done: {}\nCOUNCIL_VERDICT: PASS {head}", public_id(&r)));
    autopilot::advance(&st, &st.sink(), &r.id).await;
    assert!(verdicts(&st, &t).is_empty(), "signed by someone who only read the report");
    commit(&d, &branch, &"4".repeat(40), &format!("Review\n\n{}\nCOUNCIL_VERDICT: PASS {head}", claude_cloud::done_line(&r, 0)));
    fs::write(&turns, format!("Council-Turn: {} 0 finished", public_id(&r))).unwrap();
    autopilot::advance(&st, &st.sink(), &r.id).await;
    assert_eq!((verdicts(&st, &t).len(), st.store.thread(&r.id).unwrap().status.as_str()), (1, "done"));
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while turns.exists() {
        assert!(std::time::Instant::now() < deadline, "the branch was left behind");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// One whose turn ended without a verdict is asked, and then retired, without hours of silence.
#[tokio::test(flavor = "multi_thread")]
async fn a_web_reviewer_that_stopped_is_asked_without_waiting() {
    let (d, st, t, head) = pushed().await;
    web(&d, &st, &head);
    weekly_left(&st, &account(&st, BackendKind::Codex), 1.);
    let (r, _) = spawn(&st, &t, review(&t, json!({}))).await.unwrap();
    let asked = || fs::read_to_string(d.path().join("followups")).unwrap_or_default().matches("haven't given a verdict").count();
    for (turn, status) in [(0, "cloud_pending"), (1, "done")] {
        fs::write(d.path().join("turns"), format!("Council-Turn: {} {turn} finished", crate::projects::web_watch::public_id(&r))).unwrap();
        autopilot::advance(&st, &st.sink(), &r.id).await;
        assert_eq!((asked(), st.store.thread(&r.id).unwrap().status.as_str()), (turn, "cloud_pending"));
        super::cloud_autopilot_tests::minutes_pass(&st, &r, 2);
        autopilot::advance(&st, &st.sink(), &r.id).await;
        assert_eq!((asked(), st.store.thread(&r.id).unwrap().status.as_str()), (1, status));
    }
    assert!(verdicts(&st, &t).is_empty());
}

/// A silent reviewer is reminded and then retired hours sooner than before. One that checks in, or waits
/// for an answer, is at work. Its check-ins don't show the id that signs its verdict.
#[tokio::test(flavor = "multi_thread")]
async fn a_silent_web_reviewer_goes_sooner_but_not_one_that_checks_in() {
    for case in ["silent", "checks in", "asks"] {
        let (d, st, t, head) = pushed().await;
        web(&d, &st, &head);
        weekly_left(&st, &account(&st, BackendKind::Codex), 1.);
        let (r, _) = spawn(&st, &t, review(&t, json!({}))).await.unwrap();
        let brief = fs::read_to_string(d.path().join("briefs")).unwrap();
        let named = crate::projects::web_watch::public_id(&r);
        assert!(brief.contains(&format!("Council-Report: {named} 0 working:")) && !brief.contains(&format!("Council-Report: {}", r.id)), "{brief}");
        assert!(!crate::projects::web_watch::status_branch(&r).contains(&r.id[..8]));
        let asked = || fs::read_to_string(d.path().join("followups")).unwrap_or_default().matches("haven't given a verdict").count();
        let status = || st.store.thread(&r.id).unwrap().status;
        let after = async |minutes: i64| {
            super::cloud_autopilot_tests::minutes_pass(&st, &r, minutes);
            st.claude_polls.lock().unwrap().clear();
            autopilot::advance(&st, &st.sink(), &r.id).await;
        };
        let report = |text: &str| fs::write(d.path().join("report"), format!("Council-Report: {named} 0 {text}")).unwrap();
        after(70).await;
        assert_eq!(asked(), 0, "{case}");
        match case {
            "silent" => {
                after(6).await;
                assert_eq!((asked(), status().as_str()), (1, "cloud_pending"));
                after(75).await;
                assert_eq!(status(), "cloud_pending");
                after(6).await;
                assert_eq!((asked(), status().as_str()), (1, "done"));
            }
            "checks in" => {
                report("working: running the tests");
                after(6).await;
                after(40).await;
                assert_eq!((asked(), status().as_str()), (0, "cloud_pending"));
                // Its own check-in shows that they arrive, so its silence means more from now on.
                after(6).await;
                assert_eq!(asked(), 1);
            }
            _ => {
                report("waiting: Which database?");
                after(6).await;
                fs::write(d.path().join("turns"), format!("Council-Turn: {named} 0 finished")).unwrap();
                after(1).await;
                after(100).await;
                assert_eq!((asked(), status().as_str()), (0, "cloud_pending"));
                let told: i64 = st.store.conn().query_row("SELECT count(*) FROM coordinator_notes WHERE instr(text,'Which database?')>0", [], |r| r.get(0)).unwrap();
                assert!(told == 1 || st.store.seat_thread(&t.project_id, "coordinator").unwrap().is_none());
            }
        }
    }
}

/// Council's own review on the web, from start to a finished worker.
#[tokio::test(flavor = "multi_thread")]
async fn autopilot_reviews_on_claude_when_codex_is_nearly_out() {
    let (d, st, t, head) = pushed().await;
    web(&d, &st, &head);
    weekly_left(&st, &account(&st, BackendKind::Codex), 1.);
    st.settings.write().unwrap().autonomous_handoffs = true;
    autopilot::sync_enabled(&st);
    std::thread::sleep(Duration::from_millis(2));
    let monitor = crate::store::CloudMonitor { state: "completed".into(), since: crate::store::now_ms(), last_event: Some(crate::store::now_ms()), ..Default::default() };
    st.store.conn().execute("UPDATE threads SET started_at=?2, cloud_monitor=?3 WHERE id=?1",
        rusqlite::params![t.id, crate::store::now_ms(), serde_json::to_string(&monitor).unwrap()]).unwrap();
    autopilot::advance(&st, &st.sink(), &t.id).await;
    let of = || st.store.threads(Some(&t.project_id)).unwrap().into_iter().filter(|r| autopilot::is_reviewer(r)).collect::<Vec<_>>();
    let rs = of();
    assert_eq!(rs.len(), 1, "{:?}", autopilot::history(&st, &t.id));
    let r = &rs[0];
    assert!(r.cloud && r.backend == "claude" && r.status == "cloud_pending", "{r:?}");
    autopilot::advance(&st, &st.sink(), &t.id).await;
    assert_eq!(of().len(), 1);
    commit(&d, r.branch.as_deref().unwrap(), &"8".repeat(40), &format!("Review\n\n{CHECKED}\n\n{}\nCOUNCIL_VERDICT: PASS {head}", claude_cloud::done_line(r, 0)));
    autopilot::advance(&st, &st.sink(), &r.id).await;
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while [&r.id, &t.id].iter().any(|id| st.store.thread(id).unwrap().status != "done") {
        assert!(std::time::Instant::now() < deadline, "{:?}", autopilot::history(&st, &t.id));
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Without a web session to take it, the review runs here, read-only, and its verdict counts.
#[tokio::test(flavor = "multi_thread")]
async fn a_review_the_web_cannot_take_runs_here_on_claude() {
    for extra in [json!({}), json!({"backend":"codex"}), json!({"backend":"claude"})] {
        let (_d, st, t, head) = pushed().await;
        // A model set for every Claude worker can't be honored on the web.
        st.settings.write().unwrap().claude_model = "opus".into();
        weekly_left(&st, &account(&st, BackendKind::Codex), 1.);
        let (r, row) = spawn(&st, &t, review(&t, extra.clone())).await.unwrap();
        assert!(!r.cloud && r.backend == "claude" && r.profile == "read_only", "{extra}: {row}");
        assert_eq!(git::git(Path::new(r.worktree_path.as_deref().unwrap()), &["rev-parse", "HEAD"]).unwrap().trim(), head);
        assert!(r.task.contains(&head) && r.task.contains("don't build or test here"), "{}", r.task);
        let grant = crate::mcp::Grant { owner: crate::mcp::Owner::Worker, thread_id: r.id.clone(), project_id: t.project_id.clone() };
        crate::mcp::tools::call(&st, &grant, "record_review", &json!({"id":t.id,"passed":true,"summary":"ok","expected_sha":head})).await.unwrap();
        review_gate(&st, &t).await.unwrap();
        stop_and_wait(&st, &r.id).await;
    }
}

/// Ordinary work moves too, to a Claude web session, so it stays in the cloud.
#[tokio::test(flavor = "multi_thread")]
async fn work_moves_to_claude_on_the_web_when_codex_is_nearly_out() {
    for extra in [json!({}), json!({"backend":"codex"}), json!({"risk":"high","complexity":"high"})] {
        let (d, st, t, _head) = pushed().await;
        // The fake GitHub reports this head for every branch, and the new one doesn't exist yet.
        fs::remove_file(d.path().join("head")).unwrap();
        st.settings.write().unwrap().claude_path = d.path().join("fake").display().to_string();
        weekly_left(&st, &account(&st, BackendKind::Codex), 1.);
        let p = st.store.project(&t.project_id).unwrap();
        let mut config = project_input(&p);
        config.worker_tools.claude_cloud_default = false;
        st.store.update_project(&p.id, &config).unwrap();
        let mut a = json!({"title":"Fix login","task":"Fix the form","files":["login/"]});
        a.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        let (w, row) = spawn(&st, &t, a).await.unwrap();
        assert!(w.cloud && w.backend == "claude", "{extra}: {row}");
    }
}

/// With usage left nothing moves, and a second account of the same provider goes first.
#[tokio::test(flavor = "multi_thread")]
async fn another_account_of_the_same_provider_goes_first() {
    let (d, st, t, _head) = pushed().await;
    let project = st.store.project(&t.project_id).unwrap();
    let first = account(&st, BackendKind::Claude);
    let folder = d.path().join("second");
    fs::create_dir(&folder).unwrap();
    let second = st.store.add_account(BackendKind::Claude, "Second", Some(&folder)).unwrap();
    let pick = |args: serde_json::Value| crate::orchestration::delegate_or_default(&st, &project, &args, &mut json!({"task":{}})).unwrap().id;
    let named = json!({"account":first.id,"cloud":false});
    weekly_left(&st, &first, 40.);
    assert_eq!(pick(named.clone()), first.id);
    weekly_left(&st, &first, 2.);
    assert_eq!(pick(named.clone()), second.id);
    weekly_left(&st, &second, 2.);
    assert_eq!(pick(named.clone()), account(&st, BackendKind::Codex).id);
    // Everything is low: nothing better exists, so the choice stands.
    weekly_left(&st, &account(&st, BackendKind::Codex), 1.);
    assert_eq!(pick(named), first.id);
}

/// What the user decided is never dropped: critical work, a model, a policy, another provider.
#[tokio::test(flavor = "multi_thread")]
async fn critical_work_models_and_policies_stay_blocked() {
    let (_d, st, t, _head) = pushed().await;
    let e = spawn(&st, &t, review(&t, json!({"risk":"critical"}))).await.unwrap_err();
    assert!(format!("{e:#}").contains("Model subscription coverage"), "{e:#}");
    let e = spawn(&st, &t, review(&t, json!({"backend":"claude","model":"claude-opus-5-6"}))).await.unwrap_err();
    assert!(format!("{e:#}").contains("Routing blocked"), "{e:#}");
    let policy = |p: serde_json::Value| crate::orchestration::ipc::set_state(&st, json!({"scope":"project","project_id":t.project_id,"policy":p})).unwrap();
    policy(json!({"denied":["fixture"]}));
    let e = spawn(&st, &t, review(&t, json!({}))).await.unwrap_err();
    assert!(format!("{e:#}").contains("Routing blocked"), "{e:#}");
    st.settings.write().unwrap().claude_model = "opus".into();
    // Codex wrote it, so only Claude may review it.
    policy(json!({"cross_provider_review":"require"}));
    let e = spawn(&st, &t, review(&t, json!({"backend":"codex"}))).await.unwrap_err();
    assert!(format!("{e:#}").contains("another provider"), "{e:#}");
    let (r, row) = spawn(&st, &t, review(&t, json!({}))).await.unwrap();
    assert!(r.backend == "claude" && !r.cloud, "{row}");
    stop_and_wait(&st, &r.id).await;
}

/// Council's own reviews move the same way: on Codex while it has usage, else on Claude's web, here
/// when the web can't take them, and back in the Codex queue when no account has any left.
#[tokio::test(flavor = "multi_thread")]
async fn autopilots_reviews_move_to_claude_when_codex_is_nearly_out() {
    let (_d, st, t, _head) = pushed().await;
    let project = st.store.project(&t.project_id).unwrap();
    let (claude, codex) = (account(&st, BackendKind::Claude), account(&st, BackendKind::Codex));
    let cloud = || autopilot::cloud_reviewer_accounts(&st, &project, &t, 1, &[]);
    assert_eq!(cloud().unwrap()[0].id, codex.id);
    weekly_left(&st, &codex, 1.);
    assert_eq!(cloud().unwrap()[0].id, claude.id);
    st.settings.write().unwrap().claude_model = "opus".into();
    assert!(cloud().unwrap_err().contains("almost none of its usage"));
    // Also for work Claude wrote, which would otherwise prefer Codex.
    let mut author = t.clone();
    author.backend = "claude".into();
    author.account_id = Some("another-claude-account".into());
    assert_eq!(autopilot::reviewer_accounts(&st, &project, &author, 1, &[]).unwrap()[0].id, claude.id);
    weekly_left(&st, &claude, 1.);
    assert_eq!(cloud().unwrap()[0].id, codex.id);
}

/// A review asked for in the cloud also moves to Claude's web, rather than spend Codex's last percent.
#[tokio::test(flavor = "multi_thread")]
async fn a_review_asked_for_in_the_cloud_moves_to_claude_too() {
    let (_d, st, t, _head) = pushed().await;
    let project = st.store.project(&t.project_id).unwrap();
    weekly_left(&st, &account(&st, BackendKind::Codex), 1.);
    let mut options = json!({"task":{"review_of":t.id,"task_kind":"review"}});
    let picked = crate::orchestration::delegate_or_default(&st, &project, &review(&t, json!({"cloud":true})), &mut options).unwrap();
    assert_eq!(picked.kind, BackendKind::Claude);
    assert_eq!(options["task"]["routing_fallback"], true);
}

/// Whatever is here only for lack of Codex usage is told not to build, and `verify` refuses it.
#[tokio::test(flavor = "multi_thread")]
async fn work_here_for_lack_of_usage_never_builds_here() {
    let (_d, st, t, head) = pushed().await;
    st.settings.write().unwrap().claude_model = "opus".into();
    weekly_left(&st, &account(&st, BackendKind::Codex), 1.);
    let verify = |id: String| {
        let (st, project_id) = (st.clone(), t.project_id.clone());
        let head = head.clone();
        async move {
            let grant = crate::mcp::Grant { owner: crate::mcp::Owner::Worker, thread_id: id, project_id };
            crate::mcp::tools::call(&st, &grant, "verify", &json!({"command":"cargo test","commit":head})).await.unwrap_err().to_string()
        }
    };
    let check = json!({"title":"Check","task":"Run the full test suite on main.","permission_profile":"read_only"});
    let (r, row) = spawn(&st, &t, check).await.unwrap();
    assert!(!r.cloud && r.backend == "claude", "{row}");
    assert!(r.task.contains(autopilot::NO_LOCAL_BUILDS));
    assert!(verify(r.id.clone()).await.contains("Codex is out of usage"));
    stop_and_wait(&st, &r.id).await;

    // Council's own review of work from this computer.
    let author = st.store.insert_thread(&t.project_id, "Local", "task", "codex", t.account_id.as_deref().unwrap(), None, "edit_in_worktree", "user", "worker", false).unwrap();
    let project = st.store.project(&t.project_id).unwrap();
    let r = autopilot::start_reviewer(&st, &st.sink(), &project, &author, &head, &account(&st, BackendKind::Claude), &autopilot::Place::ReadOnly, None).await.unwrap();
    assert!(!r.cloud && autopilot::builds_held(&r));
    assert!(verify(r.id.clone()).await.contains("Codex is out of usage"));
    stop_and_wait(&st, &r.id).await;
}

/// A review named only by its task kind keeps the user's rules for reviewers.
#[tokio::test(flavor = "multi_thread")]
async fn a_review_without_a_target_keeps_the_reviewer_policies() {
    let (_d, st, t, _head) = pushed().await;
    let args = json!({"title":"Review","task":"Review main","permission_profile":"read_only","task_kind":"review","backend":"codex"});
    for policy in [json!({"role_defaults":{"reviewer":{"model":"gpt-5"}}}), json!({"cross_provider_review":"require"})] {
        crate::orchestration::ipc::set_state(&st, json!({"scope":"project","project_id":t.project_id,"policy":policy})).unwrap();
        let e = spawn(&st, &t, args.clone()).await.unwrap_err();
        assert!(format!("{e:#}").contains("Routing blocked"), "{policy}: {e:#}");
    }
}

/// The pick follows a policy that pins a provider, and the author's account reviews its own work
/// only when no other has anything left.
#[tokio::test(flavor = "multi_thread")]
async fn reviewers_follow_the_policy_and_avoid_the_author() {
    let (_d, st, t, _head) = pushed().await;
    let project = st.store.project(&t.project_id).unwrap();
    let (claude, codex) = (account(&st, BackendKind::Claude), account(&st, BackendKind::Codex));
    let pick = |t: &Thread| crate::orchestration::delegate_or_default(&st, &project, &review(t, json!({})), &mut json!({"task":{"review_of":t.id,"task_kind":"review"}})).unwrap().id;
    let policy = |p: serde_json::Value| crate::orchestration::ipc::set_state(&st, json!({"scope":"project","project_id":t.project_id,"policy":p})).unwrap();
    policy(json!({"provider":"codex","pinned":true}));
    weekly_left(&st, &codex, 1.);
    assert_eq!(pick(&t), codex.id);
    policy(json!({}));
    assert_eq!(pick(&t), claude.id);

    let own = st.store.insert_thread(&t.project_id, "Web", "task", "claude", &claude.id, None, "edit_in_worktree", "user", "worker", false).unwrap();
    let auto = || autopilot::reviewer_accounts(&st, &project, &own, 1, &[]).unwrap()[0].id.clone();
    weekly_left(&st, &codex, 4.);
    assert_eq!((pick(&own), auto()), (codex.id.clone(), codex.id.clone()));
    weekly_left(&st, &codex, 0.);
    assert_eq!((pick(&own), auto()), (claude.id.clone(), claude.id.clone()));
}

/// Hearthwood's readings on Dec 25 2026: Codex at 1%, one Claude account at 41%, and the author's at
/// 0% from a week that has ended, which says nothing about this one.
#[tokio::test(flavor = "multi_thread")]
async fn an_expired_reading_is_unknown_and_the_review_goes_to_the_other_claude_account() {
    let (d, st, t, _head) = pushed().await;
    let project = st.store.project(&t.project_id).unwrap();
    let (author, codex) = (account(&st, BackendKind::Claude), account(&st, BackendKind::Codex));
    let folder = d.path().join("second");
    fs::create_dir(&folder).unwrap();
    let other = st.store.add_account(BackendKind::Claude, "Second", Some(&folder)).unwrap();
    weekly_left(&st, &codex, 1.);
    weekly_left(&st, &other, 41.);
    let now = crate::store::now_ms();
    let expired = json!({"account_id":author.id,"provider":"claude","observed_at_ms":now - 5 * 86_400_000,
        "weekly_remaining_pct":0.,"weekly_reset_at_ms":now - 2 * 86_400_000,"thread_id":null});
    st.store.conn().execute("INSERT INTO orchestration_usage VALUES(?1,?2)", rusqlite::params![author.id, expired.to_string()]).unwrap();
    assert!(!crate::chats::nearly_out(&st, &author.id) && !crate::chats::exhausted(&st, &author.id));

    let own = st.store.insert_thread(&t.project_id, "Web", "task", "claude", &author.id, None, "edit_in_worktree", "user", "worker", true).unwrap();
    let picked = autopilot::cloud_reviewer_accounts(&st, &project, &own, 1, &[]).unwrap();
    assert_eq!(picked[0].id, other.id);
    let mut options = json!({"task":{"review_of":own.id,"task_kind":"review"}});
    assert_eq!(crate::orchestration::delegate_or_default(&st, &project, &review(&own, json!({})), &mut options).unwrap().id, other.id);
    // Only the author's account has room: it reviews once Codex has nothing left.
    weekly_left(&st, &other, 0.);
    weekly_left(&st, &codex, 0.);
    assert_eq!(autopilot::cloud_reviewer_accounts(&st, &project, &own, 1, &[]).unwrap()[0].id, author.id);
}

/// A download from GitHub that takes too long is tried once more before the launch fails: no
/// session has been asked for yet.
#[tokio::test(flavor = "multi_thread")]
async fn a_slow_download_does_not_fail_a_claude_web_launch() {
    let (d, st, t, head) = pushed().await;
    web(&d, &st, &head);
    weekly_left(&st, &account(&st, BackendKind::Codex), 1.);
    let slow = d.path().join("slow-clones");
    fs::write(&slow, "1").unwrap();
    let (r, row) = spawn(&st, &t, review(&t, json!({}))).await.unwrap();
    assert!(r.cloud && r.backend == "claude" && r.status == "cloud_pending", "{row} {:?}", r.error);
    assert_eq!(fs::read_to_string(&slow).unwrap(), "0");
}

/// The coordinator's Codex review loses its connection for good: Council starts one Claude review of the
/// same commit by itself, once, and its verdict counts.
#[tokio::test(flavor = "multi_thread")]
async fn a_lost_review_the_coordinator_asked_for_is_replaced_by_claude() {
    let (d, st, t, head) = pushed().await;
    web(&d, &st, &head);
    cloud_autopilot_tests::enable_handoffs(&st, &t);
    let (r, _) = spawn(&st, &t, review(&t, json!({}))).await.unwrap();
    assert_eq!(r.backend, "codex");
    stop_and_wait(&st, &r.id).await;
    // Only this module's reviewers are driven here, not the worker itself.
    st.store.conn().execute("UPDATE threads SET status='working' WHERE id=?1", [&t.id]).unwrap();
    let lost = |minutes: i64| {
        let at = crate::store::now_ms() - minutes * 60_000;
        let m = crate::store::CloudMonitor { state: "unknown".into(), disconnected: true, since: at, last_event: Some(at), ..Default::default() };
        st.store.conn().execute("UPDATE threads SET status='working',session_id='cloud-review-1',updated_at=?3,cloud_monitor=?2 WHERE id=?1",
            rusqlite::params![r.id, serde_json::to_string(&m).unwrap(), at]).unwrap();
        st.store.conn().execute("UPDATE autopilot_actions SET created_at=?2 WHERE thread_id=?1", rusqlite::params![r.id, at]).unwrap();
    };
    let replacements = || st.store.threads(Some(&t.project_id)).unwrap().into_iter().filter(|x| x.created_by == "autopilot").collect::<Vec<_>>();
    lost(10);
    autopilot::reconcile(&st, &st.sink()).await;
    assert!(replacements().is_empty(), "it may still answer");

    // Council, or the version before this one, was closed since: that changes nothing.
    lost(50);
    st.store.mark_threads_interrupted().unwrap();
    st.store.conn().execute("UPDATE threads SET status='working' WHERE id=?1", [&t.id]).unwrap();
    for _ in 0..3 {
        autopilot::reconcile(&st, &st.sink()).await;
    }
    let new = replacements();
    assert_eq!(new.len(), 1, "{:?}", autopilot::history(&st, &t.id));
    assert!(new[0].cloud && new[0].backend == "claude" && new[0].task.contains(&head), "{:?}", new[0]);
    assert_eq!(st.store.coordinator_notes().unwrap().iter().filter(|n| n.text.contains("starts another review by itself")).count(), 1);

    commit(&d, new[0].branch.as_deref().unwrap(), &"3".repeat(40), &format!("Review\n\n{}\nCOUNCIL_VERDICT: PASS {head}", claude_cloud::done_line(&new[0], 0)));
    autopilot::reconcile(&st, &st.sink()).await;
    assert_eq!(verdicts(&st, &t), [("passed".to_string(), new[0].id.clone())]);
}

/// A reviewed commit that was replaced meanwhile gets no second review, and neither does one that
/// has a verdict from someone else.
#[tokio::test(flavor = "multi_thread")]
async fn a_lost_review_that_no_longer_matters_is_not_replaced() {
    for moved in [true, false] {
        let (d, st, t, head) = pushed().await;
        web(&d, &st, &head);
        cloud_autopilot_tests::enable_handoffs(&st, &t);
        let (r, _) = spawn(&st, &t, review(&t, json!({}))).await.unwrap();
        stop_and_wait(&st, &r.id).await;
        st.store.conn().execute("UPDATE threads SET status='working' WHERE id=?1", [&t.id]).unwrap();
        let m = crate::store::CloudMonitor { state: "unknown".into(), disconnected: true, since: 1, last_event: Some(1), ..Default::default() };
        st.store.conn().execute("UPDATE threads SET status='working',session_id='cloud-review-1',updated_at=1,cloud_monitor=?2 WHERE id=?1",
            rusqlite::params![r.id, serde_json::to_string(&m).unwrap()]).unwrap();
        st.store.conn().execute("UPDATE autopilot_actions SET created_at=1 WHERE thread_id=?1", [&r.id]).unwrap();
        if moved {
            commit(&d, "codex/work", &"7".repeat(40), "more");
        } else {
            st.store.add_item(&t.id, "review", "Other", "Read it", None, Some("passed"), None).map(|i| st.store.conn().execute(
                "UPDATE thread_items SET data=?2 WHERE id=?1", rusqlite::params![i.id, json!({"expected_sha":head,"by_thread":"other","passed":true}).to_string()]).unwrap()).unwrap();
        }
        autopilot::reconcile(&st, &st.sink()).await;
        assert!(st.store.threads(Some(&t.project_id)).unwrap().iter().all(|x| x.created_by != "autopilot"), "moved={moved}");
    }
}

/// A thread whose pass never came back is reported once, and the others go on.
#[tokio::test(flavor = "multi_thread")]
async fn a_stuck_check_is_reported_once() {
    let (_d, st, t, _head) = pushed().await;
    let told = || st.store.coordinator_notes().unwrap().iter().filter(|n| n.text.contains("hasn't come back")).count();
    for (at, expected) in [(crate::store::now_ms() - 30 * 60_000, 0), (1, 1), (1, 1)] {
        st.steps.lock().unwrap().insert(format!("handoff:{}", t.id), at);
        autopilot::step(&st, &st.sink(), &t.id).await;
        assert_eq!(told(), expected);
    }
}

/// A reviewer once failed a line that the worker was asked for in a later message.
#[tokio::test(flavor = "multi_thread")]
async fn a_reviewer_reads_what_the_worker_was_told_after_its_task() {
    let (_d, st, t, head) = pushed().await;
    let author = st.store.insert_thread(&t.project_id, "Local", "Write the note", "codex", t.account_id.as_deref().unwrap(), None, "edit_in_worktree", "user", "worker", false).unwrap();
    let say = |label: &str, text: &str, status: Option<&str>| { st.store.add_item(&author.id, "user", label, text, None, status, None).unwrap(); };
    say("Coordinator", "Write the note", None);
    let none = autopilot::later_instructions(&st.store, &author).unwrap();
    assert_eq!(none, "", "the task itself isn't repeated");
    say("Council", "Push your branch", None);
    say("Coordinator", "End it with `maple`.", None);
    say("You", "Not here yet", Some("cloud_queued"));
    say("You", RESTARTED, None);
    // How a message that a Codex cloud worker got is kept.
    say("Lead", "Make it short.", Some("cloud_sent"));

    let project = st.store.project(&t.project_id).unwrap();
    let r = autopilot::start_reviewer(&st, &st.sink(), &project, &author, &head, &account(&st, BackendKind::Claude), &autopilot::Place::ReadOnly, None).await.unwrap();
    stop_and_wait(&st, &r.id).await;
    assert!(r.task.contains("- Coordinator: End it with `maple`.\n- Lead: Make it short."), "{}", r.task);
    assert!(!r.task.contains("Push your branch") && !r.task.contains("Not here yet") && !r.task.contains("Council restarted") && !r.task.contains("are left out here"), "{}", r.task);

    // One that may have arrived isn't quoted, but the reviewer hears of it.
    say("Coordinator", "Perhaps", Some("cloud_uncertain"));
    let unsure = autopilot::later_instructions(&st.store, &author).unwrap();
    assert!(unsure.contains("are left out here") && unsure.contains("maple") && !unsure.contains("Perhaps"), "{unsure}");

    // What doesn't fit is left out from the oldest on, and the reviewer hears of it.
    say("Coordinator", &"x".repeat(11_990), Some("sent"));
    let much = autopilot::later_instructions(&st.store, &author).unwrap();
    assert!(much.contains("are left out here") && !much.contains("maple") && !much.contains("Make it short"));
}

/// [`pushed`], with handoffs on, the worker's turn completed, and a Codex here that isn't the cloud one.
async fn two_steps() -> (tempfile::TempDir, Arc<AppState>, Thread, String) {
    use std::os::unix::fs::PermissionsExt;
    let (d, st, t, head) = pushed().await;
    web(&d, &st, &head);
    weekly_left(&st, &account(&st, BackendKind::Codex), 90.);
    let cli = d.path().join("codex-here");
    fs::write(&cli, format!("#!/bin/sh\ncase \"$1\" in cloud) exec {} \"$@\";; esac\nexec {} \"$@\"\n", d.path().join("fake").display(), fake("fake_codex_appserver.py"))).unwrap();
    fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
    {
        let mut s = st.settings.write().unwrap();
        s.autonomous_handoffs = true;
        s.codex_path = cli.display().to_string();
    }
    autopilot::sync_enabled(&st);
    std::thread::sleep(Duration::from_millis(2));
    let now = crate::store::now_ms();
    let monitor = crate::store::CloudMonitor { state: "completed".into(), since: now, last_event: Some(now), ..Default::default() };
    st.store.conn().execute("UPDATE threads SET started_at=?2, cloud_monitor=?3 WHERE id=?1", rusqlite::params![t.id, now, serde_json::to_string(&monitor).unwrap()]).unwrap();
    let t = st.store.thread(&t.id).unwrap();
    (d, st, t, head)
}

fn council_reviewers(st: &AppState, t: &Thread) -> Vec<Thread> {
    st.store.threads(Some(&t.project_id)).unwrap().into_iter().filter(autopilot::is_reviewer).collect()
}

/// The tester's report on `head`, handed in as the web session does.
async fn tested(d: &tempfile::TempDir, st: &Arc<AppState>, r: &Thread, head: &str, word: &str) {
    commit(d, r.branch.as_deref().unwrap(), &"8".repeat(40), &format!("Review\n\n{CHECKED}\n\ncargo test: 12 passed\nExtra test: halfway_restart ok\n\n{}\nCOUNCIL_VERDICT: {word} {head}", claude_cloud::done_line(r, 0)));
    autopilot::advance(st, &st.sink(), &r.id).await;
}

/// Claude tests in the cloud, and only then Codex starts here with the results. One pass alone neither
/// finishes nor publishes the work.
#[tokio::test(flavor = "multi_thread")]
async fn codex_reviews_here_once_the_tests_are_in() {
    let (d, st, t, head) = two_steps().await;
    autopilot::advance(&st, &st.sink(), &t.id).await;
    autopilot::advance(&st, &st.sink(), &t.id).await;
    let rs = council_reviewers(&st, &t);
    assert_eq!(rs.len(), 1, "{:?}", autopilot::history(&st, &t.id));
    assert!(rs[0].cloud && rs[0].backend == "claude" && rs[0].task.contains(split_review::TESTER), "{:?}", rs[0]);

    tested(&d, &st, &rs[0], &head, "PASS").await;
    cloud_autopilot_tests::eventually("Codex starts", || council_reviewers(&st, &t).len() == 2).await;
    assert!(review_gate(&st, &t).await.err().unwrap().to_string().contains("Codex still has to review"));
    assert!(!autopilot::passed(&st, &t).await.unwrap());
    let r = council_reviewers(&st, &t).into_iter().find(|r| r.id != rs[0].id).unwrap();
    assert!(!r.cloud && r.backend == "codex" && r.profile == "read_only", "{r:?}");
    assert!(r.task.contains("Extra test: halfway_restart ok") && r.task.contains(&head) && !r.task.contains("`verify`"), "{}", r.task);
    let grant = crate::mcp::Grant { owner: crate::mcp::Owner::Worker, thread_id: r.id.clone(), project_id: t.project_id.clone() };
    let refused = crate::mcp::tools::call(&st, &grant, "verify", &json!({"command":"cargo test","commit":head})).await.unwrap_err();
    assert!(refused.to_string().contains("doesn't build or test here"), "{refused}");
    assert_ne!(st.store.thread(&t.id).unwrap().status, "done");

    crate::mcp::tools::call(&st, &grant, "record_review", &json!({"id":t.id,"passed":true,"summary":"ok","expected_sha":head})).await.unwrap();
    cloud_autopilot_tests::eventually("the work is done", || st.store.thread(&t.id).unwrap().status == "done").await;
    assert_eq!(council_reviewers(&st, &t).len(), 2);
    stop_and_wait(&st, &r.id).await;
}

/// A problem the tests found goes back to the author. Codex never starts.
#[tokio::test(flavor = "multi_thread")]
async fn codex_is_not_started_when_the_tests_fail() {
    let (d, st, t, head) = two_steps().await;
    autopilot::advance(&st, &st.sink(), &t.id).await;
    let tester = council_reviewers(&st, &t).remove(0);
    tested(&d, &st, &tester, &head, "FAIL").await;
    cloud_autopilot_tests::eventually("the correction goes out", || autopilot::history(&st, &t.id).unwrap().iter().any(|c| c.action == "correct")).await;
    assert_eq!(council_reviewers(&st, &t).len(), 1);
}

/// Codex that can't review after all doesn't hold the work: the first review counts alone, and the
/// worker's thread says so.
#[tokio::test(flavor = "multi_thread")]
async fn without_codex_the_tested_review_counts_alone() {
    let (d, st, t, head) = two_steps().await;
    autopilot::advance(&st, &st.sink(), &t.id).await;
    let tester = council_reviewers(&st, &t).remove(0);
    st.store.conn().execute("DELETE FROM orchestration_usage", []).unwrap();
    weekly_left(&st, &account(&st, BackendKind::Codex), 1.);
    tested(&d, &st, &tester, &head, "PASS").await;
    cloud_autopilot_tests::eventually("the work is done", || st.store.thread(&t.id).unwrap().status == "done").await;
    assert_eq!(council_reviewers(&st, &t).len(), 1);
    assert!(texts(&st, &t.id).iter().any(|x| x.contains("Codex doesn't review")), "{:?}", texts(&st, &t.id));
}

/// Every verdict sets off two passes for its worker. One of them ends the two steps; the other one
/// decided just before that, when a second review was still due, and must not start it any more.
#[tokio::test(flavor = "multi_thread")]
async fn a_pass_that_decided_before_the_review_was_complete_starts_no_other() {
    let (d, st, t, head) = two_steps().await;
    autopilot::advance(&st, &st.sink(), &t.id).await;
    let tester = council_reviewers(&st, &t).remove(0);
    st.store.conn().execute("DELETE FROM orchestration_usage", []).unwrap();
    weekly_left(&st, &account(&st, BackendKind::Codex), 1.);
    tested(&d, &st, &tester, &head, "PASS").await;
    cloud_autopilot_tests::eventually("the work is done", || st.store.thread(&t.id).unwrap().status == "done").await;
    // The late pass still sees the worker as it was: idle, with one of two reviews in.
    st.store.conn().execute("UPDATE threads SET status='idle' WHERE id=?1", [&t.id]).unwrap();
    let before = council_reviewers(&st, &t).len();
    autopilot::start_reviews(&st, &st.sink(), &t, &head, 1, 1, false).await.unwrap();
    assert_eq!(council_reviewers(&st, &t).len(), before, "{:?}", autopilot::history(&st, &t.id));
    assert!(!autopilot::history(&st, &t.id).unwrap().iter().any(|c| c.action == "review:2"), "its slot is free again");
}

/// The coordinator starts its own review while a pass that found none is on its way to start one. Only
/// that review runs, and its pass is enough, as if the late pass had never come.
#[tokio::test(flavor = "multi_thread")]
async fn a_pass_starts_no_review_beside_one_the_coordinator_just_started() {
    let (d, st, t, head) = two_steps().await;
    st.store.conn().execute("INSERT INTO deliveries(thread_id,created_at) VALUES(?1,1)", [&t.id]).unwrap();
    crate::projects::delivery::mark_ready(&st.store, &t, &head, "the test").unwrap();
    let (r, row) = spawn(&st, &t, review(&t, json!({"backend":"claude"}))).await.unwrap();
    assert!(r.cloud && r.backend == "claude" && r.status == "cloud_pending", "{row}");
    autopilot::start_reviews(&st, &st.sink(), &t, &head, 1, 0, false).await.unwrap();
    assert_eq!(council_reviewers(&st, &t).len(), 0, "{:?}", autopilot::history(&st, &t.id));
    assert!(!split_review::active(&st, &t.id, &head), "no tester started, so nobody waits for one");

    tested(&d, &st, &r, &head, "PASS").await;
    settle(&st, &t).await;
    assert_eq!(st.store.thread(&t.id).unwrap().status, "done", "{:?}", autopilot::history(&st, &t.id));
    assert_eq!(council_reviewers(&st, &t).len(), 0, "{:?}", autopilot::history(&st, &t.id));
}

async fn handed_in() -> (tempfile::TempDir, Arc<AppState>, Thread, String) {
    let (d, st, t, head) = two_steps().await;
    st.store.conn().execute("INSERT INTO deliveries(thread_id,created_at) VALUES(?1,1)", [&t.id]).unwrap();
    crate::projects::delivery::mark_ready(&st.store, &t, &head, "the test").unwrap();
    (d, st, t, head)
}

/// Council's last look and the reviewer's record are one step. A review that got on record after a pass
/// made its own checks still keeps that pass from starting another one.
#[tokio::test(flavor = "multi_thread")]
async fn a_reviewer_is_not_created_beside_one_that_is_already_on_record() {
    let (_d, st, t, head) = handed_in().await;
    let (r, _) = spawn(&st, &t, review(&t, json!({"backend":"claude"}))).await.unwrap();
    let project = st.store.project(&t.project_id).unwrap();
    let round = json!({"target":t.id,"sha":head,"mode":"full","since":null});
    let e = autopilot::start_reviewer(&st, &st.sink(), &project, &t, &head, &account(&st, BackendKind::Claude), &autopilot::Place::Cloud, Some(&round)).await.unwrap_err();
    assert!(e.is::<autopilot::NotOwed>(), "{e:#}");
    assert_eq!(council_reviewers(&st, &t).len(), 0);
    stop_and_wait(&st, &r.id).await;
}

/// However Council and the coordinator, or two calls of the coordinator, fall together: one review starts.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn starts_at_the_same_moment_make_one_reviewer() {
    for council in [true, false, true, false, true, false] {
        let (_d, st, t, head) = handed_in().await;
        let go = Arc::new(tokio::sync::Barrier::new(2));
        let coordinator = || {
            let (st, t, go) = (st.clone(), t.clone(), go.clone());
            tokio::spawn(async move { go.wait().await; let _ = spawn(&st, &t, review(&t, json!({"backend":"claude"}))).await; })
        };
        let first = coordinator();
        let second = if council {
            let (st, t, head, go) = (st.clone(), t.clone(), head.clone(), go.clone());
            tokio::spawn(async move { go.wait().await; autopilot::start_reviews(&st, &st.sink(), &t, &head, 1, 0, false).await.unwrap(); })
        } else { coordinator() };
        first.await.unwrap();
        second.await.unwrap();
        let on_it = crate::projects::delivery::reviewers_at(&st.store, &t.id, &head).unwrap();
        assert_eq!(on_it.len(), 1, "council={council} {on_it:?} {:?}", autopilot::history(&st, &t.id));
        let own = council_reviewers(&st, &t).len();
        assert_eq!(split_review::active(&st, &t.id, &head), own == 1, "marked for two steps only with a tester");
        for id in on_it { stop_and_wait(&st, &id).await; }
    }
}

/// A reviewer looked dead to a pass, and works again by the time that pass would replace it.
#[tokio::test(flavor = "multi_thread")]
async fn a_reviewer_that_came_back_meanwhile_is_not_replaced() {
    let (_d, st, t, head) = two_steps().await;
    autopilot::advance(&st, &st.sink(), &t.id).await;
    let r = council_reviewers(&st, &t).remove(0);
    let set = |status: &str| st.store.conn().execute("UPDATE threads SET status=?2 WHERE id=?1", [r.id.as_str(), status]).unwrap();
    set("done");
    assert!(autopilot::still_owed(&st, &t, &head).unwrap(), "it ended without a verdict");
    set("cloud_pending");
    autopilot::start_reviews(&st, &st.sink(), &t, &head, 1, 1, true).await.unwrap();
    assert_eq!(council_reviewers(&st, &t).len(), 1, "{:?}", autopilot::history(&st, &t.id));
}

/// A Codex that ends without a verdict gets one more try, then the first review counts alone.
#[tokio::test(flavor = "multi_thread")]
async fn codex_without_a_verdict_is_tried_twice() {
    let (d, st, t, head) = two_steps().await;
    autopilot::advance(&st, &st.sink(), &t.id).await;
    let tester = council_reviewers(&st, &t).remove(0);
    tested(&d, &st, &tester, &head, "PASS").await;
    for n in 2..=3 {
        cloud_autopilot_tests::eventually("Codex starts", || council_reviewers(&st, &t).len() == n).await;
        let r = council_reviewers(&st, &t).into_iter().filter(|r| !r.cloud).max_by_key(|r| r.number).unwrap();
        cloud_autopilot_tests::eventually("its launch is recorded", || autopilot::history(&st, &t.id).unwrap().iter().any(|c| c.completed && c.detail.as_deref() == Some(r.id.as_str()))).await;
        mark_done(&st, &st.sink(), &r.id).await.unwrap();
        autopilot::advance(&st, &st.sink(), &t.id).await;
    }
    cloud_autopilot_tests::eventually("the work is done", || st.store.thread(&t.id).unwrap().status == "done").await;
    assert_eq!(council_reviewers(&st, &t).len(), 3);
}

/// A tester whose launch an exit cut off is started again, still as the first of two steps.
#[tokio::test(flavor = "multi_thread")]
async fn a_tester_whose_launch_was_cut_off_is_started_again() {
    let (_d, st, t, head) = two_steps().await;
    split_review::begin(&st, &t.id, &head).unwrap();
    assert!(autopilot::claim(&st, &t.id, &head, "review:1", None).unwrap());
    st.store.conn().execute("UPDATE autopilot_actions SET created_at=1 WHERE thread_id=?1 AND action='review:1'", [&t.id]).unwrap();
    autopilot::advance(&st, &st.sink(), &t.id).await;
    let rs = council_reviewers(&st, &t);
    assert_eq!(rs.len(), 1, "{:?}", autopilot::history(&st, &t.id));
    assert!(rs[0].cloud && rs[0].backend == "claude" && split_review::active(&st, &t.id, &head));
}

/// A tester that can't run the checks holds nothing against the worker, and nobody waits for Codex.
#[tokio::test(flavor = "multi_thread")]
async fn a_blocked_tester_starts_no_codex() {
    let (d, st, t, head) = two_steps().await;
    autopilot::advance(&st, &st.sink(), &t.id).await;
    let tester = council_reviewers(&st, &t).remove(0);
    tested(&d, &st, &tester, &head, "BLOCKED").await;
    autopilot::advance(&st, &st.sink(), &t.id).await;
    cloud_autopilot_tests::eventually("the user hears of it", || autopilot::history(&st, &t.id).unwrap().iter().any(|c| c.action == "escalate")).await;
    assert_eq!(council_reviewers(&st, &t).len(), 1);
    assert!(!split_review::active(&st, &t.id, &head));
}

/// Off, or when Codex can't or may not take its part, a review runs as before.
#[tokio::test(flavor = "multi_thread")]
async fn a_review_in_one_step_when_two_are_off_or_not_allowed() {
    let (_d, st, t, head) = two_steps().await;
    let project = st.store.project(&t.project_id).unwrap();
    let tester = || split_review::tester(&st, &project, &t, &head).unwrap();
    assert_eq!(tester().unwrap().kind, BackendKind::Claude);
    let set = |f: fn(&mut crate::settings::Settings)| f(&mut st.settings.write().unwrap());
    set(|s| s.codex_reviews_here = false);
    assert!(tester().is_none());
    set(|s| s.codex_reviews_here = true);
    set(|s| s.cloud_first = false);
    assert!(tester().is_none());
    set(|s| s.cloud_first = true);
    assert!(tester().is_some());
    st.store.conn().execute("DELETE FROM orchestration_usage", []).unwrap();
    weekly_left(&st, &account(&st, BackendKind::Codex), 1.);
    assert!(tester().is_none(), "Codex couldn't do its part");
    st.store.conn().execute("DELETE FROM orchestration_usage", []).unwrap();
    crate::orchestration::save(&st.store, &json!({"scope": "project", "project_id": project.id, "policy": {"review_providers": ["claude"]}})).unwrap();
    assert!(tester().is_none(), "the user keeps Codex off reviews");
}

/// A review that the coordinator started, with its answer.
async fn coordinators_review(st: &Arc<AppState>, t: &Thread, head: &str, by: &Account, passed: bool) {
    let kind = if by.kind == BackendKind::Codex { "codex" } else { "claude" };
    let r = st.store.insert_thread(&t.project_id, "Coordinator's review", "Review it", kind, &by.id, None, "read_only", "coordinator", "worker", false).unwrap();
    answer(st, t, &r, head, passed, "read only, no tests run").await;
}

async fn answer(st: &Arc<AppState>, t: &Thread, r: &Thread, head: &str, passed: bool, summary: &str) {
    let grant = crate::mcp::Grant { owner: crate::mcp::Owner::Worker, thread_id: r.id.clone(), project_id: t.project_id.clone() };
    crate::mcp::tools::call(st, &grant, "record_review", &json!({"id":t.id,"passed":passed,"summary":summary,"expected_sha":head})).await.unwrap();
}

/// Runs enough passes for every step that is due.
async fn settle(st: &Arc<AppState>, t: &Thread) {
    for _ in 0..4 {
        autopilot::advance(st, &st.sink(), &t.id).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
}

fn codex_reviewer(st: &AppState, t: &Thread) -> Option<Thread> {
    council_reviewers(st, t).into_iter().filter(|r| !r.cloud && r.backend == "codex").max_by_key(|r| r.number)
}

/// Reviews by others, whatever they say and whoever gave them, neither start Codex before the tests
/// are in nor finish the work. Codex then gets the tester's report, not theirs.
#[tokio::test(flavor = "multi_thread")]
async fn no_other_review_stands_in_for_the_tests() {
    let (d, st, t, head) = two_steps().await;
    autopilot::advance(&st, &st.sink(), &t.id).await;
    let tester = council_reviewers(&st, &t).remove(0);
    let other = st.store.add_account(BackendKind::Claude, "Claude B", Some(Path::new("/tmp/claude-b-two-steps"))).unwrap();
    coordinators_review(&st, &t, &head, &account(&st, BackendKind::Claude), true).await;
    coordinators_review(&st, &t, &head, &other, true).await;
    settle(&st, &t).await;
    assert_eq!(council_reviewers(&st, &t).len(), 1, "Codex waits for the tests");
    assert_ne!(st.store.thread(&t.id).unwrap().status, "done");
    let gate = review_gate(&st, &t).await.err().unwrap().to_string();
    assert!(gate.contains(&format!("by thread {} that tests", tester.number)), "{gate}");

    tested(&d, &st, &tester, &head, "PASS").await;
    cloud_autopilot_tests::eventually("Codex starts", || codex_reviewer(&st, &t).is_some()).await;
    settle(&st, &t).await;
    let r = codex_reviewer(&st, &t).unwrap();
    assert!(r.task.contains("Extra test: halfway_restart ok") && !r.task.contains("no tests run"), "{}", r.task);
    assert_ne!(st.store.thread(&t.id).unwrap().status, "done", "three passes by Claude aren't one by Codex");
    assert!(review_gate(&st, &t).await.err().unwrap().to_string().contains("Codex still has to review"));
    answer(&st, &t, &r, &head, true, "ok").await;
    cloud_autopilot_tests::eventually("the work is done", || st.store.thread(&t.id).unwrap().status == "done").await;
    stop_and_wait(&st, &r.id).await;
}

/// The coordinator's own Codex review is a Codex review: no second one starts, but the tests still count.
#[tokio::test(flavor = "multi_thread")]
async fn another_codex_review_waits_for_the_tests_too() {
    for word in ["PASS", "FAIL"] {
        let (d, st, t, head) = two_steps().await;
        autopilot::advance(&st, &st.sink(), &t.id).await;
        let tester = council_reviewers(&st, &t).remove(0);
        coordinators_review(&st, &t, &head, &account(&st, BackendKind::Codex), true).await;
        settle(&st, &t).await;
        assert_ne!(st.store.thread(&t.id).unwrap().status, "done", "the tests still run");
        assert!(review_gate(&st, &t).await.is_err());
        tested(&d, &st, &tester, &head, word).await;
        if word == "PASS" {
            cloud_autopilot_tests::eventually("the work is done", || st.store.thread(&t.id).unwrap().status == "done").await;
        } else {
            cloud_autopilot_tests::eventually("the correction goes out", || autopilot::history(&st, &t.id).unwrap().iter().any(|c| c.action == "correct")).await;
        }
        assert_eq!(council_reviewers(&st, &t).len(), 1, "{word}");
    }
}

/// A tester that can't run the checks ends the two steps, also when somebody else passed the commit.
#[tokio::test(flavor = "multi_thread")]
async fn a_blocked_tester_ends_the_two_steps_whatever_else_passed() {
    let (d, st, t, head) = two_steps().await;
    autopilot::advance(&st, &st.sink(), &t.id).await;
    let tester = council_reviewers(&st, &t).remove(0);
    coordinators_review(&st, &t, &head, &account(&st, BackendKind::Claude), true).await;
    tested(&d, &st, &tester, &head, "BLOCKED").await;
    settle(&st, &t).await;
    assert!(!split_review::active(&st, &t.id, &head));
    assert_eq!(council_reviewers(&st, &t).len(), 1);
    assert!(texts(&st, &t.id).iter().any(|x| x.contains("Codex doesn't review") && x.contains("can't run")), "{:?}", texts(&st, &t.id));
    // The other review counts alone, as it does without two steps.
    cloud_autopilot_tests::eventually("the work is done", || st.store.thread(&t.id).unwrap().status == "done").await;
}

/// A start that fails for lack of a connection is tried again for a while, not for good.
#[tokio::test(flavor = "multi_thread")]
async fn a_start_without_a_connection_is_not_tried_for_good() {
    let (_d, st, t, head) = two_steps().await;
    let place = autopilot::Place::AfterTests(String::new());
    assert!(split_review::again(&st, &t.id, &head, &place).unwrap());
    assert!(split_review::again(&st, &t.id, &head, &place).unwrap());
    st.store.conn().execute("UPDATE autopilot_actions SET created_at=1 WHERE thread_id=?1 AND action LIKE 'codex-after-tests-offline%'", [&t.id]).unwrap();
    assert!(!split_review::again(&st, &t.id, &head, &place).unwrap());
    assert!(split_review::again(&st, &t.id, &head, &autopilot::Place::CloudBeforeCodex).unwrap(), "the other step has its own time");
}

/// A correction goes through both steps again: the old commit's tests and passes say nothing about it.
#[tokio::test(flavor = "multi_thread")]
async fn a_corrected_commit_takes_both_steps_again() {
    let (d, st, t, head) = two_steps().await;
    let session = t.session_id.clone();
    autopilot::advance(&st, &st.sink(), &t.id).await;
    let first = council_reviewers(&st, &t).remove(0);
    tested(&d, &st, &first, &head, "PASS").await;
    cloud_autopilot_tests::eventually("Codex starts", || codex_reviewer(&st, &t).is_some()).await;
    let r = codex_reviewer(&st, &t).unwrap();
    answer(&st, &t, &r, &head, false, "the design is wrong").await;
    cloud_autopilot_tests::eventually("the correction goes out", || autopilot::history(&st, &t.id).unwrap().iter().any(|c| c.action == "correct" && c.completed)).await;
    stop_and_wait(&st, &r.id).await;

    let work = d.path().join("cloud");
    fs::write(work.join("fix"), "y").unwrap();
    git::git(&work, &["add", "."]).unwrap();
    git::git(&work, &["-c", "user.name=W", "-c", "user.email=w@example.invalid", "commit", "-qm", "fix"]).unwrap();
    git::git(&work, &["push", "-q", "origin", "HEAD:refs/heads/codex/work"]).unwrap();
    let next = git::git(&work, &["rev-parse", "HEAD"]).unwrap().trim().to_string();
    fs::write(d.path().join("head"), &next).unwrap();
    fs::write(d.path().join("branches/codex+work"), &next).unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    let now = crate::store::now_ms();
    let monitor = crate::store::CloudMonitor { state: "completed".into(), since: now, last_event: Some(now), ..Default::default() };
    st.store.conn().execute("UPDATE threads SET status='idle', session_id=?4, cloud_monitor=?2, updated_at=?3 WHERE id=?1", rusqlite::params![t.id, serde_json::to_string(&monitor).unwrap(), now, session]).unwrap();
    // The fake Codex takes no follow-up, so its turn is written down here as delivered and finished.
    st.store.conn().execute("UPDATE thread_items SET status='cloud_sent' WHERE thread_id=?1 AND status='cloud_pending'", [&t.id]).unwrap();
    let t = st.store.thread(&t.id).unwrap();

    settle(&st, &t).await;
    let again: Vec<Thread> = council_reviewers(&st, &t).into_iter().filter(|r| r.task.contains(&next)).collect();
    assert_eq!(again.len(), 1, "only the tester starts: {:?}", autopilot::history(&st, &t.id));
    assert!(again[0].cloud && again[0].backend == "claude" && again[0].id != first.id);
    assert!(split_review::active(&st, &t.id, &next));
    tested(&d, &st, &again[0], &next, "PASS").await;
    cloud_autopilot_tests::eventually("Codex starts again", || codex_reviewer(&st, &t).is_some_and(|r| r.task.contains(&next))).await;
    let r = codex_reviewer(&st, &t).unwrap();
    assert_ne!(st.store.thread(&t.id).unwrap().status, "done");
    answer(&st, &t, &r, &next, true, "ok").await;
    cloud_autopilot_tests::eventually("the work is done", || st.store.thread(&t.id).unwrap().status == "done").await;
    stop_and_wait(&st, &r.id).await;
}

/// While one step runs, the coordinator can't start another review of the same commit.
#[tokio::test(flavor = "multi_thread")]
async fn the_coordinator_starts_no_review_beside_a_running_step() {
    let (d, st, t, head) = two_steps().await;
    st.store.conn().execute("INSERT INTO deliveries(thread_id,created_at) VALUES(?1,1)", [&t.id]).unwrap();
    crate::projects::delivery::mark_ready(&st.store, &t, &head, "the test").unwrap();
    autopilot::advance(&st, &st.sink(), &t.id).await;
    let tester = council_reviewers(&st, &t).remove(0);
    let why = || autopilot::needless_review(&st, &t, &head).unwrap();
    assert!(why().is_some_and(|w| w.contains("already under way")), "{:?}", why());
    tested(&d, &st, &tester, &head, "PASS").await;
    cloud_autopilot_tests::eventually("Codex starts", || codex_reviewer(&st, &t).is_some()).await;
    settle(&st, &t).await;
    // The fake one is quickly through its turn.
    let r = codex_reviewer(&st, &t).unwrap();
    st.store.conn().execute("UPDATE threads SET status='working' WHERE id=?1", [&r.id]).unwrap();
    assert!(why().is_some_and(|w| w.contains("already under way")), "{:?}", why());
    stop_and_wait(&st, &r.id).await;
}

/// Codex that runs out of usage in the middle of its review, is signed out or isn't installed ends
/// its part: the tested review counts alone, and the worker's thread says why. Nothing waits for it.
#[tokio::test(flavor = "multi_thread")]
async fn a_codex_that_cannot_work_holds_nothing() {
    use std::os::unix::fs::PermissionsExt;
    for (case, error) in [("out of usage", "You've hit your usage limit"), ("signed out", "Not logged in"), ("not installed", "")] {
        let (d, st, t, head) = two_steps().await;
        let cli = d.path().join("codex-here");
        if error.is_empty() {
            fs::remove_file(&cli).unwrap();
        } else {
            let source = fs::read_to_string(fake("fake_codex_appserver.py")).unwrap();
            let broken = source.replace("if \"lose-me\" in text:", "if True:").replace("stream disconnected before completion", error);
            assert_ne!(source, broken);
            fs::write(&cli, broken).unwrap();
            fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
        }
        autopilot::advance(&st, &st.sink(), &t.id).await;
        let tester = council_reviewers(&st, &t).remove(0);
        tested(&d, &st, &tester, &head, "PASS").await;
        for _ in 0..5 {
            settle(&st, &t).await;
            for r in council_reviewers(&st, &t) { autopilot::advance(&st, &st.sink(), &r.id).await; }
        }
        let seen = format!("{case}: {:?}\n{:?}\n{:?}", council_reviewers(&st, &t).iter().map(|r| (r.number, r.status.clone(), r.error.clone())).collect::<Vec<_>>(), autopilot::history(&st, &t.id).unwrap(), texts(&st, &t.id));
        assert_eq!(st.store.thread(&t.id).unwrap().status, "done", "{seen}");
        assert!(texts(&st, &t.id).iter().any(|x| x.contains("Codex doesn't review")), "{seen}");
    }
}

/// Two steps whose tests passed while every slot here was busy, so Codex's review waits in the queue.
/// The last one is the thread in the slot.
async fn codex_queued() -> (tempfile::TempDir, Arc<AppState>, Thread, String, Thread, Thread) {
    let (d, st, t, head) = two_steps().await;
    autopilot::advance(&st, &st.sink(), &t.id).await;
    let tester = council_reviewers(&st, &t).remove(0);
    st.settings.write().unwrap().max_workers = 1;
    let busy = st.store.insert_thread(&t.project_id, "Busy", "Other work", "claude", &account(&st, BackendKind::Claude).id, None, "edit_in_worktree", "user", "worker", false).unwrap();
    st.store.conn().execute("UPDATE threads SET status='working' WHERE id=?1", [&busy.id]).unwrap();
    tested(&d, &st, &tester, &head, "PASS").await;
    cloud_autopilot_tests::eventually("Codex waits in the queue", || codex_reviewer(&st, &t).is_some_and(|r| r.status == "queued")).await;
    settle(&st, &t).await;
    let r = codex_reviewer(&st, &t).unwrap();
    assert_eq!(r.status, "queued", "{:?}", texts(&st, &t.id));
    (d, st, t, head, r, busy)
}

/// What the queue and the handoffs do over a few heartbeats.
async fn beats(st: &Arc<AppState>, t: &Thread) {
    for _ in 0..3 {
        queue::start_queued(st, &st.sink()).await;
        settle(st, t).await;
        for r in council_reviewers(st, t) { autopilot::advance(st, &st.sink(), &r.id).await; }
    }
}

fn free(st: &AppState, busy: &Thread) {
    st.store.conn().execute("UPDATE threads SET status='done' WHERE id=?1", [&busy.id]).unwrap();
}

fn counts_alone(st: &AppState, t: &Thread, head: &str, case: &str) {
    let seen = format!("{case}: {:?}\n{:?}", autopilot::history(st, &t.id).unwrap(), texts(st, &t.id));
    assert_eq!(st.store.thread(&t.id).unwrap().status, "done", "{seen}");
    assert!(!split_review::active(st, &t.id, head) && texts(st, &t.id).iter().any(|x| x.contains("Codex doesn't review")), "{seen}");
    assert!(council_reviewers(st, t).iter().all(|r| r.status != "queued"), "{seen}");
}

/// Codex's review waits for a slot, and by the time it could start, Codex can't: nothing waits for it.
#[tokio::test(flavor = "multi_thread")]
async fn a_queued_codex_that_cannot_work_any_more_holds_nothing() {
    for case in ["out of usage", "out while the slot is still busy", "taken off reviews", "taken off while the slot is still busy", "not installed"] {
        let (d, st, t, head, r, busy) = codex_queued().await;
        match case {
            "taken off reviews" | "taken off while the slot is still busy" => { crate::orchestration::save(&st.store, &json!({"scope": "project", "project_id": t.project_id, "policy": {"review_providers": ["claude"]}})).unwrap(); }
            "not installed" => fs::remove_file(d.path().join("codex-here")).unwrap(),
            _ => {
                st.store.conn().execute("DELETE FROM orchestration_usage", []).unwrap();
                weekly_left(&st, &account(&st, BackendKind::Codex), 0.);
            }
        }
        if !case.contains("still busy") { free(&st, &busy); }
        beats(&st, &t).await;
        counts_alone(&st, &t, &head, case);
        // In a free slot the launch itself may say no first.
        if !matches!(case, "not installed" | "taken off reviews") {
            assert!(texts(&st, &r.id).iter().any(|x| x.starts_with("Not started:")), "{case}: {:?}", texts(&st, &r.id));
        }
    }
}

/// With another Codex account that has usage, that one takes the review.
#[tokio::test(flavor = "multi_thread")]
async fn a_queued_codex_review_moves_to_another_account() {
    let (_d, st, t, head, r, busy) = codex_queued().await;
    let first = account(&st, BackendKind::Codex);
    let other = st.store.add_account(BackendKind::Codex, "Codex B", Some(Path::new("/tmp/codex-b-two-steps"))).unwrap();
    st.store.conn().execute("DELETE FROM orchestration_usage", []).unwrap();
    weekly_left(&st, &first, 0.);
    weekly_left(&st, &other, 90.);
    settle(&st, &t).await;
    let next = codex_reviewer(&st, &t).unwrap();
    assert!(next.id != r.id && next.account_id.as_deref() == Some(other.id.as_str()) && next.status == "queued", "{next:?}");
    assert_eq!(st.store.thread(&r.id).unwrap().status, "done");
    assert!(split_review::active(&st, &t.id, &head) && st.store.thread(&t.id).unwrap().status != "done");
    free(&st, &busy);
}

/// Waiting for a slot is no reason to go on without Codex, however long it takes. Another hold is, after
/// half an hour.
#[tokio::test(flavor = "multi_thread")]
async fn a_queued_codex_review_keeps_its_turn_but_no_other_hold_for_good() {
    let (_d, st, t, head, r, busy) = codex_queued().await;
    let later = || { st.store.conn().execute("UPDATE autopilot_actions SET created_at=created_at-93600000", []).unwrap(); };
    later();
    beats(&st, &t).await;
    assert!(st.store.thread(&r.id).unwrap().status == "queued" && split_review::active(&st, &t.id, &head));

    st.store.conn().execute_batch(&format!("CREATE TABLE IF NOT EXISTS queue_overtaken(id TEXT PRIMARY KEY); INSERT INTO queue_overtaken(id) VALUES('{}');", r.id)).unwrap();
    beats(&st, &t).await;
    assert!(st.store.thread(&r.id).unwrap().status == "queued" && split_review::active(&st, &t.id, &head), "it may pass");
    // Free again for a moment: the next hold gets its own half hour.
    st.store.conn().execute("DELETE FROM queue_overtaken", []).unwrap();
    later();
    settle(&st, &t).await;
    st.store.conn().execute("INSERT INTO queue_overtaken(id) VALUES(?1)", [&r.id]).unwrap();
    settle(&st, &t).await;
    assert!(split_review::active(&st, &t.id, &head));
    later();
    settle(&st, &t).await;
    counts_alone(&st, &t, &head, "held");
    free(&st, &busy);
}

/// A tester that waits in the queue for a Claude account without usage is replaced the ordinary way.
#[tokio::test(flavor = "multi_thread")]
async fn a_queued_tester_without_usage_ends_the_two_steps() {
    let (_d, st, t, head) = two_steps().await;
    autopilot::advance(&st, &st.sink(), &t.id).await;
    let tester = council_reviewers(&st, &t).remove(0);
    st.store.conn().execute("UPDATE threads SET status='queued', session_id=NULL WHERE id=?1", [&tester.id]).unwrap();
    weekly_left(&st, &account(&st, BackendKind::Claude), 0.);
    settle(&st, &t).await;
    assert_eq!(st.store.thread(&tester.id).unwrap().status, "done");
    assert!(!split_review::active(&st, &t.id, &head));
    let rs = council_reviewers(&st, &t);
    assert!(rs.iter().any(|r| r.id != tester.id && r.backend == "codex"), "{rs:?}");
}

/// Reminded once, it answered with a check-in and went on. It then has the time a working session has.
#[tokio::test(flavor = "multi_thread")]
async fn a_reminded_reviewer_that_answered_is_not_retired_after_half_an_hour() {
    let (d, st, t, head) = pushed().await;
    web(&d, &st, &head);
    weekly_left(&st, &account(&st, BackendKind::Codex), 1.);
    let (r, _) = spawn(&st, &t, review(&t, json!({}))).await.unwrap();
    let named = crate::projects::web_watch::public_id(&r);
    let after = async |minutes: i64| {
        super::cloud_autopilot_tests::minutes_pass(&st, &r, minutes);
        st.claude_polls.lock().unwrap().clear();
        autopilot::advance(&st, &st.sink(), &r.id).await;
    };
    let status = || st.store.thread(&r.id).unwrap().status;
    after(76).await;
    let asked = fs::read_to_string(d.path().join("followups")).unwrap_or_default().matches("haven't given a verdict").count();
    assert_eq!((asked, status().as_str()), (1, "cloud_pending"));
    fs::write(d.path().join("report"), format!("Council-Report: {named} 1 working: running the full proof")).unwrap();
    after(5).await;
    assert!(crate::projects::web_watch::last_words(&st.store, &r.id).unwrap().is_some_and(|(_, w)| w.contains("full proof")));
    after(29).await;
    assert_eq!(status(), "cloud_pending");
    after(2).await;
    assert_eq!(status(), "cloud_pending", "retired 31 minutes after a check-in");
}

/// A web reviewer pushed its report before a message, and Council reads it afterwards. Only a report
/// signed with that message's number passes the work; a failure counts either way.
#[tokio::test(flavor = "multi_thread")]
async fn a_web_pass_from_before_the_newest_message_does_not_count() {
    for (word, turn, counts) in [("PASS", 0, 0), ("PASS", 1, 1), ("FAIL", 0, 1)] {
        let (d, st, t, head) = pushed().await;
        web(&d, &st, &head);
        weekly_left(&st, &account(&st, BackendKind::Codex), 1.);
        let (r, _) = spawn(&st, &t, review(&t, json!({}))).await.unwrap();
        commit(&d, r.branch.as_deref().unwrap(), &"3".repeat(40), &format!("Review\n\n{}\nCOUNCIL_VERDICT: {word} {head}", claude_cloud::done_line(&r, turn)));
        crate::projects::send(st.clone(), st.sink(), &r.id, "Look at the migration too before you decide", "Coordinator").await.unwrap();
        autopilot::advance(&st, &st.sink(), &r.id).await;
        assert_eq!(verdicts(&st, &t).len(), counts, "{word} {turn}");
        assert_eq!(st.store.thread(&r.id).unwrap().status, if counts == 0 { "cloud_pending" } else { "done" }, "{word} {turn}");
    }
}

/// A web reviewer passes the commit and then fails it without saying how. It is asked once, and its failure
/// is kept as it is, also when it never answers.
#[tokio::test(flavor = "multi_thread")]
async fn a_web_reviewers_bare_failure_after_its_own_pass_is_kept() {
    for (own, then) in [(true, Some("FAIL")), (true, None), (false, Some("FAIL")), (false, Some("PASS")), (false, None)] {
        let case = format!("own {own}, {then:?}");
        let (d, st, t, head) = pushed().await;
        web(&d, &st, &head);
        weekly_left(&st, &account(&st, BackendKind::Codex), 1.);
        let (r, _) = spawn(&st, &t, review(&t, json!({}))).await.unwrap();
        crate::projects::delivery::enrol(&st.store, &t, &json!({"enrol": true})).unwrap();
        if own {
            st.settings.write().unwrap().autonomous_handoffs = true;
            st.store.conn().execute("UPDATE threads SET created_by='autopilot' WHERE id=?1", [&r.id]).unwrap();
            st.store.conn().execute("INSERT INTO autopilot_actions(thread_id,sha,action,detail,created_at,completed) VALUES(?1,?2,'review:1',?3,?4,1)", rusqlite::params![t.id, head, r.id, crate::store::now_ms()]).unwrap();
        }
        // Recorded while a message was on its way to it, so that it isn't marked done.
        st.store.add_item(&t.id, "review", "Review", "Fine.", Some(&json!({"passed": true, "branch": t.branch, "commit": head, "expected_sha": head,
            "by_thread": r.id, "by_account": r.account_id, "answer": "earlier"})), Some("passed"), None).unwrap();
        crate::projects::send(st.clone(), st.sink(), &r.id, "Look at the migration too before you decide", "Coordinator").await.unwrap();
        let says = |n: char, turn: i64, word: &str| commit(&d, r.branch.as_deref().unwrap(), &n.to_string().repeat(40), &format!("Review\n\n{}\nCOUNCIL_VERDICT: {word} {head}", claude_cloud::done_line(&r, turn)));
        let asked = || fs::read_to_string(d.path().join("followups")).unwrap_or_default().matches("Your verdict wasn't recorded").count();
        let passed = || verdicts(&st, &t).into_iter().map(|v| v.0 == "passed").collect::<Vec<_>>();
        let pass = async |minutes: i64| {
            super::cloud_autopilot_tests::minutes_pass(&st, &r, minutes);
            st.claude_polls.lock().unwrap().clear();
            autopilot::advance(&st, &st.sink(), &r.id).await;
        };
        let gate = async || crate::projects::review_gate(&st, &st.store.thread(&t.id).unwrap()).await.map(|_| ()).map_err(|e| format!("{e:#}"));
        assert_eq!(gate().await, Ok(()), "{case}");
        says('3', 1, "FAIL");
        pass(0).await;
        assert_eq!((passed(), gate().await.is_err(), st.store.thread(&r.id).unwrap().status.as_str()), (vec![true], true, "cloud_pending"), "{case}: {:?}",
            autopilot::history(&st, &r.id).unwrap().iter().map(|c| (c.action.clone(), c.completed)).collect::<Vec<_>>());
        for _ in 0..3 {
            if asked() > 0 { break; }
            pass(76).await;
        }
        assert_eq!((asked(), passed()), (1, vec![true]), "{case}");
        if let Some(word) = then { says('4', 2, word); }
        for _ in 0..4 { pass(200).await; }
        assert_eq!((asked(), passed()), (1, vec![true, false]), "{case}");
        assert!(gate().await.is_err(), "{case}");
        assert_eq!(st.store.thread(&r.id).unwrap().status, "done", "{case}: {:?}", autopilot::history(&st, &r.id).unwrap().iter().map(|c| (c.action.clone(), c.completed)).collect::<Vec<_>>());
    }
}

/// Without GitHub a web reviewer's silence says nothing: its report may be there already.
#[tokio::test(flavor = "multi_thread")]
async fn a_web_reviewer_is_not_given_up_while_github_is_away() {
    use std::os::unix::fs::PermissionsExt;
    let (d, st, t, head) = pushed().await;
    web(&d, &st, &head);
    weekly_left(&st, &account(&st, BackendKind::Codex), 1.);
    let (r, _) = spawn(&st, &t, review(&t, json!({}))).await.unwrap();
    autopilot::advance(&st, &st.sink(), &r.id).await;
    let (real, down) = (st.settings().gh_path.clone(), d.path().join("away"));
    fs::write(&down, "#!/bin/sh\necho 'error connecting to api.github.com' >&2\nexit 1\n").unwrap();
    fs::set_permissions(&down, fs::Permissions::from_mode(0o700)).unwrap();
    st.settings.write().unwrap().gh_path = down.display().to_string();
    commit(&d, r.branch.as_deref().unwrap(), &"3".repeat(40), &format!("Review\n\n{}\nCOUNCIL_VERDICT: FAIL {head}", claude_cloud::done_line(&r, 0)));
    for _ in 0..4 {
        super::cloud_autopilot_tests::minutes_pass(&st, &r, 600);
        autopilot::advance(&st, &st.sink(), &r.id).await;
    }
    assert_eq!(st.store.thread(&r.id).unwrap().status, "cloud_pending");
    st.settings.write().unwrap().gh_path = real;
    for _ in 0..2 { autopilot::advance(&st, &st.sink(), &r.id).await; }
    assert_eq!(verdicts(&st, &t), [("failed".to_string(), r.id.clone())]);
}

/// Cloud work is read on GitHub: only merges whose other side is in the base branch are no correction.
#[tokio::test(flavor = "multi_thread")]
async fn a_cloud_commit_that_only_takes_in_main_is_told_apart() {
    use crate::projects::corrections::{cause, Cause};
    let (d, st, t, _) = pushed().await;
    let sha = |c: &str| c.repeat(40);
    // b merges main into a, c adds a commit of its own, d merges another branch.
    let gh = d.path().join("gh-commits");
    fs::write(&gh, format!(r#"#!/bin/sh
case "$2" in
  */commits/{b}) echo "{a} {m}" ;;
  */commits/{c}) echo "{a}" ;;
  */commits/{dd}) echo "{a} {o}" ;;
  */compare/*...{m}) echo 0 ;;
  */compare/*...{o}) echo 3 ;;
  *) echo "HTTP 404" >&2; exit 1 ;;
esac
"#, a = sha("a"), b = sha("b"), c = sha("c"), dd = sha("d"), m = sha("e"), o = sha("f"))).unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&gh, fs::Permissions::from_mode(0o755)).unwrap();
    st.settings.write().unwrap().gh_path = gh.display().to_string();
    assert!(autopilot::claim(&st, &t.id, &sha("a"), "correct", Some("finding: F1")).unwrap());
    autopilot::complete(&st, &t.id, &sha("a"), "correct");
    for (head, is) in [("b", Cause::Base), ("c", Cause::Finding), ("d", Cause::Finding), ("9", Cause::Finding)] {
        assert_eq!(cause(&st, &t, &sha(head)).await.unwrap(), is, "{head}");
    }
}
