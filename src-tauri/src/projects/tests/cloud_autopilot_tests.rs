//! Autonomous handoffs for cloud workers: a Codex cloud worker's pushed commit is reviewed
//! locally, a failure goes back to the same cloud session, the corrected push is reviewed again,
//! and a pass marks it done. Claude Code cloud sessions follow the same path once their pushed head
//! carries their finish trailer or has stayed unchanged long enough.
use super::*;
use crate::store::{now_ms, CloudMonitor};
use std::fs;

fn completed_turn(st: &AppState, t: &Thread) {
    let monitor = CloudMonitor { state: "completed".into(), since: now_ms(), last_event: Some(now_ms()), ..Default::default() };
    st.store
        .conn()
        .execute(
            "UPDATE threads SET status='idle', cloud_monitor=?2 WHERE id=?1",
            rusqlite::params![t.id, serde_json::to_string(&monitor).unwrap()],
        )
        .unwrap();
}

/// Push a new commit to the worker's branch on the fake "GitHub" (a bare origin) and report it as
/// the branch head.
fn push(root: &Path, work: &Path, file: &str) -> String {
    fs::write(work.join(file), file).unwrap();
    git::git(work, &["add", "."]).unwrap();
    git::git(work, &["-c", "user.name=W", "-c", "user.email=w@example.invalid", "commit", "-qm", file]).unwrap();
    git::git(work, &["push", "-q", "origin", "HEAD:refs/heads/codex/work"]).unwrap();
    let sha = git::git(work, &["rev-parse", "HEAD"]).unwrap().trim().to_string();
    fs::write(root.join("head"), &sha).unwrap();
    sha
}

/// Handoffs only drive workers started after the setting was turned on; the fixture starts its
/// worker first, so turn the setting on and count the worker as started afterwards.
pub(super) fn enable_handoffs(st: &AppState, t: &Thread) {
    st.settings.write().unwrap().autonomous_handoffs = true;
    autopilot::sync_enabled(st);
    std::thread::sleep(std::time::Duration::from_millis(2));
    st.store.conn().execute("UPDATE threads SET started_at=?2 WHERE id=?1", rusqlite::params![t.id, now_ms()]).unwrap();
}

pub(super) fn reviewers(st: &AppState, t: &Thread) -> Vec<Thread> {
    st.store.threads(Some(&t.project_id)).unwrap().into_iter().filter(|r| autopilot::review_target(st, r).as_deref() == Some(t.id.as_str())).collect()
}

/// `record_review` also hands the verdict on in the background, so a step may finish just after
/// the test's own pass returns.
pub(super) async fn eventually(what: &str, mut ready: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !ready() {
        assert!(std::time::Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

/// The fake launcher fails a reviewer's launch (or reminder) in the background. Landing after the test's own
/// verdict, that failure would count as a dead reviewer and start another.
async fn launch_settled(st: &AppState, r: &Thread) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while crate::projects::is_running(st, &r.id).await {
        assert!(std::time::Instant::now() < deadline, "the reviewer's launch never ended");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

async fn verdict(st: &Arc<AppState>, reviewer: &Thread, t: &Thread, sha: &str, passed: bool, summary: &str) {
    let grant = crate::mcp::Grant { owner: crate::mcp::Owner::Worker, thread_id: reviewer.id.clone(), project_id: t.project_id.clone() };
    let args = json!({"id":t.id, "passed":passed, "summary":summary, "expected_sha":sha});
    crate::mcp::tools::call(st, &grant, "record_review", &args).await.unwrap();
}

/// Cloud first: a Codex cloud worker's pushed commit is reviewed by a read-only Codex cloud task
/// on another account. Its `COUNCIL_VERDICT` line is recorded for the exact commit, a verdict
/// naming another commit is ignored, and a pass completes the worker. Nothing runs here.
#[tokio::test(flavor = "multi_thread")]
async fn codex_cloud_worker_is_reviewed_in_the_cloud() {
    let (d, mut st, sink, t) = delivered_cloud_fixture(BackendKind::Codex).await;
    let root = d.path();
    // Codex cloud launches go to the fake launcher, as in the overflow tests.
    Arc::get_mut(&mut st).unwrap().selftest = Some("offline-cloud-queue".into());
    let p = st.store.project(&t.project_id).unwrap();
    let mut config = project_input(&p);
    config.worker_tools.codex_cloud_env = "frozen".into();
    st.store.update_project(&p.id, &config).unwrap();
    {
        let mut s = st.settings.write().unwrap();
        s.notifications = false;
        s.cloud_first = true;
        s.codex_path = s.claude_path.clone();
    }
    // A second Codex account, so the reviewer isn't the author's account.
    fs::create_dir_all(root.join("codex-reviewer")).unwrap();
    let second = st.store.add_account(BackendKind::Codex, "Codex reviewer", Some(&root.join("codex-reviewer"))).unwrap();
    let repo = root.join("repo");
    let origin = root.join("origin.git");
    git::git(root, &["init", "-q", "--bare", "-b", "main", origin.to_str().unwrap()]).unwrap();
    git::git(&repo, &["remote", "add", "origin", origin.to_str().unwrap()]).unwrap();
    git::git(&repo, &["push", "-q", "origin", "main"]).unwrap();
    let work = root.join("cloud");
    git::git(root, &["clone", "-q", origin.to_str().unwrap(), work.to_str().unwrap()]).unwrap();
    fs::write(root.join("comparison"), "1").unwrap();
    enable_handoffs(&st, &t);

    let head = push(root, &work, "feature");
    completed_turn(&st, &t);
    autopilot::advance(&st, &sink, &t.id).await;
    let started = reviewers(&st, &t);
    assert_eq!(started.len(), 1, "{:?}", autopilot::history(&st, &t.id));
    let r = st.store.thread(&started[0].id).unwrap();
    assert!(r.cloud && r.backend == "codex" && r.profile == "read_only", "{r:?}");
    assert_eq!(r.account_id.as_deref(), Some(second.id.as_str()), "never the author's account when another exists");
    assert!(r.task.contains(&head) && r.task.contains("COUNCIL_VERDICT"), "{}", r.task);
    assert!(git::git(&repo, &["rev-parse", &format!("refs/council/review/{}/head", t.id)]).is_err(), "nothing is fetched here");
    let brief = crate::projects::cloud::brief(&st.store.project(&t.project_id).unwrap(), &r, "").unwrap();
    assert!(brief.contains("read-only review") && brief.contains("Never commit, push"), "{brief}");

    launch_settled(&st, &r).await;
    // The fake launcher leaves no receipt: pin the reviewer's cloud task as a real launch would.
    if r.session_id.is_none() {
        let _ = st.store.begin_cloud_dispatch(&r.id);
        st.store.pin_codex_session(&r.id, r.generation, "cloud-review-1").unwrap();
    }
    let r = st.store.thread(&r.id).unwrap();
    // A verdict for another commit counts for nothing.
    let other = "b".repeat(40);
    st.store.add_item(&r.id, "assistant", "Codex", &format!("Looks fine.\nCOUNCIL_VERDICT: PASS {other}"), None, None, None).unwrap();
    completed_turn(&st, &r);
    autopilot::advance(&st, &sink, &r.id).await;
    assert!(!st.store.items(&t.id, None).unwrap().iter().any(|i| i.kind == "review"));
    // The reviewer was reminded, which starts another background launch.
    launch_settled(&st, &r).await;

    // Its pull request is already open at this commit, in a repository that merges by `cleared`.
    for (file, content) in [("race", "stable"), ("created", "codex/work"), ("uses-cleared", ""), ("readied", "")] {
        fs::write(root.join(file), content).unwrap();
    }
    st.store.conn().execute("UPDATE threads SET pr_url='https://github.com/org/demo/pull/7' WHERE id=?1", [&t.id]).unwrap();
    // The reminder reached the task. The verdict for the reviewed commit is recorded and completes the worker.
    st.store.conn().execute("UPDATE thread_items SET status='cloud_sent' WHERE thread_id=?1 AND kind='user'", [&r.id]).unwrap();
    st.store.add_item(&r.id, "assistant", "Codex", &format!("Built and ran the tests.\nCOUNCIL_VERDICT: PASS {head}"), None, None, None).unwrap();
    completed_turn(&st, &r);
    autopilot::advance(&st, &sink, &r.id).await;
    let reviews: Vec<_> = st.store.items(&t.id, None).unwrap().into_iter().filter(|i| i.kind == "review").collect();
    assert_eq!(reviews.len(), 1, "{reviews:?}");
    assert_eq!(reviews[0].data.as_ref().unwrap()["expected_sha"], head.as_str());
    assert_eq!(reviews[0].data.as_ref().unwrap()["by_thread"], r.id.as_str());
    eventually("the worker to be done", || st.store.thread(&t.id).unwrap().status == "done").await;
    assert_eq!(fs::read_to_string(root.join("label-writes")).unwrap(), format!("POST {head}\n"), "cleared once, by the pass itself");
    // Recorded once, even when the same turn is read again.
    autopilot::advance(&st, &sink, &r.id).await;
    assert_eq!(st.store.items(&t.id, None).unwrap().iter().filter(|i| i.kind == "review").count(), 1);
}

#[test]
fn cloud_verdict_lines_are_parsed_strictly() {
    use crate::projects::cloud::{parse_verdict, Outcome};
    let sha = "a".repeat(40);
    assert_eq!(parse_verdict(&format!("ok\nCOUNCIL_VERDICT: PASS {sha}")), Some((Outcome::Pass, sha.clone())));
    assert_eq!(parse_verdict(&format!("COUNCIL_VERDICT: FAIL `{sha}`\n")), Some((Outcome::Fail, sha.clone())));
    assert_eq!(parse_verdict(&format!("COUNCIL_VERDICT: BLOCKED {sha}")), Some((Outcome::Blocked, sha.clone())));
    // The last verdict line wins.
    assert_eq!(parse_verdict(&format!("COUNCIL_VERDICT: FAIL {sha}\nCOUNCIL_VERDICT: PASS {sha}")), Some((Outcome::Pass, sha.clone())));
    // Quoted text after the verdict line can't flip it: only the last line counts.
    assert_eq!(parse_verdict(&format!("COUNCIL_VERDICT: FAIL {sha}\nquoted text")), None);
    for bad in ["no verdict", "COUNCIL_VERDICT: PASS", "COUNCIL_VERDICT: MAYBE aaaa", "COUNCIL_VERDICT: PASS abc123"] {
        assert_eq!(parse_verdict(bad), None, "{bad}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn codex_cloud_worker_is_reviewed_corrected_and_completed() {
    let (d, st, sink, t) = delivered_cloud_fixture(BackendKind::Codex).await;
    let root = d.path();
    // Local reviewers stay in their turn until the test records their verdicts.
    let quiet = root.join("quiet-reviewer");
    fs::write(&quiet, "#!/bin/sh\nexec sleep 30\n").unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&quiet, fs::Permissions::from_mode(0o700)).unwrap();
        let mut s = st.settings.write().unwrap();
        s.notifications = false;
        s.claude_path = quiet.display().to_string();
        // The fallback when no cloud reviewer can run: a local reviewer on the fetched commit.
        s.cloud_first = false;
    }
    // The project's local clone and the fake GitHub it fetches from.
    let repo = root.join("repo");
    let origin = root.join("origin.git");
    git::git(root, &["init", "-q", "--bare", "-b", "main", origin.to_str().unwrap()]).unwrap();
    git::git(&repo, &["remote", "add", "origin", origin.to_str().unwrap()]).unwrap();
    git::git(&repo, &["push", "-q", "origin", "main"]).unwrap();
    let work = root.join("cloud");
    git::git(root, &["clone", "-q", origin.to_str().unwrap(), work.to_str().unwrap()]).unwrap();
    fs::write(root.join("comparison"), "1").unwrap();
    enable_handoffs(&st, &t);

    // Still working remotely: nothing happens even with a pushed checkpoint.
    let first = push(root, &work, "checkpoint");
    autopilot::advance(&st, &sink, &t.id).await;
    assert!(reviewers(&st, &t).is_empty(), "a running cloud turn is never reviewed");

    // The remote turn completes: one local read-only reviewer on the exact pushed commit.
    completed_turn(&st, &t);
    autopilot::advance(&st, &sink, &t.id).await;
    autopilot::advance(&st, &sink, &t.id).await;
    let started = reviewers(&st, &t);
    assert_eq!(started.len(), 1, "exactly one reviewer: {:?} {:?}", started.iter().map(|r| (&r.status, &r.error)).collect::<Vec<_>>(), autopilot::history(&st, &t.id));
    let r1 = &started[0];
    assert!(!r1.cloud && r1.profile == "read_only", "the reviewer runs locally and read-only");
    assert!(r1.task.contains(&first), "{}", r1.task);
    let fetched = git::git(&repo, &["rev-parse", &format!("refs/council/review/{}/head", t.id)]).unwrap();
    assert_eq!(fetched.trim(), first, "the reviewed commit is in the local repository");

    // A failure goes back to the same cloud session as a queued follow-up.
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    st.workers.lock().await.insert(t.id.clone(), worker::Registration::fixture(t.generation, tx));
    verdict(&st, r1, &t, &first, false, "The parser drops trailing input.").await;
    autopilot::advance(&st, &sink, &t.id).await;
    autopilot::advance(&st, &sink, &t.id).await;
    let asked = || st.store.items(&t.id, None).unwrap().iter().any(|i| i.text.contains("independent review of your commit"));
    eventually("the correction request", asked).await;
    let followups: Vec<_> = st.store.items(&t.id, None).unwrap().into_iter().filter(|i| i.text.contains("independent review of your commit")).collect();
    assert_eq!(followups.len(), 1, "one correction request");
    assert!(followups[0].text.contains("drops trailing input") && followups[0].text.contains("push to `codex/work`"), "{}", followups[0].text);
    assert!(followups[0].status.as_deref().is_some_and(|s| s.starts_with("cloud_")), "{:?}", followups[0].status);
    st.workers.lock().await.remove(&t.id);

    // While the correction is still queued for the cloud session, a completed turn is not
    // settled: the queued follow-up starts a new turn, so nothing is reviewed or completed.
    let second = push(root, &work, "fix");
    completed_turn(&st, &t);
    autopilot::advance(&st, &sink, &t.id).await;
    assert_eq!(reviewers(&st, &t).len(), 1, "a pending follow-up holds the handoff");

    // The follow-up is delivered and its turn completes: the corrected push is reviewed again by
    // a fresh reviewer and its pass completes the worker.
    st.store.conn().execute("UPDATE thread_items SET status='cloud_sent' WHERE id=?1", [&followups[0].id]).unwrap();
    completed_turn(&st, &t);
    autopilot::advance(&st, &sink, &t.id).await;
    let started = reviewers(&st, &t);
    assert_eq!(started.len(), 2, "a fresh reviewer for the corrected commit");
    let r2 = started.iter().find(|r| r.id != r1.id).unwrap();
    assert!(r2.task.contains(&second));
    verdict(&st, r2, &t, &second, true, "Checked the parser and its tests.").await;
    autopilot::advance(&st, &sink, &t.id).await;
    eventually("the worker to be done", || st.store.thread(&t.id).unwrap().status == "done").await;
    let history = autopilot::history(&st, &t.id).unwrap();
    assert_eq!(history.iter().filter(|c| c.action == "correct").count(), 1);
    assert!(history.iter().any(|c| c.sha == second && c.action == "done"));
}

/// A delivered Claude cloud worker with handoffs and cloud first on, a Codex account to review it
/// in the cloud through the fake launcher, and a pushed head on the fake GitHub.
pub(super) async fn claude_fixture() -> (tempfile::TempDir, Arc<AppState>, Sink, Thread) {
    let (d, mut st, sink, t) = delivered_cloud_fixture(BackendKind::Claude).await;
    Arc::get_mut(&mut st).unwrap().selftest = Some("offline-cloud-queue".into());
    let p = st.store.project(&t.project_id).unwrap();
    let mut config = project_input(&p);
    config.worker_tools.codex_cloud_env = "frozen".into();
    st.store.update_project(&p.id, &config).unwrap();
    {
        let mut s = st.settings.write().unwrap();
        s.notifications = false;
        s.cloud_first = true;
        s.codex_path = s.claude_path.clone();
    }
    assert_eq!(t.status, "cloud_pending", "{t:?}");
    fs::write(d.path().join("comparison"), "ahead").unwrap();
    enable_handoffs(&st, &t);
    let t = st.store.thread(&t.id).unwrap();
    (d, st, sink, t)
}

/// Pin a cloud reviewer's task as a real launch would and give it a verdict line for `sha`.
pub(super) async fn cloud_verdict(st: &Arc<AppState>, sink: &Sink, r: &Thread, sha: &str, passed: bool) {
    cloud_says(st, sink, r, sha, if passed { "PASS" } else { "FAIL" }, "Checked it.").await;
}

async fn cloud_says(st: &Arc<AppState>, sink: &Sink, r: &Thread, sha: &str, word: &str, text: &str) {
    launch_settled(st, r).await;
    if r.session_id.is_none() {
        let _ = st.store.begin_cloud_dispatch(&r.id);
        st.store.pin_codex_session(&r.id, r.generation, &format!("cloud-review-{}", &sha[..6])).unwrap();
    }
    let r = st.store.thread(&r.id).unwrap();
    st.store.add_item(&r.id, "assistant", "Codex", &format!("{text}\nCOUNCIL_VERDICT: {word} {sha}"), None, None, None).unwrap();
    completed_turn(st, &r);
    autopilot::advance(st, sink, &r.id).await;
}

/// A web session's push moves nothing Council stores, so only GitHub can say that the reviewed
/// commit was replaced while its lost review was being looked at.
#[tokio::test(flavor = "multi_thread")]
async fn a_lost_review_of_a_replaced_web_session_commit_is_not_reported() {
    let (d, st, sink, t) = claude_fixture().await;
    let root = d.path();
    fs::write(root.join("head"), "c".repeat(40)).unwrap();
    fs::write(root.join("message"), format!("Finish the task\n\n{}\n", claude_cloud::done_line(&t, 0))).unwrap();
    autopilot::advance(&st, &sink, &t.id).await;
    let r = reviewers(&st, &t).remove(0);
    launch_settled(&st, &r).await;
    if r.session_id.is_none() {
        let _ = st.store.begin_cloud_dispatch(&r.id);
        let _ = st.store.pin_codex_session(&r.id, r.generation, "cloud-review-lost");
    }
    let old = now_ms() - 100 * 60_000;
    let monitor = CloudMonitor { state: "unknown".into(), disconnected: true, since: old, last_event: Some(old), ..Default::default() };
    st.store.conn().execute(
        "UPDATE threads SET status='working', started_at=?3, updated_at=?3, cloud_monitor=?2 WHERE id=?1",
        rusqlite::params![r.id, serde_json::to_string(&monitor).unwrap(), old],
    ).unwrap();
    st.store.conn().execute("UPDATE autopilot_actions SET created_at=?2 WHERE thread_id=?1 AND action LIKE 'review:%'", rusqlite::params![t.id, old]).unwrap();
    let reported = || autopilot::history(&st, &t.id).unwrap().iter().any(|c| c.action.starts_with("lost"));

    fs::write(root.join("next-head"), "d".repeat(40)).unwrap();
    fs::write(root.join("message"), "checkpoint").unwrap();
    autopilot::advance(&st, &sink, &t.id).await;
    assert!(!root.join("next-head").exists(), "the push landed after the first read");
    assert!(!reported(), "{:?}", autopilot::history(&st, &t.id));

    // The same lost review is given up while its commit is still the head.
    fs::write(root.join("head"), "c".repeat(40)).unwrap();
    autopilot::advance(&st, &sink, &t.id).await;
    assert!(reported(), "{:?}", autopilot::history(&st, &t.id));
}

/// A Claude web session has no end of turn: a pushed checkpoint waits, the commit carrying the
/// session's `Council-Done` trailer is reviewed in the cloud, a failure goes back to the same web
/// session (and holds that head), and the marked fix passes and completes the worker.
#[tokio::test(flavor = "multi_thread")]
async fn claude_cloud_worker_is_reviewed_once_it_marks_its_finish() {
    let (d, st, sink, t) = claude_fixture().await;
    let root = d.path();
    let (first, second) = ("c".repeat(40), "d".repeat(40));

    // A checkpoint: pushed, but not marked and not quiet for long.
    fs::write(root.join("head"), &first).unwrap();
    autopilot::advance(&st, &sink, &t.id).await;
    assert!(reviewers(&st, &t).is_empty(), "a checkpoint is never reviewed");

    // Marked finished: one cloud reviewer on that exact commit.
    fs::write(root.join("message"), format!("Finish the task\n\n{}\n", claude_cloud::done_line(&t, 0))).unwrap();
    autopilot::advance(&st, &sink, &t.id).await;
    let started = reviewers(&st, &t);
    assert_eq!(started.len(), 1, "{:?}", autopilot::history(&st, &t.id));
    let r1 = st.store.thread(&started[0].id).unwrap();
    assert!(r1.cloud && r1.backend == "codex" && r1.task.contains(&first), "{r1:?}");

    // A failed verdict goes to the web session as a follow-up that asks for the trailer again.
    cloud_verdict(&st, &sink, &r1, &first, false).await;
    let asked = || st.store.items(&t.id, None).unwrap().into_iter().filter(|i| i.text.contains("independent review of your commit")).collect::<Vec<_>>();
    autopilot::advance(&st, &sink, &t.id).await;
    if asked().is_empty() {
        let items: Vec<_> = st.store.items(&t.id, None).unwrap().into_iter().map(|i| (i.kind, i.text)).collect();
        panic!("no correction: {:?}\n{items:?}", autopilot::history(&st, &t.id));
    }
    let followups = asked();
    assert_eq!(followups.len(), 1, "one correction request");
    // The trailer goes only to the session, with this message's own number.
    assert!(!followups[0].text.contains("Council-Done"), "{}", followups[0].text);
    eventually("the delivery", || root.join("followups").exists()).await;
    let sent = fs::read_to_string(root.join("followups")).unwrap();
    assert!(sent.contains(&format!("`{}`", claude_cloud::done_line(&t, 1))), "{sent}");
    assert_eq!(st.store.thread(&t.id).unwrap().status, "cloud_pending");
    assert!(!autopilot::history(&st, &t.id).unwrap().iter().any(|c| c.action == "escalate"), "waiting for the fix is not an escalation");

    // A fix that repeats the launch's trailer may predate the correction.
    fs::write(root.join("head"), &second).unwrap();
    autopilot::advance(&st, &sink, &t.id).await;
    assert_eq!(reviewers(&st, &t).len(), 1, "an old finish");

    // The marked fix is reviewed by a fresh reviewer, and its pass completes the worker.
    let second = "e".repeat(40);
    fs::write(root.join("head"), &second).unwrap();
    fs::write(root.join("message"), claude_cloud::done_line(&t, 1)).unwrap();
    autopilot::advance(&st, &sink, &t.id).await;
    let started = reviewers(&st, &t);
    assert_eq!(started.len(), 2, "{:?}", autopilot::history(&st, &t.id));
    let r2 = started.into_iter().find(|r| r.id != r1.id).unwrap();
    assert!(r2.task.contains(&second));
    cloud_verdict(&st, &sink, &r2, &second, true).await;
    autopilot::advance(&st, &sink, &t.id).await;
    eventually("the worker to be done", || st.store.thread(&t.id).unwrap().status == "done").await;
    assert!(autopilot::history(&st, &t.id).unwrap().iter().any(|c| c.sha == second && c.action == "done"));
}

/// A reviewer whose container lacks the tools: the commit is neither passed nor sent back, no second
/// reviewer meets the same container, the user is told once, and a later pass still completes it.
#[tokio::test(flavor = "multi_thread")]
async fn a_reviewer_without_its_tools_blocks_the_review_not_the_work() {
    let (d, st, sink, t) = claude_fixture().await;
    let head = "c".repeat(40);
    fs::write(d.path().join("head"), &head).unwrap();
    fs::write(d.path().join("message"), format!("Finish the task\n\n{}\n", claude_cloud::done_line(&t, 0))).unwrap();
    autopilot::advance(&st, &sink, &t.id).await;
    let r = reviewers(&st, &t).remove(0);
    cloud_says(&st, &sink, &r, &head, "BLOCKED", "Missing: cargo, xvfb-run.").await;
    for _ in 0..3 {
        autopilot::advance(&st, &sink, &r.id).await;
        autopilot::advance(&st, &sink, &t.id).await;
    }
    eventually("the blocked reviewer to be finished", || st.store.thread(&r.id).unwrap().status == "done").await;
    autopilot::advance(&st, &sink, &t.id).await;
    let steps = autopilot::history(&st, &t.id).unwrap();
    let told: Vec<_> = steps.iter().filter(|c| c.action == "escalate").collect();
    assert_eq!(told.len(), 1, "{steps:?}");
    assert!(told[0].detail.as_deref().unwrap().contains("Missing: cargo, xvfb-run."), "{told:?}");
    assert!(!steps.iter().any(|c| c.action == "correct"), "no correction is used up");
    assert_eq!(reviewers(&st, &t).len(), 1, "no second reviewer in the same environment");
    assert!(!autopilot::history(&st, &r.id).unwrap().iter().any(|c| c.action == "remind"), "a blocked reviewer gave its answer");
    assert!(!st.store.items(&t.id, None).unwrap().iter().any(|i| i.kind == "review"), "it is no verdict");
    assert_ne!(st.store.thread(&t.id).unwrap().status, "done");

    // The environment is fixed and the same reviewer finishes the review of the same commit.
    cloud_verdict(&st, &sink, &r, &head, true).await;
    autopilot::advance(&st, &sink, &t.id).await;
    eventually("the worker to be done", || st.store.thread(&t.id).unwrap().status == "done").await;
}

/// Finishing a reviewer stops it before it is marked done, and a restart can come in between. One that
/// already said it is blocked gets no further turn in the same environment.
#[tokio::test(flavor = "multi_thread")]
async fn a_blocked_reviewer_found_stopped_is_not_resumed() {
    let (d, st, sink, t) = claude_fixture().await;
    let head = "c".repeat(40);
    fs::write(d.path().join("head"), &head).unwrap();
    fs::write(d.path().join("message"), format!("Finish the task\n\n{}\n", claude_cloud::done_line(&t, 0))).unwrap();
    autopilot::advance(&st, &sink, &t.id).await;
    let r = reviewers(&st, &t).remove(0);
    cloud_says(&st, &sink, &r, &head, "BLOCKED", "Missing: cargo.").await;
    eventually("the blocked reviewer to be finished", || st.store.thread(&r.id).unwrap().status == "done").await;
    st.store.conn().execute("UPDATE threads SET status='stopped' WHERE id=?1", [&r.id]).unwrap();
    autopilot::advance(&st, &sink, &r.id).await;
    let steps = autopilot::history(&st, &r.id).unwrap();
    assert!(!steps.iter().any(|c| c.action == "resume"), "{steps:?}");
}

/// A queued worker with its own files, in a project where three workers may run at once.
pub(super) fn queued_behind(st: &Arc<AppState>, t: &Thread) -> Thread {
    use crate::orchestration::dispatch;
    let w = st.store.create_thread(&t.project_id, "Next", "task", "claude", "a", None, "edit_in_worktree", "user").unwrap();
    dispatch::attach(&st.store, &w, &serde_json::json!({"files": ["docs/next.md"]})).unwrap();
    st.store.set_thread_status(&w.id, "queued", None).unwrap();
    parallel(st, t, 3);
    st.store.thread(&w.id).unwrap()
}

fn parallel(st: &AppState, t: &Thread, limit: u64) {
    crate::orchestration::ipc::set_state(st, serde_json::json!({"scope":"project","project_id":t.project_id,"policy":{"max_parallel":limit}})).unwrap();
}

/// Move everything recorded about this session into the past, and keep handoffs on since before it.
fn hours_pass(st: &AppState, t: &Thread, hours: i64) {
    minutes_pass(st, t, hours * 60);
}

pub(super) fn minutes_pass(st: &AppState, t: &Thread, minutes: i64) {
    let c = st.store.conn();
    let by = minutes * 60_000;
    c.execute("UPDATE autopilot_actions SET created_at=created_at-?2 WHERE thread_id IN (?1,'')", rusqlite::params![t.id, by]).unwrap();
    c.execute("UPDATE thread_items SET created_at=created_at-?2 WHERE thread_id=?1", rusqlite::params![t.id, by]).unwrap();
    c.execute("UPDATE threads SET started_at=started_at-?2 WHERE id=?1", rusqlite::params![t.id, by]).unwrap();
}

/// A Claude web session is `cloud_pending` until it is marked done. It holds its planner slot and
/// files until it marks its push finished. A message to it counts as work again.
#[tokio::test(flavor = "multi_thread")]
async fn a_finished_claude_session_releases_its_slot_and_files() {
    use crate::orchestration::dispatch;
    let (d, st, sink, t) = claude_fixture().await;
    let waiting = queued_behind(&st, &t);
    let hold = || dispatch::hold(&st, &waiting).unwrap();

    // Working: it takes a slot, and its undeclared files cover the whole tree. A checkpoint is
    // still work.
    parallel(&st, &t, 1);
    assert_eq!(hold().as_deref(), Some("parallel_limit"));
    parallel(&st, &t, 3);
    fs::write(d.path().join("head"), "c".repeat(40)).unwrap();
    autopilot::advance(&st, &sink, &t.id).await;
    assert_eq!(hold().as_deref(), Some("file_conflict"));

    // Finished: it holds nothing while Council has it reviewed.
    fs::write(d.path().join("message"), claude_cloud::done_line(&t, 0)).unwrap();
    autopilot::advance(&st, &sink, &t.id).await;
    launch_settled(&st, &reviewers(&st, &t)[0]).await;
    assert_eq!(hold(), None);

    // A message puts it back to work, unless it never arrived. Retrying that one keeps its old
    // receipt, but the work starts at the retry.
    hours_pass(&st, &t, 5);
    let token = uuid::Uuid::new_v4().to_string();
    st.store.add_item(&t.id, "user", "Council", "Fix this", None, Some("failed"), Some(&format!("send-{token}"))).unwrap();
    hours_pass(&st, &t, 1);
    assert_eq!(hold(), None);
    send_with(st.clone(), sink.clone(), &t.id, "Fix this", "Council", &[], t.account_id.as_deref(), Some(&token)).await.unwrap();
    assert_eq!(hold().as_deref(), Some("file_conflict"));
}

/// Hours without a push are silence only once the branch was read again. Council may have been
/// closed, or GitHub unreachable, while the session kept pushing. Silence is still no proof that
/// the session ended, so the files it is known to write stay reserved, but it no longer takes a slot.
#[tokio::test(flavor = "multi_thread")]
async fn a_claude_session_is_silent_only_after_its_branch_was_read() {
    use crate::orchestration::dispatch;
    let (d, st, sink, t) = claude_fixture().await;
    let waiting = queued_behind(&st, &t);
    let hold = || dispatch::hold(&st, &waiting).unwrap();
    let head = |c: &str| fs::write(d.path().join("head"), c.repeat(40)).unwrap();

    head("c");
    autopilot::advance(&st, &sink, &t.id).await;
    hours_pass(&st, &t, 5);
    assert_eq!(hold().as_deref(), Some("file_conflict"), "nothing read since");
    head("d");
    autopilot::advance(&st, &sink, &t.id).await;
    assert_eq!(hold().as_deref(), Some("file_conflict"), "it pushed meanwhile");

    // With nothing on GitHub at all, it is silent from the first read hours after the launch.
    st.store.conn().execute("DELETE FROM autopilot_actions WHERE thread_id=?1", [&t.id]).unwrap();
    hours_pass(&st, &t, 5);
    let active = || autopilot::web_session_active(&st.store, &st.store.thread(&t.id).unwrap()).unwrap();
    assert!(active());
    autopilot::web_session_read(&st.store, &t.id, None).unwrap();
    assert!(!active());
    parallel(&st, &t, 1);
    assert_eq!(hold(), None, "it declared nothing and pushed nothing");
    dispatch::attach(&st.store, &t, &serde_json::json!({"files": ["docs"]})).unwrap();
    assert_eq!(hold().as_deref(), Some("file_conflict"));

    // It owes work, so nobody is asked to clear that.
    let said = || st.store.items(&t.id, None).unwrap().iter().filter(|i| i.text.contains("keeps its files reserved")).count();
    assert_eq!(said(), 0);
    fs::remove_file(d.path().join("head")).unwrap();
    for _ in 0..3 {
        autopilot::advance(&st, &sink, &t.id).await;
    }
    assert_eq!(said(), 0, "it is asked and replaced instead (see web_watch_tests)");
}

/// Council reads what a branch changed together with its head, once per head. A session that goes
/// silent then holds just that.
#[tokio::test(flavor = "multi_thread")]
async fn a_silent_session_holds_the_files_its_branch_changed() {
    use crate::orchestration::dispatch;
    let (d, st, sink, t) = claude_fixture().await;
    let waiting = queued_behind(&st, &t);
    let hold = || dispatch::hold(&st, &waiting).unwrap();
    let read = |head: &str, files: &str| {
        fs::write(d.path().join("head"), head.repeat(40)).unwrap();
        fs::write(d.path().join("files"), files).unwrap();
        autopilot::advance(&st, &sink, &t.id)
    };
    let changed = || autopilot::changed_files(&st.store, &t.id).unwrap().unwrap();
    // A name that can't be a reservation stands for its folder, and never for the project.
    read("c", "src/a.rs\nsrc/routes/[id]/page.ts\n[top].ts\n").await;
    assert_eq!(changed(), ["src/a.rs", "src/routes"]);
    assert_eq!(hold().as_deref(), Some("file_conflict"), "it may still write anything");
    minutes_pass(&st, &t, 4 * 60);
    st.store.conn().execute("UPDATE autopilot_actions SET created_at=created_at+4*3600000 WHERE thread_id=?1 AND action IN ('read','heard')", [&t.id]).unwrap();
    assert_eq!(hold(), None);
    // The same head isn't listed again.
    read("c", "docs/next.md\n").await;
    assert_eq!(changed(), ["src/a.rs", "src/routes"]);
    read("d", "docs/next.md\n").await;
    assert_eq!(changed(), ["docs/next.md"]);
}

/// A finished session often forgets the finish line. Council asks it once, and reviews the push an
/// hour after the question when nothing comes back.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_that_forgot_its_finish_line_is_asked_once() {
    let (d, st, sink, t) = claude_fixture().await;
    let asked = || st.store.items(&t.id, None).unwrap().iter().filter(|i| i.kind == "user" && i.text.contains("no finish line")).count();
    let pass = |minutes: i64| {
        minutes_pass(&st, &t, minutes);
        autopilot::advance(&st, &sink, &t.id)
    };
    fs::write(d.path().join("head"), "e".repeat(40)).unwrap();
    autopilot::advance(&st, &sink, &t.id).await;
    pass(15).await;
    assert_eq!(asked(), 0);
    pass(10).await;
    pass(30).await;
    assert_eq!(asked(), 1);
    assert!(reviewers(&st, &t).is_empty());
    pass(40).await;
    assert_eq!((asked(), reviewers(&st, &t).len()), (1, 1), "{:?}", autopilot::history(&st, &t.id));

    // One that answers is reviewed at once.
    let (d, st, sink, t) = claude_fixture().await;
    fs::write(d.path().join("head"), "e".repeat(40)).unwrap();
    autopilot::advance(&st, &sink, &t.id).await;
    minutes_pass(&st, &t, 25);
    autopilot::advance(&st, &sink, &t.id).await;
    fs::write(d.path().join("head"), "f".repeat(40)).unwrap();
    fs::write(d.path().join("message"), claude_cloud::done_line(&t, 1)).unwrap();
    autopilot::advance(&st, &sink, &t.id).await;
    assert_eq!(reviewers(&st, &t).len(), 1, "{:?}", autopilot::history(&st, &t.id));
}

/// A message just before the quiet period ends restarts it: the session is working on that.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_restarts_a_claude_sessions_quiet_period() {
    let (d, st, sink, t) = claude_fixture().await;
    fs::write(d.path().join("head"), "e".repeat(40)).unwrap();
    autopilot::advance(&st, &sink, &t.id).await;
    hours_pass(&st, &t, 4);
    st.store.add_item(&t.id, "user", "Justin", "Also do X", None, Some("sent"), None).unwrap();
    autopilot::advance(&st, &sink, &t.id).await;
    assert!(reviewers(&st, &t).is_empty() && autopilot::web_session_active(&st.store, &t).unwrap());
    hours_pass(&st, &t, 4);
    autopilot::advance(&st, &sink, &t.id).await;
    assert_eq!(reviewers(&st, &t).len(), 1, "{:?}", autopilot::history(&st, &t.id));
}

/// Another worker may take the files while a finished session is in review. A correction then
/// waits, says so once, and is sent when they are free.
#[tokio::test(flavor = "multi_thread")]
async fn a_claude_correction_waits_for_its_files() {
    let (d, st, sink, t) = claude_fixture().await;
    let other = queued_behind(&st, &t);
    let head = "c".repeat(40);
    fs::write(d.path().join("head"), &head).unwrap();
    fs::write(d.path().join("message"), claude_cloud::done_line(&t, 0)).unwrap();
    autopilot::advance(&st, &sink, &t.id).await;
    st.store.set_thread_status(&other.id, "working", None).unwrap();
    let r = reviewers(&st, &t).remove(0);
    cloud_verdict(&st, &sink, &r, &head, false).await;
    for _ in 0..3 {
        autopilot::advance(&st, &sink, &t.id).await;
    }
    let count = |text: &str| st.store.items(&t.id, None).unwrap().iter().filter(|i| i.text.contains(text)).count();
    eventually("the note", || count("another worker is using files") == 1).await;
    assert_eq!(count("independent review of your commit"), 0, "no failed copies");

    st.store.set_thread_status(&other.id, "idle", None).unwrap();
    autopilot::advance(&st, &sink, &t.id).await;
    eventually("the correction", || count("independent review of your commit") == 1).await;
    assert_eq!(count("another worker is using files"), 1);
}

/// With real time between branch reads, a waiting correction still goes ahead of queued work when
/// its files are released, by a status change or before a heartbeat's queue pass.
#[tokio::test(flavor = "multi_thread")]
async fn a_waiting_claude_correction_goes_ahead_of_queued_work() {
    use crate::orchestration::dispatch;
    for heartbeat in [false, true] {
        let (d, st, sink, t) = claude_fixture().await;
        let (other, next) = (queued_behind(&st, &t), queued_behind(&st, &t));
        let head = "c".repeat(40);
        fs::write(d.path().join("head"), &head).unwrap();
        fs::write(d.path().join("message"), claude_cloud::done_line(&t, 0)).unwrap();
        autopilot::advance(&st, &sink, &t.id).await;
        st.store.set_thread_status(&other.id, "working", None).unwrap();
        let r = reviewers(&st, &t).remove(0);
        launch_settled(&st, &r).await;
        st.claude_poll_ms.store(120_000, std::sync::atomic::Ordering::Relaxed);
        st.claude_polls.lock().unwrap().clear();
        cloud_verdict(&st, &sink, &r, &head, false).await;
        autopilot::advance(&st, &sink, &t.id).await;
        eventually("the correction to wait for a release", || autopilot::is_held(&st, &t.id)).await;
        // It keeps waiting without reading the branch on every pass.
        let read = || autopilot::history(&st, &t.id).unwrap().into_iter().find(|c| c.action == "read").unwrap().created_at;
        let before = read();
        for _ in 0..3 {
            autopilot::run_held(&st, &sink).await;
            autopilot::advance(&st, &sink, &t.id).await;
        }
        assert!(read() == before && autopilot::is_held(&st, &t.id));

        st.store.set_thread_status(&other.id, "done", None).unwrap();
        if heartbeat {
            autopilot::run_held(&st, &sink).await;
        } else {
            for id in autopilot::take_held(&st) {
                autopilot::advance(&st, &sink, &id).await;
            }
        }
        let sent = st.store.items(&t.id, None).unwrap().iter().filter(|i| i.text.contains("independent review of your commit")).count();
        assert_eq!(sent, 1, "heartbeat {heartbeat}");
        assert_eq!(dispatch::hold(&st, &next).unwrap().as_deref(), Some("file_conflict"));
    }
}

/// Sessions launched before the trailer existed finish by going quiet: a head unchanged for 45
/// minutes is reviewed, and the thread says why. A session that was asked for the trailer waits
/// longer.
#[tokio::test(flavor = "multi_thread")]
async fn claude_cloud_worker_without_a_trailer_is_reviewed_after_a_quiet_period() {
    let (d, st, sink, t) = claude_fixture().await;
    let head = "e".repeat(40);
    fs::write(d.path().join("head"), &head).unwrap();
    autopilot::advance(&st, &sink, &t.id).await;
    assert!(reviewers(&st, &t).is_empty());
    let age = |minutes: i64| {
        st.store.conn().execute(
            "UPDATE autopilot_actions SET created_at=?2 WHERE thread_id=?1 AND action IN ('seen','messaged')",
            rusqlite::params![t.id, now_ms() - minutes * 60_000],
        ).unwrap();
        st.store.conn().execute("UPDATE thread_items SET created_at=?2 WHERE thread_id=?1", rusqlite::params![t.id, now_ms() - minutes * 60_000]).unwrap();
    };
    // Its launch asked for the trailer, so 46 quiet minutes are not enough.
    age(46);
    autopilot::advance(&st, &sink, &t.id).await;
    assert!(reviewers(&st, &t).is_empty(), "a session asked for the trailer gets longer");
    // A legacy session (no trailer requested) is reviewed after 45 quiet minutes.
    st.store.conn().execute("DELETE FROM autopilot_actions WHERE thread_id=?1 AND action='finish-marker'", [&t.id]).unwrap();
    age(46);
    autopilot::advance(&st, &sink, &t.id).await;
    let started = reviewers(&st, &t);
    assert_eq!(started.len(), 1, "{:?}", autopilot::history(&st, &t.id));
    assert!(started[0].task.contains(&head));
    let said = st.store.items(&t.id, None).unwrap().into_iter().filter(|i| i.text.contains("No new push to this branch")).count();
    assert_eq!(said, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn claude_cloud_worker_started_before_handoffs_is_left_alone() {
    let (d, st, sink, t) = delivered_cloud_fixture(BackendKind::Claude).await;
    st.store.conn().execute("UPDATE threads SET started_at=1 WHERE id=?1", [&t.id]).unwrap();
    st.settings.write().unwrap().autonomous_handoffs = true;
    fs::write(d.path().join("comparison"), "ahead").unwrap();
    fs::write(d.path().join("head"), "f".repeat(40)).unwrap();
    fs::write(d.path().join("message"), claude_cloud::done_line(&t, 0)).unwrap();
    autopilot::advance(&st, &sink, &t.id).await;
    assert!(reviewers(&st, &t).is_empty(), "turning handoffs on never sweeps existing work");
    assert!(autopilot::history(&st, &t.id).unwrap().iter().all(|c| c.action == "finish-marker"));
}

/// Each message to a web session gets the next number, in the order the session receives them. One
/// that certainly never left is void; one whose answer was lost still counts.
#[tokio::test(flavor = "multi_thread")]
async fn messages_to_a_claude_session_are_numbered_in_order() {
    use crate::projects::web_turns;
    let (d, st, sink, t) = claude_fixture().await;
    let send = |text: &'static str| send(st.clone(), sink.clone(), &t.id, text, "User");
    let (a, b, c) = tokio::join!(send("one"), send("two"), send("three"));
    a.and(b).and(c).unwrap();
    let sent = fs::read_to_string(d.path().join("followups")).unwrap();
    let numbers: Vec<_> = sent.lines().filter_map(|l| l.split(&format!("`{} ", claude_cloud::done_line(&t, 0))).nth(1)?.split('`').next()).collect();
    assert_eq!(numbers, ["1", "2", "3"], "{sent}");
    assert!(st.store.items(&t.id, None).unwrap().iter().all(|i| !i.text.contains("Council-Done")), "only the session sees it");

    fs::write(d.path().join("lose-followup"), "").unwrap();
    send("lost").await.unwrap_err();
    assert_eq!(web_turns::latest(&st.store, &t.id).unwrap(), (4, 4), "it may have arrived");
    parallel(&st, &t, 0);
    send("held").await.unwrap_err();
    assert_eq!(web_turns::latest(&st.store, &t.id).unwrap(), (5, 4), "it never left");
}

#[test]
fn claude_finish_trailer_must_name_this_worker_on_its_own_line() {
    let (_d, st, _sink, _, p) = setup(true);
    let t = st.store.create_thread(&p.id, "Fix", "task", "claude", "a", None, "edit_in_worktree", "user").unwrap();
    let line = claude_cloud::done_line(&t, 0);
    let mark = |message: &str| claude_cloud::finish_mark(message, &t);
    assert_eq!(mark(&format!("Fix it\n\n{line}")), Some(0));
    assert_eq!(mark(&format!("Fix it\n  {line}  \n")), Some(0));
    assert_eq!(mark("Fix it"), None);
    assert_eq!(mark(&format!("Fix it: {line} later")), None, "a mention is not the trailer");
    assert_eq!(mark("Council-Done: someone-else"), None);
    // Later messages ask for their own number.
    assert_eq!(mark(&format!("Fix it\n\n{}", claude_cloud::done_line(&t, 3))), Some(3));
    assert_eq!(mark(&format!("Fix it\n\n{}\n{line}", claude_cloud::done_line(&t, 2))), Some(2));
    for not in ["x", "-1", "0", "2 done", "2x"] {
        assert_eq!(mark(&format!("Fix it\n\n{line} {not}")), None, "{not}");
    }
    assert_eq!(mark(&format!("Fix it\n\n{line}2")), None, "another id");
}

#[tokio::test(flavor = "multi_thread")]
async fn cloud_handoffs_stay_off_with_the_setting() {
    let (d, st, sink, t) = delivered_cloud_fixture(BackendKind::Codex).await;
    // On by default since cloud first: turn it off, as the user can.
    st.settings.write().unwrap().autonomous_handoffs = false;
    fs::write(d.path().join("head"), "c".repeat(40)).unwrap();
    fs::write(d.path().join("comparison"), "1").unwrap();
    completed_turn(&st, &t);
    autopilot::advance(&st, &sink, &t.id).await;
    assert!(reviewers(&st, &t).is_empty());
    assert!(autopilot::history(&st, &t.id).unwrap().is_empty());
}

/// The coordinator's own review of Codex cloud work runs in the cloud too, is recorded with
/// handoffs off, and counts only for the head it was started on: a commit the reviewer pushed to
/// the branch itself never passes. A read-only worker is never a review target.
#[tokio::test(flavor = "multi_thread")]
async fn coordinator_cloud_review_counts_only_for_its_start_commit() {
    let (d, mut st, sink, t) = delivered_cloud_fixture(BackendKind::Codex).await;
    let root = d.path();
    Arc::get_mut(&mut st).unwrap().selftest = Some("offline-cloud-queue".into());
    let p = st.store.project(&t.project_id).unwrap();
    let mut config = project_input(&p);
    config.worker_tools.codex_cloud_env = "frozen".into();
    st.store.update_project(&p.id, &config).unwrap();
    {
        let mut s = st.settings.write().unwrap();
        s.notifications = false;
        s.cloud_first = true;
        s.autonomous_handoffs = false;
        s.codex_path = s.claude_path.clone();
    }
    autopilot::sync_enabled(&st);
    fs::create_dir_all(root.join("codex-reviewer")).unwrap();
    st.store.add_account(BackendKind::Codex, "Codex reviewer", Some(&root.join("codex-reviewer"))).unwrap();
    let repo = root.join("repo");
    let origin = root.join("origin.git");
    git::git(root, &["init", "-q", "--bare", "-b", "main", origin.to_str().unwrap()]).unwrap();
    git::git(&repo, &["remote", "add", "origin", origin.to_str().unwrap()]).unwrap();
    git::git(&repo, &["push", "-q", "origin", "main"]).unwrap();
    let work = root.join("cloud");
    git::git(root, &["clone", "-q", origin.to_str().unwrap(), work.to_str().unwrap()]).unwrap();
    fs::write(root.join("comparison"), "1").unwrap();
    let head = push(root, &work, "feature");
    completed_turn(&st, &t);

    // As spawn_worker starts it for the coordinator (routing aside): a read-only Codex cloud
    // reviewer with origin cloud-review, pinned to the head at its start.
    let reviewer_account = st.store.accounts().unwrap().into_iter().find(|a| a.name == "Codex reviewer").unwrap();
    let n = NewThread { project_id: t.project_id.clone(), title: "Review".into(), task: format!("Review worker {} at {head}.", t.id),
        account_id: reviewer_account.id.clone(), profile: "read_only".into(), model: None, created_by: "cloud-review".into(), issue: None,
        visual: false, cloud: true, device: None, start_from: None };
    // Without routing evidence the fixture launches on CLI defaults, as autopilot's fallback does.
    let r = start_configured(st.clone(), sink.clone(), n, json!({})).await.unwrap();
    crate::orchestration::dispatch::attach(&st.store, &r, &json!({"review_of": t.id})).unwrap();
    autopilot::pin_review_head(&st, &r.id, &head);
    let reply = &r.id;
    assert!(r.cloud && r.backend == "codex" && r.created_by == "cloud-review", "{reply}");
    assert!(autopilot::is_cloud_reviewer(&r) && !r.codex_history_only());
    launch_settled(&st, &r).await;
    if r.session_id.is_none() {
        let _ = st.store.begin_cloud_dispatch(&r.id);
        st.store.pin_codex_session(&r.id, r.generation, "cloud-review-2").unwrap();
    }
    // A read-only worker is never reviewed (its branch is never published).
    let mut reviewer_as_target = st.store.thread(&r.id).unwrap();
    assert!(crate::mcp::tools::record_verdict(&st, &t, &mut reviewer_as_target, true, "x", &head, "codex", "x", None).await.unwrap_err().to_string().contains("never reviewed"));

    // The reviewer pushes its own commit to the branch and passes it: not recorded.
    let own = push(root, &work, "reviewer-change");
    st.store.add_item(&r.id, "assistant", "Codex", &format!("Fixed it myself.\nCOUNCIL_VERDICT: PASS {own}"), None, None, None).unwrap();
    completed_turn(&st, &r);
    autopilot::advance(&st, &sink, &r.id).await;
    assert!(!st.store.items(&t.id, None).unwrap().iter().any(|i| i.kind == "review"));

    // Back at the start commit, its verdict for that commit is recorded, with handoffs off.
    git::git(&work, &["push", "-q", "-f", "origin", &format!("{head}:refs/heads/codex/work")]).unwrap();
    fs::write(root.join("head"), &head).unwrap();
    st.store.add_item(&r.id, "assistant", "Codex", &format!("Checked.\nCOUNCIL_VERDICT: FAIL {head}"), None, None, None).unwrap();
    completed_turn(&st, &r);
    autopilot::advance(&st, &sink, &r.id).await;
    let reviews: Vec<_> = st.store.items(&t.id, None).unwrap().into_iter().filter(|i| i.kind == "review").collect();
    assert_eq!(reviews.len(), 1, "{reviews:?}");
    assert_eq!(reviews[0].data.as_ref().unwrap()["expected_sha"], head.as_str());
    assert_eq!(reviews[0].data.as_ref().unwrap()["passed"], false);
}

/// Work from this computer is pushed (that exact commit, its own branch, never forced) so a cloud
/// reviewer can fetch it; a cloud worker's committed screenshot is read from its pushed head.
#[tokio::test(flavor = "multi_thread")]
async fn cloud_images_are_read_from_the_branch() {
    let (d, st, _sink, t) = delivered_cloud_fixture(BackendKind::Codex).await;
    let root = d.path();
    let repo = root.join("repo");
    let origin = root.join("origin.git");
    git::git(root, &["init", "-q", "--bare", "-b", "main", origin.to_str().unwrap()]).unwrap();
    git::git(&repo, &["remote", "add", "origin", origin.to_str().unwrap()]).unwrap();
    git::git(&repo, &["push", "-q", "origin", "main"]).unwrap();

    // A cloud worker's screenshot, committed and pushed to its branch.
    let work = root.join("cloud");
    git::git(root, &["clone", "-q", origin.to_str().unwrap(), work.to_str().unwrap()]).unwrap();
    fs::create_dir_all(work.join(".council/visuals")).unwrap();
    fs::write(work.join(".council/visuals/concept.png"), b"\x89PNG fake").unwrap();
    let head = push(root, &work, "feature");
    let bytes = autopilot::file_at_cloud_head(&st, &t, ".council/visuals/concept.png").await.unwrap();
    assert_eq!(bytes, b"\x89PNG fake");
    for bad in ["../etc/passwd", "/etc/passwd", "-x", "a//b", "HEAD:x"] {
        assert!(autopilot::file_at_cloud_head(&st, &t, bad).await.is_err(), "{bad}");
    }
    assert!(autopilot::file_at_cloud_head(&st, &t, ".council/visuals/missing.png").await.is_err());
    let _ = head;

    // Cloud work and work on another computer are never pushed from here.
    assert!(autopilot::push_for_review(&st, &t, &"a".repeat(40)).await.is_err());
}

/// The old finish is under review when the user sends more work: its pass can't end that work.
#[tokio::test(flavor = "multi_thread")]
async fn an_old_finish_under_review_cannot_end_newer_work() {
    let (d, st, sink, t) = claude_fixture().await;
    let head = "c".repeat(40);
    fs::write(d.path().join("head"), &head).unwrap();
    fs::write(d.path().join("message"), claude_cloud::done_line(&t, 0)).unwrap();
    autopilot::advance(&st, &sink, &t.id).await;
    let r = reviewers(&st, &t).remove(0);
    launch_settled(&st, &r).await;
    send(st.clone(), sink.clone(), &t.id, "Also add the second half", "User").await.unwrap();
    assert!(!crate::projects::web_turns::finished(&st.store, &st.store.thread(&t.id).unwrap()).unwrap());
    cloud_verdict(&st, &sink, &r, &head, true).await;
    for _ in 0..3 { autopilot::advance(&st, &sink, &t.id).await; tokio::time::sleep(std::time::Duration::from_millis(200)).await; }
    let now = st.store.thread(&t.id).unwrap();
    assert_eq!(now.status, "cloud_pending", "message 1 is still outstanding: {:?}", autopilot::history(&st, &t.id));
    // Nor when the message goes out while the completion gate asks GitHub.
    assert!(!crate::projects::mark_done_if(&st, &sink, &now).await.unwrap());

    // The answer to it is reviewed as new work.
    let next = "d".repeat(40);
    fs::write(d.path().join("head"), &next).unwrap();
    fs::write(d.path().join("message"), claude_cloud::done_line(&t, 1)).unwrap();
    autopilot::advance(&st, &sink, &t.id).await;
    let r = reviewers(&st, &t).into_iter().find(|x| x.id != r.id).unwrap();
    assert!(r.task.contains(&next));
    cloud_verdict(&st, &sink, &r, &next, true).await;
    autopilot::advance(&st, &sink, &t.id).await;
    eventually("the worker to be done", || st.store.thread(&t.id).unwrap().status == "done").await;
}

/// A push that went quiet is over only until the next message, which gets the full time too.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_restarts_the_wait_of_a_quiet_push_under_review() {
    let (d, st, sink, t) = claude_fixture().await;
    let head = "c".repeat(40);
    fs::write(d.path().join("head"), &head).unwrap();
    autopilot::advance(&st, &sink, &t.id).await;
    hours_pass(&st, &t, 4);
    autopilot::advance(&st, &sink, &t.id).await;
    let r = reviewers(&st, &t).remove(0);
    launch_settled(&st, &r).await;
    send(st.clone(), sink.clone(), &t.id, "Also add the second half", "User").await.unwrap();
    cloud_verdict(&st, &sink, &r, &head, true).await;
    minutes_pass(&st, &t, 40);
    autopilot::advance(&st, &sink, &t.id).await;
    assert_eq!(st.store.thread(&t.id).unwrap().status, "cloud_pending", "{:?}", autopilot::history(&st, &t.id));
    // Asked for its finish line meanwhile, which restarts the wait once more.
    // The pass after the verdict may be the one that asks, and still be sending it.
    eventually("the question to arrive", || {
        autopilot::history(&st, &t.id).unwrap().iter().any(|c| c.action == "ask-finish" && c.completed)
    }).await;
    minutes_pass(&st, &t, 70);
    autopilot::advance(&st, &sink, &t.id).await;
    eventually("the worker to be done", || st.store.thread(&t.id).unwrap().status == "done").await;
    assert_eq!(reviewers(&st, &t).len(), 1);
}

/// More work is sent after the finish but before its first read.
#[tokio::test(flavor = "multi_thread")]
async fn an_old_finish_is_not_reviewed_while_newer_work_runs() {
    let (d, st, sink, t) = claude_fixture().await;
    send(st.clone(), sink.clone(), &t.id, "Also add the second half", "User").await.unwrap();
    fs::write(d.path().join("head"), "c".repeat(40)).unwrap();
    fs::write(d.path().join("message"), claude_cloud::done_line(&t, 0)).unwrap();
    autopilot::advance(&st, &sink, &t.id).await;
    assert!(reviewers(&st, &t).is_empty(), "{:?}", autopilot::history(&st, &t.id));
}

/// The branch exists at its base and its session has been silent for hours: there is nothing to
/// review, so the session is asked for a sign, once.
#[tokio::test(flavor = "multi_thread")]
async fn a_silent_session_at_its_base_is_asked() {
    let (d, st, sink, t) = claude_fixture().await;
    let base = t.cloud_env.as_deref().unwrap().split_once('@').unwrap().1.to_owned();
    fs::write(d.path().join("head"), &base).unwrap();
    autopilot::advance(&st, &sink, &t.id).await;
    hours_pass(&st, &t, 5);
    for _ in 0..3 { autopilot::advance(&st, &sink, &t.id).await; }
    let asked = st.store.items(&t.id, None).unwrap().iter().filter(|i| i.text.contains("Council has seen no push")).count();
    assert_eq!(asked, 1);
}

/// A message that waits while the worker is being marked done is refused, not sent to a session
/// whose files are free. Resuming the finished worker with a message still works.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_that_loses_to_done_is_not_sent() {
    let (d, st, sink, t) = claude_fixture().await;
    send(st.clone(), sink.clone(), &t.id, "First follow-up", "User").await.unwrap();
    fs::write(d.path().join("head"), "c".repeat(40)).unwrap();
    fs::write(d.path().join("message"), claude_cloud::done_line(&t, 1)).unwrap();
    autopilot::advance(&st, &sink, &t.id).await;
    let seen = st.store.thread(&t.id).unwrap();
    assert!(crate::projects::web_turns::finished(&st.store, &seen).unwrap());

    let guard = claude_cloud::hold_sends(&st, &t.id).await;
    let (s, k, id) = (st.clone(), sink.clone(), t.id.clone());
    let sending = tokio::spawn(async move { send(s, k, &id, "Second follow-up", "User").await });
    eventually("the message to be recorded", || st.store.items(&t.id, None).unwrap().iter().any(|i| i.text == "Second follow-up")).await;
    // What marking it done does under this lock.
    st.store.finish_worker(&t.id, seen.generation, None).unwrap();
    drop(guard);
    let e = sending.await.unwrap().unwrap_err();
    assert!(format!("{e:#}").contains("marked done"), "{e:#}");
    let sent = || fs::read_to_string(d.path().join("followups")).unwrap();
    assert!(!sent().contains("Second follow-up"));
    assert_eq!(crate::projects::web_turns::latest(&st.store, &t.id).unwrap(), (1, 1), "it never took a number");

    crate::projects::resume(st.clone(), sink.clone(), &t.id, Some("Third follow-up".into())).await.unwrap();
    assert!(sent().contains("Third follow-up"));
}

/// A cloud review whose launcher exits (see `lost_review`), on a stand-in for Codex that refuses
/// messages until the file `finished` exists, loses the stream once when `drop` does, and exits at
/// once without a word while `die` does.
struct LostReview {
    d: tempfile::TempDir,
    st: Arc<AppState>,
    sink: Sink,
    t: Thread,
    id: String,
    head: String,
}

/// `attached`: the launcher has named the task and nothing else, and ends its review on `go`.
async fn lost_review(attached: bool) -> LostReview {
    let (d, mut st, sink, t) = delivered_cloud_fixture(BackendKind::Codex).await;
    let root = d.path();
    Arc::get_mut(&mut st).unwrap().selftest = Some("offline-cloud-queue".into());
    let codex = root.join("codex-stream");
    fs::write(&codex, r#"#!/bin/sh
dir=$(dirname "$0")
receipt='{"type":"thread.started","thread_id":"cloud-review-1"}'
verdict() {
  printf '%s\n' '{"type":"turn.started"}' \
    '{"type":"item.completed","item":{"id":"a2","type":"agent_message","text":"Read it all.\nCOUNCIL_VERDICT: PASS '"$(cat "$dir/head")"'"}}' \
    '{"type":"turn.completed"}'
}
case "$*" in
  "exec --help"|"exec resume --help") echo "--cloud --json"; exit 0;;
  "exec resume "*)
    for a in "$@"; do msg="$a"; done
    printf '%.30s\n' "$msg" >> "$dir/asked"
    for n in $(seq 400); do [ -f "$dir/hold" ] || break; sleep 0.05; done
    [ -f "$dir/die" ] && exit 1
    if [ -f "$dir/drop" ]; then rm "$dir/drop"; printf '%s\n' "$receipt" '{"type":"turn.started"}'; exit 1; fi
    [ -f "$dir/finished" ] || { echo "Error: remote thread already has an active turn" >&2; exit 1; }
    echo "$receipt"; verdict; exit 0;;
esac
echo "$receipt"
if [ -f "$dir/attached" ]; then
  for n in $(seq 400); do [ -f "$dir/go" ] && break; sleep 0.05; done
  verdict; exit 0
fi
printf '%s\n' '{"type":"turn.started"}' '{"type":"item.completed","item":{"id":"a1","type":"agent_message","text":"I will read the diff."}}'
exit 1
"#).unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&codex, fs::Permissions::from_mode(0o700)).unwrap();
        let mut s = st.settings.write().unwrap();
        s.notifications = false;
        s.cloud_first = true;
        s.codex_path = codex.display().to_string();
    }
    if attached {
        fs::write(root.join("attached"), "").unwrap();
    }
    fs::write(root.join("comparison"), "1").unwrap();
    let (repo, origin, work) = (root.join("repo"), root.join("origin.git"), root.join("cloud"));
    git::git(root, &["init", "-q", "--bare", "-b", "main", origin.to_str().unwrap()]).unwrap();
    git::git(&repo, &["remote", "add", "origin", origin.to_str().unwrap()]).unwrap();
    git::git(&repo, &["push", "-q", "origin", "main"]).unwrap();
    git::git(root, &["clone", "-q", origin.to_str().unwrap(), work.to_str().unwrap()]).unwrap();
    git::git(&repo, &["remote", "set-url", "origin", "https://github.com/org/demo.git"]).unwrap();
    enable_handoffs(&st, &t);
    let head = push(root, &work, "feature");
    completed_turn(&st, &t);
    autopilot::advance(&st, &sink, &t.id).await;
    let id = reviewers(&st, &t)[0].id.clone();
    let l = LostReview { d, st, sink, t, id, head };
    if attached {
        eventually("the task's ID", || l.reviewer().session_id.is_some()).await;
    } else {
        eventually("the stream to be lost", || l.reviewer().cloud_monitor.is_some_and(|m| m.disconnected && m.disconnect.is_some_and(|x| x.noticed))).await;
    }
    l
}

impl LostReview {
    fn reviewer(&self) -> Thread {
        self.st.store.thread(&self.id).unwrap()
    }

    /// The first words of every message the stand-in was given.
    fn asked(&self) -> Vec<String> {
        fs::read_to_string(self.d.path().join("asked")).unwrap_or_default().lines().map(String::from).collect()
    }

    fn touch(&self, file: &str) {
        fs::write(self.d.path().join(file), "").unwrap();
    }

    /// `minutes` pass without a sign from the task.
    fn quiet(&self, minutes: i64) {
        let mut m = self.reviewer().cloud_monitor.unwrap();
        let ms = minutes * 60_000;
        let at = now_ms() - ms;
        m.since = at;
        for x in [&mut m.last_event, &mut m.last_activity, &mut m.last_check, &mut m.last_busy, &mut m.transport_error] {
            *x = x.map(|_| at);
        }
        let c = self.st.store.conn();
        c.execute("UPDATE threads SET cloud_monitor=?2 WHERE id=?1", rusqlite::params![self.id, serde_json::to_string(&m).unwrap()]).unwrap();
        c.execute("UPDATE autopilot_actions SET created_at=created_at-?2 WHERE thread_id=?1", rusqlite::params![self.id, ms]).unwrap();
    }

    /// One pass, until whatever it sent has been answered, refused or held.
    async fn pass(&self) {
        autopilot::reconcile(&self.st, &self.sink).await;
        // The worker saves its monitor once more after a refusal or a notice. `quiet` must come later.
        let saved = || self.d.path().join("attached").exists() || self.reviewer().cloud_monitor.is_none_or(|m| {
            !matches!(m.state.as_str(), "busy" | "connecting") && m.disconnect.as_ref().is_none_or(|x| x.noticed)
        });
        eventually("the message to settle", || {
            !matches!(self.waiting().as_deref(), Some("cloud_queued" | "cloud_sending" | "cloud_retry")) && saved()
        })
        .await;
    }

    fn waiting(&self) -> Option<String> {
        self.st.store.cloud_head(&self.id).unwrap().and_then(|m| m.status)
    }

    fn questions(&self) -> usize {
        self.st.store.items(&self.id, None).unwrap().iter().filter(|i| i.kind == "user" && i.label == "Council").count()
    }

    /// The verdict is recorded for the reviewed commit, by the only review there ever was.
    async fn reviewed(&self) {
        eventually("the answer", || self.reviewer().status != "working").await;
        autopilot::reconcile(&self.st, &self.sink).await;
        eventually("the worker to be done", || self.st.store.thread(&self.t.id).unwrap().status == "done").await;
        let reviews: Vec<_> = self.st.store.items(&self.t.id, None).unwrap().into_iter().filter(|i| i.kind == "review").collect();
        assert_eq!((reviews.len(), reviews[0].data.as_ref().unwrap()["expected_sha"].as_str()), (1, Some(self.head.as_str())));
        assert_eq!(reviewers(&self.st, &self.t).len(), 1, "never a second review");
    }
}

/// The Codex launcher gives up on a review that is silent for a few minutes, while its turn may go on
/// in the cloud: its progress was seen, its end wasn't. Council sends it nothing, however long that
/// lasts, in however many passes at a time and after a restart. The review stays unknown until it is
/// replaced, or that is said once.
#[tokio::test(flavor = "multi_thread")]
async fn a_lost_review_is_never_written_to() {
    for (stand_in, replaced) in [("busy", false), ("finished", false), ("die", true), ("drop", true)] {
        let l = lost_review(false).await;
        l.touch(stand_in);
        // Nothing can take its place: a review of this commit was replaced before.
        if replaced { l.step("lost:gone", None); }
        assert!(l.reviewer().cloud_monitor.unwrap().last_activity.is_some(), "it was seen at work");
        for minutes in [6, 11, 21, 41] {
            l.quiet(minutes);
            let pass = || autopilot::reconcile(&l.st, &l.sink);
            tokio::join!(pass(), pass(), pass());
            l.pass().await;
        }
        assert_eq!((l.asked().len(), l.questions(), l.steps("lost:")), (0, 0, usize::from(replaced)), "{stand_in}");
        crate::projects::stop(&l.st, &l.id).await.unwrap();
        launch_settled(&l.st, &l.reviewer()).await;
        crate::projects::resume(l.st.clone(), l.sink.clone(), &l.id, None).await.unwrap();
        eventually("the monitor", || l.reviewer().status == "working").await;
        l.sql("UPDATE threads SET cloud_monitor=json_remove(json_set(cloud_monitor,'$.passive',json('false')),'$.recovery') WHERE id=?1", [&l.id]);
        l.quiet(11);
        l.pass().await;
        l.lost_for(50);
        for _ in 0..4 {
            autopilot::reconcile(&l.st, &l.sink).await;
        }
        assert_eq!((l.asked().len(), l.questions()), (0, 0), "{stand_in}");
        assert_eq!((l.verdicts(), l.worker().as_str()), (vec![], "idle"));
        assert_eq!((l.steps("lost:"), l.steps("lost-review:")), (1, usize::from(replaced)), "{stand_in}");
        if replaced {
            let told: Vec<_> = l.st.store.items(&l.t.id, None).unwrap().into_iter().filter(|i| i.text.contains("Its outcome is unknown")).collect();
            assert_eq!(told.len(), 1, "{told:?}");
            assert!(told[0].text.contains("neither a pass nor a fail"));
            assert_eq!(reviewers(&l.st, &l.t).len(), 1);
        }
    }
}

/// Nothing more was heard of it: Claude reviews the same commit instead, and passes it.
#[tokio::test(flavor = "multi_thread")]
async fn a_lost_review_is_replaced_by_claude() {
    let l = lost_review(false).await;
    let root = l.d.path();
    fs::create_dir(root.join("branches")).unwrap();
    fs::create_dir(root.join("messages")).unwrap();
    fs::write(root.join("branches/codex+work"), &l.head).unwrap();
    {
        let mut s = l.st.settings.write().unwrap();
        s.claude_path = root.join("fake").display().to_string();
    }
    l.quiet(11);
    l.pass().await;
    assert_eq!(l.steps("lost:"), 0, "it may still answer");
    l.lost_for(50);
    l.pass().await;
    assert!(l.asked().is_empty());
    let new: Vec<_> = reviewers(&l.st, &l.t).into_iter().filter(|r| r.id != l.id).collect();
    assert_eq!(new.len(), 1, "{:?}", autopilot::history(&l.st, &l.t.id));
    assert!(new[0].cloud && new[0].backend == "claude", "{:?}", new[0]);
    launch_settled(&l.st, &new[0]).await;
    // The old one stays lost. Nobody is asked to decide anything about it.
    l.quiet(50);
    for _ in 0..3 {
        autopilot::reconcile(&l.st, &l.sink).await;
    }
    assert!(autopilot::history(&l.st, &l.t.id).unwrap().iter().all(|c| !c.action.starts_with("lost-review:")));
    assert_eq!(reviewers(&l.st, &l.t).len(), 2);
    let sha = "3".repeat(40);
    fs::write(root.join("messages").join(&sha), format!("Review\n\n{}\nCOUNCIL_VERDICT: PASS {}", claude_cloud::done_line(&new[0], 0), l.head)).unwrap();
    fs::write(root.join("branches").join(new[0].branch.as_deref().unwrap().replace('/', "+")), sha).unwrap();
    autopilot::reconcile(&l.st, &l.sink).await;
    autopilot::reconcile(&l.st, &l.sink).await;
    eventually("the worker to be done", || l.st.store.thread(&l.t.id).unwrap().status == "done").await;
    assert_eq!(reviewers(&l.st, &l.t).len(), 2);
}

/// Earlier versions of Council asked a lost review for its verdict. Such a question that still waits is
/// never sent again. It is taken back, and what waits behind it goes out, except from a monitor that
/// only looks on.
#[tokio::test(flavor = "multi_thread")]
async fn a_question_from_an_earlier_version_is_taken_back() {
    for status in ["cloud_rejected", "cloud_pending", "cloud_uncertain"] {
        for (passive, by) in [(false, "heartbeat"), (true, "heartbeat"), (false, "message")] {
            let l = lost_review(false).await;
            l.touch("finished");
            let q = l.st.store.enqueue_codex_followup(&l.reviewer(), "Council", autopilot::ASK_VERDICT).unwrap();
            l.sql("UPDATE thread_items SET status=?2 WHERE id=?1", [&q.id, status]);
            l.sql("UPDATE threads SET cloud_monitor=json_set(cloud_monitor,'$.passive',json(?2)) WHERE id=?1", rusqlite::params![l.id, passive.to_string()]);
            l.quiet(11);
            if by == "message" {
                crate::projects::send(l.st.clone(), l.sink.clone(), &l.id, "Repeat your verdict", "Coordinator").await.unwrap();
            } else {
                l.st.store.enqueue_codex_followup(&l.reviewer(), "Coordinator", "Repeat your verdict").unwrap();
                autopilot::reconcile(&l.st, &l.sink).await;
            }
            eventually("the question to go", || l.st.store.item(&q.id).unwrap().status.as_deref() == Some("cloud_acknowledged")).await;
            if passive {
                autopilot::reconcile(&l.st, &l.sink).await;
                assert_eq!((l.waiting().as_deref(), l.asked().len()), (Some("cloud_pending"), 0), "{status}");
                continue;
            }
            l.reviewed().await;
            assert_eq!(l.asked().len(), 1, "{status} {by}: {:?}", l.asked());
            assert!(l.asked()[0].contains("Repeat your"), "{:?}", l.asked());
        }
    }
}

/// A launcher that is still attached is never talked over, however long its task takes to start.
#[tokio::test(flavor = "multi_thread")]
async fn a_review_that_is_still_attached_is_not_asked() {
    let l = lost_review(true).await;
    l.quiet(6);
    l.pass().await;
    assert_eq!(l.questions(), 0);
    l.touch("go");
    l.reviewed().await;
    assert!(l.asked().is_empty());
}

/// GitHub is away while a failed review of a cloud worker's cleared commit comes in, then returns.
/// The verdict can't be recorded, so the old pass still stands when the background retry looks.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_review_that_cannot_be_recorded_still_takes_the_label_off() {
    use std::os::unix::fs::PermissionsExt;
    let (d, st, _sink, t) = delivered_cloud_fixture(BackendKind::Codex).await;
    let root = d.path();
    st.settings.write().unwrap().notifications = false;
    let sha = "a".repeat(40);
    for (file, content) in [("race", "stable"), ("created", t.branch.as_deref().unwrap()), ("uses-cleared", ""), ("readied", ""), ("labels", "cleared"), ("head", sha.as_str()), ("comparison", "1")] {
        fs::write(root.join(file), content).unwrap();
    }
    st.store.conn().execute("UPDATE threads SET pr_url='https://github.com/org/demo/pull/7' WHERE id=?1", [&t.id]).unwrap();
    st.store.add_item(&t.id, "review", "Reviewer", "ok", Some(&json!({"passed":true,"branch":t.branch,"expected_sha":sha,"commit":sha})), Some("passed"), None).unwrap();
    let t = st.store.thread(&t.id).unwrap();
    let cleared = |root: &std::path::Path| root.join("labels").exists();
    crate::projects::review_gate(&st, &t).await.map(|a| a.commit).unwrap();
    let real = st.settings().gh_path.clone();
    let down = d.path().join("down");
    // The fake finds its folder from its own path, so keep it beside the original.
    let wrap = d.path().join("gh-down");
    fs::write(&wrap, format!("#!/bin/sh\n[ -e {} ] && {{ echo 'error connecting to api.github.com' >&2; exit 1; }}\nexec {real} \"$@\"\n", down.display())).unwrap();
    fs::set_permissions(&wrap, fs::Permissions::from_mode(0o755)).unwrap();
    st.settings.write().unwrap().gh_path = wrap.display().to_string();
    assert!(crate::projects::review_gate(&st, &t).await.is_ok(), "wrapper works");
    fs::write(&down, "").unwrap();
    let reviewer = st.store.create_thread(&t.project_id, "Review", "task", "claude", "a", None, "read_only", "user").unwrap();
    let grant = crate::mcp::Grant { owner: crate::mcp::Owner::Worker, thread_id: reviewer.id, project_id: t.project_id.clone() };
    let out = crate::mcp::tools::call(&st, &grant, "record_review", &json!({"id":t.id,"passed":false,"summary":"broken","expected_sha":sha})).await;
    println!("verdict: {out:?}");
    assert!(out.is_err());
    fs::remove_file(&down).unwrap();
    eventually("the label to come off", || !cleared(root)).await;
}

/// A web session at work has the status `cloud_pending`, which isn't one of status::RUNNING. Once it
/// has finished without a new commit, the coordinator is told.
#[tokio::test(flavor = "multi_thread")]
async fn a_web_session_at_work_is_not_cleared() {
    let (d, st, sink, t) = delivered_cloud_fixture(BackendKind::Claude).await;
    let root = d.path();
    { let mut s = st.settings.write().unwrap(); s.notifications = false; s.github_confirm_writes = false; }
    enable_handoffs(&st, &t);
    let sha = "a".repeat(40);
    for (file, content) in [("race", "stable"), ("created", t.branch.as_deref().unwrap()), ("uses-cleared", ""), ("readied", ""), ("head", sha.as_str()), ("comparison", "ahead")] {
        fs::write(root.join(file), content).unwrap();
    }
    st.store.conn().execute("UPDATE threads SET pr_url='https://github.com/org/demo/pull/7' WHERE id=?1", [&t.id]).unwrap();
    st.store.add_item(&t.id, "review", "Reviewer", "ok", Some(&json!({"passed":true,"branch":t.branch,"expected_sha":sha,"commit":sha})), Some("passed"), None).unwrap();
    st.store.add_item(&t.id, "user", "You", "The jump is broken, fix it before this goes out", None, None, None).unwrap();
    let t = st.store.thread(&t.id).unwrap();
    assert!(t.status == "cloud_pending" && autopilot::web_session_active(&st.store, &t).unwrap());
    crate::projects::clear_sweep::run(&st, &sink).await;
    let told = || st.store.items(&t.id, None).unwrap().iter().any(|i| i.text.contains("was sent a message after its latest review"));
    assert!(!root.join("labels").exists() && !told());
    st.store.conn().execute("UPDATE threads SET status='done' WHERE id=?1", [&t.id]).unwrap();
    st.claude_polls.lock().unwrap().clear();
    crate::projects::clear_sweep::run(&st, &sink).await;
    assert!(!root.join("labels").exists() && told());
}

/// The coordinator sent a worker's commit to review that was already marked done. The review is lost,
/// or ends without its verdict line: Council starts one other, and says when that one is no use either.
#[tokio::test(flavor = "multi_thread")]
async fn an_asked_review_of_a_finished_worker_is_replaced_once() {
    for case in ["lost", "no verdict", "stopped before", "stopped before, idle", "replaced before", "not needed", "long ago", "another one runs"] {
        let l = lost_review(false).await;
        let root = l.d.path();
        fs::create_dir(root.join("branches")).unwrap();
        fs::create_dir(root.join("messages")).unwrap();
        fs::write(root.join("branches/codex+work"), &l.head).unwrap();
        l.st.settings.write().unwrap().claude_path = root.join("fake").display().to_string();
        let run = |sql: &str, id: &str| { l.st.store.conn().execute(sql, [id]).unwrap(); };
        run("DELETE FROM autopilot_actions WHERE thread_id=?1", &l.t.id);
        run("UPDATE threads SET created_by='cloud-review' WHERE id=?1", &l.id);
        if case != "stopped before, idle" { run("UPDATE threads SET status='done' WHERE id=?1", &l.t.id); }
        crate::orchestration::dispatch::attach(&l.st.store, &l.reviewer(), &json!({"review_of": l.t.id})).ok();
        autopilot::pin_review_head(&l.st, &l.id, &l.head);
        l.quiet(if case == "long ago" { 3 * 24 * 60 } else { 50 });
        let earlier = |action: &str| l.st.store.conn().execute("INSERT INTO autopilot_actions(thread_id,sha,action,detail,created_at,completed) VALUES(?1,?2,?3,'Council could not start a reviewer',1,1)", rusqlite::params![l.t.id, l.head, action]).unwrap();
        // From before the coordinator sent the commit to review itself.
        if case.starts_with("stopped before") { earlier("escalate"); }
        if case == "replaced before" { earlier("lost:gone"); }
        if case != "lost" && !case.starts_with("stopped before") {
            run("UPDATE threads SET status='stopped', updated_at=1, cloud_monitor=json_set(cloud_monitor,'$.state','completed') WHERE id=?1", &l.id);
        }
        match case {
            "not needed" => crate::projects::auto_publish::set_aside(&l.st, &l.t.id, "T9 covers it").unwrap(),
            "another one runs" => {
                let o = l.st.store.insert_thread(&l.t.project_id, "Review", "x", "codex", l.t.account_id.as_deref().unwrap(), None, "read_only", "cloud-review", "worker", true).unwrap();
                crate::orchestration::dispatch::attach(&l.st.store, &o, &json!({"review_of": l.t.id})).unwrap();
                l.st.store.set_thread_status(&o.id, "working", None).unwrap();
                autopilot::pin_review_head(&l.st, &o.id, &l.head);
            }
            _ => {}
        }
        for _ in 0..2 {
            autopilot::reconcile(&l.st, &l.sink).await;
        }
        let new: Vec<_> = reviewers(&l.st, &l.t).into_iter().filter(|r| r.id != l.id && r.created_by == "autopilot").collect();
        assert_eq!(new.len(), usize::from(matches!(case, "lost" | "no verdict" | "stopped before" | "stopped before, idle")), "{case}: {:?}", l.st.store.items(&l.t.id, None).unwrap());
        let unreviewed = || l.st.store.items(&l.t.id, None).unwrap().iter().filter(|i| i.text.contains("already replaced a review of that commit once")).count();
        assert_eq!(unreviewed(), usize::from(case == "replaced before"), "{case}");
        let Some(new) = new.first() else { continue };
        launch_settled(&l.st, new).await;
        // It isn't put away because its worker is done.
        l.st.claude_polls.lock().unwrap().clear();
        autopilot::reconcile(&l.st, &l.sink).await;
        assert_eq!(l.st.store.thread(&new.id).unwrap().status, "cloud_pending", "{case}");
        if case != "no verdict" {
            let sha = "3".repeat(40);
            fs::write(root.join("messages").join(&sha), format!("Review\n\n{}\nCOUNCIL_VERDICT: PASS {}", claude_cloud::done_line(new, 0), l.head)).unwrap();
            fs::write(root.join("branches").join(new.branch.as_deref().unwrap().replace('/', "+")), sha).unwrap();
            l.st.claude_polls.lock().unwrap().clear();
            autopilot::reconcile(&l.st, &l.sink).await;
            assert!(l.st.store.items(&l.t.id, None).unwrap().iter().any(|i| i.kind == "review" && i.status.as_deref() == Some("passed")));
        } else {
            // Asked once, then given up.
            for _ in 0..3 {
                hours_pass(&l.st, new, 5);
                l.st.claude_polls.lock().unwrap().clear();
                autopilot::reconcile(&l.st, &l.sink).await;
            }
            assert_eq!(unreviewed(), 1, "{:?}", l.st.store.items(&l.t.id, None).unwrap());
        }
        assert_eq!(reviewers(&l.st, &l.t).into_iter().filter(|r| r.created_by == "autopilot").count(), 1);
    }
}

/// No other review can be started, on a commit where Council had stopped once before: that is said
/// again, once, and it isn't tried over and over.
#[tokio::test(flavor = "multi_thread")]
async fn a_replacement_that_cannot_start_is_told_about_once() {
    let l = lost_review(false).await;
    let root = l.d.path();
    fs::create_dir(root.join("branches")).unwrap();
    fs::create_dir(root.join("messages")).unwrap();
    fs::write(root.join("branches/codex+work"), &l.head).unwrap();
    l.st.settings.write().unwrap().claude_path = root.join("fake").display().to_string();
    fs::write(root.join("refuse-launch"), "").unwrap();
    let run = |sql: &str, id: &str| { l.st.store.conn().execute(sql, [id]).unwrap(); };
    run("DELETE FROM autopilot_actions WHERE thread_id=?1", &l.t.id);
    run("UPDATE threads SET created_by='cloud-review' WHERE id=?1", &l.id);
    run("UPDATE threads SET status='done' WHERE id=?1", &l.t.id);
    crate::orchestration::dispatch::attach(&l.st.store, &l.reviewer(), &json!({"review_of": l.t.id})).ok();
    autopilot::pin_review_head(&l.st, &l.id, &l.head);
    l.quiet(50);
    l.st.store.conn().execute("INSERT INTO autopilot_actions(thread_id,sha,action,detail,created_at,completed) VALUES(?1,?2,'escalate','an old reason',1,1)", rusqlite::params![l.t.id, l.head]).unwrap();
    for _ in 0..4 {
        l.st.claude_polls.lock().unwrap().clear();
        autopilot::reconcile(&l.st, &l.sink).await;
    }
    let items = l.st.store.items(&l.t.id, None).unwrap();
    assert_eq!(items.iter().filter(|i| i.text.contains("Council stopped handing off")).count(), 1, "{items:?}");
}

// ---- Lost reviews: no questions, saved verdicts, replacements ----

impl LostReview {
    fn sql(&self, sql: &str, args: impl rusqlite::Params) {
        self.st.store.conn().execute(sql, args).unwrap();
    }

    /// The review started `minutes` earlier, too, and nothing was heard since.
    fn lost_for(&self, minutes: i64) {
        self.quiet(minutes);
        self.sql("UPDATE autopilot_actions SET created_at=created_at-?2 WHERE thread_id=?1", rusqlite::params![self.t.id, minutes * 60_000]);
    }

    /// A message on the reviewer's timeline from `minutes` ago. The task's own is its final answer.
    fn said(&self, kind: &str, label: &str, text: &str, minutes: i64) {
        self.says(kind, label, text, minutes, (kind == "assistant").then(|| json!({"final": true})));
    }

    fn says(&self, kind: &str, label: &str, text: &str, minutes: i64, data: Option<serde_json::Value>) {
        let item = self.st.store.add_item(&self.id, kind, label, text, data.as_ref(), None, None).unwrap();
        self.sql("UPDATE thread_items SET created_at=created_at-?2 WHERE id=?1", rusqlite::params![item.id, minutes * 60_000]);
    }

    fn verdict_line(&self, word: &str) -> String {
        format!("Read it all.\nCOUNCIL_VERDICT: {word} {}", self.head)
    }

    fn step(&self, action: &str, detail: Option<&str>) {
        self.sql("INSERT INTO autopilot_actions(thread_id,sha,action,detail,created_at,completed) VALUES(?1,?2,?3,?4,?5,1)",
            rusqlite::params![self.t.id, self.head, action, detail, now_ms()]);
    }

    fn steps(&self, prefix: &str) -> usize {
        autopilot::history(&self.st, &self.t.id).unwrap().iter().filter(|c| c.action.starts_with(prefix)).count()
    }

    /// Verdicts recorded on the worker, oldest first.
    fn verdicts(&self) -> Vec<bool> {
        self.st.store.items(&self.t.id, None).unwrap().iter().filter(|i| i.kind == "review").map(|i| i.data.as_ref().unwrap()["passed"] == true).collect()
    }

    fn worker(&self) -> String {
        self.st.store.thread(&self.t.id).unwrap().status
    }

    fn account(&self, name: &str) -> String {
        let folder = self.d.path().join(name);
        fs::create_dir_all(&folder).unwrap();
        self.st.store.add_account(BackendKind::Codex, name, Some(&folder)).unwrap().id
    }

    /// The work needs two passes, neither from its author's account.
    fn critical(&self) {
        let author = self.account("author");
        self.sql("UPDATE threads SET account_id=?2 WHERE id=?1", [&self.t.id, &author]);
        crate::orchestration::dispatch::attach(&self.st.store, &self.t, &json!({"risk":"critical","task_kind":"implementation"})).unwrap();
        assert!(crate::orchestration::dispatch::critical(&self.st.store, &self.st.store.thread(&self.t.id).unwrap()).unwrap());
    }

    /// Another review of the same commit, by `by`, in this status.
    fn other(&self, by: &str, account: &str, status: &str) -> Thread {
        let o = self.st.store.insert_thread(&self.t.project_id, "Review", "x", "codex", account, None, "read_only", by, "worker", true).unwrap();
        crate::orchestration::dispatch::attach(&self.st.store, &o, &json!({"review_of": self.t.id})).unwrap();
        self.sql("UPDATE threads SET status=?2 WHERE id=?1", [&o.id, status]);
        if by == "autopilot" { self.step("review:2", Some(&o.id)); } else { autopilot::pin_review_head(&self.st, &o.id, &self.head); }
        self.st.store.thread(&o.id).unwrap()
    }

    fn exists(&self, id: &str) -> bool {
        self.st.store.threads(Some(&self.t.project_id)).unwrap().iter().any(|t| t.id == id)
    }
}

/// The review had sent its verdict before the stream ended: it is recorded as it is, without
/// another turn. Anything less than that exact evidence is not a verdict.
#[tokio::test(flavor = "multi_thread")]
async fn a_verdict_sent_before_the_stream_was_lost_is_recorded_without_a_question() {
    for (word, passed) in [("PASS", true), ("FAIL", false)] {
        let l = lost_review(false).await;
        l.said("assistant", "Codex", &l.verdict_line(word), 0);
        l.pass().await;
        assert!(l.verdicts().is_empty(), "the task may still have more to say");
        l.sql("UPDATE thread_items SET created_at=created_at-300000 WHERE thread_id=?1", [&l.id]);
        l.quiet(6);
        autopilot::reconcile(&l.st, &l.sink).await;
        assert_eq!(l.verdicts(), [passed]);
        assert!(l.asked().is_empty(), "{:?}", l.asked());
        assert_eq!(l.reviewer().status, "done");
        if passed {
            eventually("the worker to be done", || l.worker() == "done").await;
        } else {
            eventually("the correction", || l.steps("correct") == 1).await;
        }
    }
    for case in ["another commit", "worked on", "written to", "quoted", "progress", "unmarked", "progress since"] {
        let l = lost_review(false).await;
        l.touch("die");
        let text = match case {
            "another commit" => format!("COUNCIL_VERDICT: PASS {}", "a".repeat(40)),
            "quoted" => format!("{}\nI still have to run the tests.", l.verdict_line("PASS")),
            _ => l.verdict_line("PASS"),
        };
        match case {
            "progress" => l.says("assistant", "Codex", &text, 5, Some(json!({"final": false}))),
            "unmarked" => l.says("assistant", "Codex", &text, 5, None),
            _ => l.said("assistant", "Codex", &text, 5),
        }
        match case {
            "progress since" => l.says("assistant", "Codex", "I will run one more check.", 5, Some(json!({"final": false}))),
            "worked on" => l.said("tool", "Codex", "cargo test", 5),
            "written to" => l.said("user", "Coordinator", "Look at the tests too", 5),
            _ => {}
        }
        l.quiet(6);
        l.pass().await;
        assert!(l.verdicts().is_empty(), "{case}");
        assert!(l.asked().is_empty(), "{case}");
        assert_eq!(l.worker(), "idle", "{case}");
    }
}

/// The worker pushed again: the old verdict passes nothing, and nobody is asked about the old commit.
#[tokio::test(flavor = "multi_thread")]
async fn a_saved_verdict_does_not_count_for_a_newer_commit() {
    let l = lost_review(false).await;
    l.touch("die");
    push(l.d.path(), &l.d.path().join("cloud"), "more");
    l.said("assistant", "Codex", &l.verdict_line("PASS"), 5);
    l.quiet(6);
    autopilot::reconcile(&l.st, &l.sink).await;
    l.quiet(6);
    l.pass().await;
    assert!(l.verdicts().is_empty() && l.asked().is_empty());
    assert_ne!(l.worker(), "done");
}

/// A completed review whose monitor was stopped before its verdict was recorded isn't sent on again.
#[tokio::test(flavor = "multi_thread")]
async fn a_completed_review_found_stopped_keeps_its_verdict() {
    let l = lost_review(false).await;
    crate::projects::stop(&l.st, &l.id).await.unwrap();
    launch_settled(&l.st, &l.reviewer()).await;
    l.said("assistant", "Codex", &l.verdict_line("PASS"), 0);
    completed_turn(&l.st, &l.reviewer());
    l.sql("UPDATE threads SET status='stopped' WHERE id=?1", [&l.id]);
    autopilot::reconcile(&l.st, &l.sink).await;
    assert_eq!(l.verdicts(), [true]);
    assert!(l.asked().is_empty(), "{:?}", l.asked());
    eventually("the worker to be done", || l.worker() == "done").await;
}

/// The lost review's verdict comes in after all while its replacement still waits in the queue. That
/// one is taken back, unless critical work needs it for its second account or somebody wrote to it.
#[tokio::test(flavor = "multi_thread")]
async fn a_late_verdict_takes_back_the_queued_replacement() {
    for case in ["ordinary", "critical", "written to", "failed"] {
        let l = lost_review(false).await;
        if case == "critical" { l.critical(); }
        let queued = l.other("autopilot", &l.account("second"), "queued");
        l.step(&format!("lost:{}", l.id), None);
        if case == "written to" {
            l.st.store.add_item(&queued.id, "user", "You", "Look at the migration", None, None, None).unwrap();
        }
        l.said("assistant", "Codex", &l.verdict_line(if case == "failed" { "FAIL" } else { "PASS" }), 5);
        l.quiet(6);
        // Nothing starts from the queue in this test.
        l.sql("UPDATE threads SET account_id=NULL WHERE id=?1", [&queued.id]);
        for _ in 0..2 {
            autopilot::reconcile(&l.st, &l.sink).await;
        }
        assert_eq!(l.verdicts(), [case != "failed"], "{case}");
        let kept = matches!(case, "critical" | "written to");
        if kept {
            assert!(l.exists(&queued.id), "{case}");
        } else {
            eventually("the queued review to go", || !l.exists(&queued.id)).await;
            eventually("its slot to be free", || l.steps("review:2") == 0).await;
        }
        assert_eq!(l.steps("review:2"), usize::from(kept), "{case}");
        if case == "critical" {
            assert_eq!(l.worker(), "idle", "one account is not enough");
        }
    }
}

/// Another review of the commit is still under way, so a lost one needs no replacement and nobody
/// has to decide anything. Critical work needs both. Once the other one ends without a verdict, the
/// lost one is replaced after all.
#[tokio::test(flavor = "multi_thread")]
async fn a_review_under_way_is_not_duplicated() {
    for critical in [false, true] {
        let l = lost_review(false).await;
        l.touch("die");
        if critical { l.critical(); }
        // Claude's web session could take the replacement at once.
        l.st.settings.write().unwrap().claude_path = l.d.path().join("fake").display().to_string();
        let other = l.other("cloud-review", &l.account("second"), "working");
        for _ in 0..2 {
            l.lost_for(50);
            l.pass().await;
        }
        assert_eq!(l.steps("lost"), usize::from(critical), "{:?}", autopilot::history(&l.st, &l.t.id));
        if critical { continue; }
        assert_eq!(reviewers(&l.st, &l.t).len(), 1);
        l.st.store.set_thread_status(&other.id, "done", None).unwrap();
        l.lost_for(50);
        l.pass().await;
        assert_eq!(l.steps("lost:"), 1, "{:?}", autopilot::history(&l.st, &l.t.id));
    }
}

/// What the user put away is neither asked, answered for nor replaced.
#[tokio::test(flavor = "multi_thread")]
async fn an_archived_review_or_worker_is_left_alone() {
    for worker in [false, true] {
        let l = lost_review(false).await;
        let id = if worker { &l.t.id } else { &l.id };
        if !worker {
            crate::projects::stop(&l.st, &l.id).await.unwrap();
            launch_settled(&l.st, &l.reviewer()).await;
        }
        crate::orchestration::archive::archive(&l.st.store.conn(), &l.t.project_id, std::slice::from_ref(id), "x", now_ms()).unwrap();
        l.said("assistant", "Codex", &l.verdict_line("PASS"), 5);
        for minutes in [6, 50] {
            l.lost_for(minutes);
            l.pass().await;
        }
        assert!(l.asked().is_empty() && l.verdicts().is_empty());
        assert_eq!((l.steps("lost"), reviewers(&l.st, &l.t).len(), l.reviewer().status.as_str()), (0, 1, if worker { "working" } else { "stopped" }));
    }
}

/// One reviewer contradicts itself: its failure counts after its pass, never the other way round.
#[tokio::test(flavor = "multi_thread")]
async fn a_failure_after_a_pass_counts_and_a_pass_after_a_failure_does_not() {
    for (first, second, recorded) in [("PASS", "FAIL", &[true, false][..]), ("FAIL", "PASS", &[false][..]), ("PASS", "PASS", &[true][..])] {
        let l = lost_review(false).await;
        // Nothing follows from one verdict here.
        l.critical();
        crate::projects::stop(&l.st, &l.id).await.unwrap();
        l.sql("UPDATE threads SET created_by='cloud-review' WHERE id=?1", [&l.id]);
        crate::orchestration::dispatch::attach(&l.st.store, &l.reviewer(), &json!({"review_of": l.t.id})).ok();
        autopilot::pin_review_head(&l.st, &l.id, &l.head);
        for word in [first, second] {
            cloud_says(&l.st, &l.sink, &l.reviewer(), &l.head, word, "Checked it.").await;
        }
        assert_eq!(l.verdicts(), recorded, "{first} {second}");
    }
}

/// The same while disconnected: the review passed the commit, was asked for more, and its stream was
/// lost after it had sent the opposite. The failure counts, also once the worker is done.
#[tokio::test(flavor = "multi_thread")]
async fn a_failure_sent_before_the_stream_was_lost_counts_after_an_earlier_pass() {
    for (first, second, recorded) in [(true, "FAIL", &[true, false][..]), (true, "PASS", &[true]), (false, "PASS", &[false])] {
        for done in [false, true] {
            let l = lost_review(false).await;
            l.critical();
            let r = l.reviewer();
            l.st.store.add_item(&l.t.id, "review", "Reviewer", "Checked it.", Some(&json!({"passed":first,"commit":l.head,"expected_sha":l.head,
                "by_thread":r.id,"by_account":r.account_id,"by_backend":"codex","branch":"codex/work"})), Some(if first { "passed" } else { "failed" }), None).unwrap();
            if done { l.sql("UPDATE threads SET status='done' WHERE id=?1", [&l.t.id]); }
            // Progress alone changes nothing.
            l.says("assistant", "Codex", &l.verdict_line(second), 5, Some(json!({"final": false})));
            l.quiet(6);
            l.pass().await;
            assert_eq!(l.verdicts(), [first]);
            l.said("assistant", "Codex", &l.verdict_line(second), 5);
            l.quiet(6);
            for _ in 0..2 { l.pass().await; }
            assert_eq!(l.verdicts(), recorded, "{first} {second} {done}");
            assert!(l.asked().is_empty(), "{:?}", l.asked());
            assert_eq!(l.reviewer().status, "done");
        }
    }
}

/// The review sent its final PASS, and then its stream named another task. That session is in
/// quarantine and nothing it said counts, also when Council was closed before it wrote the error.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_in_conflict_approves_nothing() {
    for (conflict, error) in [(false, false), (true, false), (true, true)] {
        let l = lost_review(false).await;
        l.said("assistant", "Codex", &l.verdict_line("PASS"), 5);
        l.quiet(6);
        if conflict {
            let r = l.reviewer();
            l.st.store.pin_codex_receipt(&r.id, r.generation, r.account_id.as_deref().unwrap(), r.cloud_env.as_deref(), "cloud-review-2").unwrap_err();
            assert!(l.reviewer().cloud_monitor.is_none());
        }
        if error { l.said("error", "Council", "Codex cloud session conflict.", 5); }
        for _ in 0..3 { autopilot::reconcile(&l.st, &l.sink).await; }
        if !conflict {
            assert_eq!(l.verdicts(), [true], "the same message counts from a confirmed session");
            continue;
        }
        assert!(l.verdicts().is_empty(), "{error}");
        assert_eq!((l.worker().as_str(), l.reviewer().status.as_str(), l.asked().len()), ("idle", "failed", 0), "{error}");
    }
}

/// The first review's verdict is saved, and a slot is released before the next heartbeat. The queued
/// replacement goes instead of starting, unless critical work or somebody else needs it.
#[tokio::test(flavor = "multi_thread")]
async fn a_replacement_does_not_start_after_the_verdict() {
    for case in ["ordinary", "failed", "critical", "written to", "undecided"] {
        let l = lost_review(false).await;
        if case == "critical" { l.critical(); }
        let queued = l.other("autopilot", &l.account("second"), "queued");
        if case == "written to" {
            l.st.store.add_item(&queued.id, "user", "You", "Look at the migration", None, None, None).unwrap();
        }
        if case != "undecided" {
            let r = l.reviewer();
            l.st.store.add_item(&l.t.id, "review", "Reviewer", "Checked it.", Some(&json!({"passed":case != "failed","commit":l.head,"expected_sha":l.head,
                "by_thread":r.id,"by_account":r.account_id,"by_backend":"codex","branch":"codex/work"})), Some("passed"), None).unwrap();
        }
        let gone = matches!(case, "ordinary" | "failed");
        assert_eq!(autopilot::review_not_needed(&l.st, &queued).unwrap(), gone, "{case}");
        // What is kept doesn't start in this test.
        if !gone { l.sql("UPDATE threads SET account_id=NULL WHERE id=?1", [&queued.id]); }
        crate::projects::queue::start_queued(&l.st, &l.sink).await;
        assert_eq!(l.exists(&queued.id), !gone, "{case}");
        if !gone { assert_eq!(l.st.store.thread(&queued.id).unwrap().status, "queued", "{case}"); }
    }
}

/// A verdict that is saved right before the queue claims its replacement: no other pass took that one
/// back yet, and it still doesn't start. What critical work needs starts, and so does a review whose
/// commit is open. Its verdict afterwards leaves the started one alone.
#[tokio::test(flavor = "multi_thread")]
async fn the_queue_itself_never_claims_a_decided_review() {
    for case in ["ordinary", "failed", "critical", "critical decided", "open"] {
        let l = lost_review(false).await;
        if case.starts_with("critical") { l.critical(); }
        let (first, second) = (l.reviewer().account_id.unwrap(), l.account("second"));
        let queued = l.other("autopilot", &l.account("third"), "queued");
        let project = l.st.store.project(&l.t.project_id).unwrap();
        // Queued the way a cloud launch is.
        l.sql("UPDATE threads SET status='starting' WHERE id=?1", [&queued.id]);
        l.st.store.queue_cloud_launch(&l.st.store.thread(&queued.id).unwrap(), &project, "codex/second-review", "main", None, "Council").unwrap();
        let queued = l.st.store.thread(&queued.id).unwrap();
        assert_eq!(queued.status, "queued");
        let review = |by: &str, account: &str, passed: bool| {
            l.st.store.add_item(&l.t.id, "review", "Reviewer", "Checked it.", Some(&json!({"passed":passed,"commit":l.head,"expected_sha":l.head,
                "by_thread":by,"by_account":account,"by_backend":"codex","branch":"codex/work"})), Some(if passed { "passed" } else { "failed" }), None).unwrap();
        };
        if case != "open" { review(&l.id, &first, case != "failed"); }
        if case == "critical decided" {
            let other = l.other("cloud-review", &second, "done");
            review(&other.id, &second, true);
        }
        crate::projects::queue::recheck(&l.st, &l.sink).await;
        let started = l.st.store.thread(&queued.id).unwrap().status != "queued";
        assert_eq!(started, matches!(case, "critical" | "open"), "{case}: {:?}", l.st.store.thread(&queued.id).unwrap());
        if case == "open" {
            review(&l.id, &first, true);
            crate::projects::queue::start_queued(&l.st, &l.sink).await;
            assert!(l.exists(&queued.id), "one that has started is not removed");
        }
    }
}

/// The reviewer's session changes while Council reads GitHub to record its PASS: another task's ID
/// arrives, or another account, session or run takes over. The PASS is not saved. A session that
/// changes only afterwards leaves the saved one alone.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_that_changes_while_its_verdict_is_recorded_approves_nothing() {
    for case in ["nothing", "conflict", "session", "account", "run", "conflict afterwards"] {
        let l = lost_review(false).await;
        let root = l.d.path();
        let gh = root.join("slow-gh");
        fs::write(&gh, "#!/bin/sh\ndir=$(dirname \"$0\")\n: > \"$dir/reading\"\nfor n in $(seq 400); do [ -f \"$dir/gh-hold\" ] || break; sleep 0.05; done\nexec \"$dir/fake\" \"$@\"\n").unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&gh, fs::Permissions::from_mode(0o700)).unwrap();
        }
        l.said("assistant", "Codex", &l.verdict_line("PASS"), 5);
        l.quiet(6);
        let account = l.account("second");
        l.touch("gh-hold");
        l.st.settings.write().unwrap().gh_path = gh.display().to_string();
        let r = l.reviewer();
        let conflict = || l.st.store.pin_codex_receipt(&r.id, r.generation, r.account_id.as_deref().unwrap(), r.cloud_env.as_deref(), "cloud-review-2").unwrap_err();
        let during = async {
            // The verdict was read and accepted as the task's final answer: only saving it is left.
            eventually("the request to GitHub", || root.join("reading").exists()
                && autopilot::history(&l.st, &l.id).unwrap().iter().any(|c| c.action == "cloud-verdict")).await;
            assert!(l.verdicts().is_empty());
            match case {
                "conflict" => { conflict(); }
                "session" => l.sql("UPDATE threads SET session_id='cloud-review-2' WHERE id=?1", [&l.id]),
                "account" => l.sql("UPDATE threads SET account_id=?2 WHERE id=?1", [&l.id, &account]),
                "run" => l.sql("UPDATE threads SET generation=generation+1 WHERE id=?1", [&l.id]),
                _ => {}
            }
            fs::remove_file(root.join("gh-hold")).unwrap();
        };
        tokio::join!(autopilot::reconcile(&l.st, &l.sink), during);
        if case == "conflict afterwards" { conflict(); }
        if matches!(case, "nothing" | "conflict afterwards") {
            assert_eq!(l.verdicts(), [true], "{case}");
            continue;
        }
        assert!(l.verdicts().is_empty(), "{case}");
        assert_ne!(l.worker(), "done", "{case}");
        // Nothing is used up: a run that is confirmed can still answer.
        assert!(autopilot::history(&l.st, &l.id).unwrap().iter().all(|c| c.action != "cloud-verdict"), "{case}");
    }
}

/// With handoffs off Council replaces nothing, so the coordinator hears once that its review is lost.
#[tokio::test(flavor = "multi_thread")]
async fn a_lost_review_is_reported_once_with_handoffs_off() {
    let l = lost_review(false).await;
    l.sql("UPDATE threads SET created_by='cloud-review' WHERE id=?1", [&l.id]);
    l.sql("DELETE FROM autopilot_actions WHERE thread_id=?1", [&l.t.id]);
    crate::orchestration::dispatch::attach(&l.st.store, &l.reviewer(), &json!({"task_kind":"review","review_of":l.t.id,"routing_fallback":true})).unwrap();
    autopilot::pin_review_head(&l.st, &l.id, &l.head);
    l.st.settings.write().unwrap().autonomous_handoffs = false;
    l.touch("die");
    for _ in 0..3 {
        l.quiet(6);
        l.pass().await;
    }
    assert_eq!((l.asked().len(), l.steps("lost-review:")), (0, 0));
    l.quiet(50);
    for _ in 0..3 {
        autopilot::reconcile(&l.st, &l.sink).await;
    }
    assert_eq!((l.steps("lost-review:"), l.asked().len(), l.worker().as_str()), (1, 0, "idle"));
}

// ---- Failures across reviewers, evidence, scheduling and cancellation ----

impl LostReview {
    /// A review of this commit by `r` as it is saved on the worker.
    fn review(&self, r: &Thread, passed: bool) {
        self.st.store.add_item(&self.t.id, "review", "Reviewer", if passed { "Fine." } else { "Broken parser." }, Some(&json!({"passed":passed,"commit":self.head,"expected_sha":self.head,
            "by_thread":r.id,"by_account":r.account_id,"by_backend":"codex","branch":"codex/work"})), Some(if passed { "passed" } else { "failed" }), None).unwrap();
    }

    /// A cloud reviewer that the coordinator started, whose turn is over with this last message.
    fn answered(&self, account: &str, text: &str) -> Thread {
        let r = self.other("cloud-review", account, "idle");
        self.sql("UPDATE threads SET session_id='cloud-review-9', cloud_phase='sent', cloud_env=NULL WHERE id=?1", [&r.id]);
        self.st.store.add_item(&r.id, "assistant", "Codex", text, None, None, None).unwrap();
        completed_turn(&self.st, &r);
        self.st.store.thread(&r.id).unwrap()
    }

    /// Put away, also while its lost turn still counts as running.
    fn put_away(&self, id: &str) {
        let c = self.st.store.conn();
        crate::orchestration::archive::init(&c).unwrap();
        c.execute("INSERT INTO archived_threads VALUES(?1,?2,'x')", rusqlite::params![id, now_ms()]).unwrap();
    }

    /// A model on every Codex account that the router may pick for critical reviews.
    fn models(&self) {
        let accounts = self.st.store.accounts().unwrap();
        let c = self.st.store.conn();
        for a in accounts.into_iter().filter(|a| a.kind == BackendKind::Codex).map(|a| a.id) {
            let row = json!({"id":"fixture-codex","account_id":a,"provider":"codex","source":"offline_fixture","account_available":true,"verified":true,"billing":"unknown",
                "efforts":["medium","high"],"speeds":["standard"],"capabilities":["review","coding","leadership"]});
            c.execute("INSERT INTO orchestration_models VALUES(?1,'fixture-codex',?2)", [a.as_str(), &row.to_string()]).unwrap();
            for surface in ["local", "cloud"] {
                c.execute("INSERT OR REPLACE INTO orchestration_subscription VALUES(?1,'codex','fixture-codex',?2,0,?3,1)", rusqlite::params![a, surface, i64::MAX]).unwrap();
            }
        }
    }

    /// Every request to GitHub fails from now on, as without a connection, or works again.
    fn github(&self, up: bool) {
        use std::os::unix::fs::PermissionsExt;
        let gh = self.d.path().join("maybe-gh");
        fs::write(&gh, "#!/bin/sh\ndir=$(dirname \"$0\")\n[ -f \"$dir/gh-once\" ] && { rm \"$dir/gh-once\"; echo 'error connecting to api.github.com' >&2; exit 1; }\n[ -f \"$dir/gh-down\" ] && { echo 'error connecting to api.github.com' >&2; exit 1; }\nexec \"$dir/fake\" \"$@\"\n").unwrap();
        fs::set_permissions(&gh, fs::Permissions::from_mode(0o700)).unwrap();
        if up { let _ = fs::remove_file(self.d.path().join("gh-down")); } else { self.touch("gh-down"); }
        self.st.settings.write().unwrap().gh_path = gh.display().to_string();
    }

    /// A queued review of the current commit by Council itself, queued the way a cloud launch is.
    fn queued(&self, account: &str) -> Thread {
        let q = self.other("autopilot", account, "starting");
        let project = self.st.store.project(&self.t.project_id).unwrap();
        self.st.store.queue_cloud_launch(&self.st.store.thread(&q.id).unwrap(), &project, "codex/second-review", "main", None, "Council").unwrap();
        self.st.store.thread(&q.id).unwrap()
    }

    fn status(&self, id: &str) -> String {
        self.st.store.thread(id).unwrap().status
    }
}

/// One reviewer failed the commit and another one passes it, in either order: the publication gates
/// stay shut until a new commit has passed.
#[tokio::test(flavor = "multi_thread")]
async fn a_failure_by_one_reviewer_stands_whatever_another_one_says() {
    for order in ["fail, pass", "pass, fail"] {
        let l = lost_review(false).await;
        let gate = || async {
            let t = l.st.store.thread(&l.t.id).unwrap();
            let all = [crate::projects::review_gate(&l.st, &t).await.map(|_| ()), crate::projects::publication::completion_gate(&l.st, &t).await.map(|_| ()),
                crate::projects::publication::published(&l.st, &t, &l.head).map(|_| ())];
            assert!(all.iter().all(|r| r.is_ok() == all[0].is_ok()), "{all:?}");
            (all[0].is_ok(), autopilot::passed(&l.st, &t).await.unwrap())
        };
        // The replacement's verdict is saved; the first review's is recovered from its lost turn.
        let other = l.other("cloud-review", &l.account("second"), "done");
        l.review(&l.reviewer(), true);
        assert_eq!(gate().await, (true, true), "one pass is enough on its own");
        l.sql("DELETE FROM thread_items WHERE thread_id=?1 AND kind='review'", [&l.t.id]);
        let first = order == "fail, pass";
        l.review(&other, !first);
        l.said("assistant", "Codex", &l.verdict_line(if first { "PASS" } else { "FAIL" }), 5);
        l.quiet(6);
        // The worker isn't sent on in this test.
        l.sql("UPDATE threads SET status='done' WHERE id=?1", [&l.t.id]);
        l.pass().await;
        assert_eq!(l.verdicts(), [!first, first], "{order}: both are kept");
        assert_eq!(gate().await, (false, false), "{order}");
    }
}

/// What is saved about the review doesn't prove a verdict: nothing is recorded, whether its stream was
/// lost or its turn is over.
#[tokio::test(flavor = "multi_thread")]
async fn a_verdict_without_trustworthy_evidence_is_not_recorded() {
    for completed in [false, true] {
        for case in ["sound", "stream of another task", "follow-up of another task", "receipt of another task", "receipt of another run", "earlier turn", "progress", "message waits", "written to"] {
            let l = lost_review(false).await;
            l.st.settings.write().unwrap().autonomous_handoffs = true;
            let r = l.reviewer();
            match case {
                "follow-up of another task" => {
                    l.st.store.add_item(&r.id, "user", "Coordinator", "Go on", Some(&json!({"session":"another-task","account":r.account_id,"env":r.cloud_env})), Some("cloud_sent"), None).unwrap();
                }
                "receipt of another task" => {
                    l.st.store.add_item(&r.id, "system", "Council", "Stopped watching", Some(&json!({"codex_receipt":{"turn":"x","session":null,"account":null,"env":null}})), None, None).unwrap();
                }
                "progress" => l.said("assistant", "Codex", "My earlier report.", 5),
                "message waits" => {
                    let m = l.st.store.enqueue_codex_followup(&r, "Coordinator", "Look at the migration too").unwrap();
                    l.sql("UPDATE thread_items SET status='cloud_pending' WHERE id=?1", [&m.id]);
                }
                _ => {}
            }
            l.says("assistant", "Codex", &l.verdict_line("PASS"), 5, Some(json!({"final": case != "progress"})));
            if case == "written to" { l.said("user", "Coordinator", "Look at the migration too", 5); }
            l.quiet(6);
            if completed {
                // Nothing would send what waits in this test.
                crate::projects::stop(&l.st, &l.id).await.unwrap();
                launch_settled(&l.st, &l.reviewer()).await;
                completed_turn(&l.st, &l.reviewer());
                l.sql("UPDATE threads SET status='stopped' WHERE id=?1", [&l.id]);
            }
            match case {
                "receipt of another run" => l.sql("UPDATE threads SET cloud_monitor=json_set(cloud_monitor,'$.receipt_binding',json(?2)) WHERE id=?1",
                    rusqlite::params![l.id, json!({"generation":r.generation+7,"session":r.session_id,"account":r.account_id,"env":r.cloud_env}).to_string()]),
                // The task did more after it, so this message ended another turn or none.
                "earlier turn" => l.sql("UPDATE threads SET cloud_monitor=json_set(cloud_monitor,'$.last_activity',?2) WHERE id=?1", rusqlite::params![l.id, now_ms() - 60_000]),
                _ => {}
            }
            if case == "earlier turn" && !completed { l.sql("UPDATE thread_items SET created_at=created_at-3600000 WHERE thread_id=?1 AND kind='assistant'", [&l.id]); l.quiet(6); }
            if case == "stream of another task" {
                l.st.store.add_events("thread", &r.id, &[r#"{"type":"thread.started","thread_id":"another-task"}"#.into()]).unwrap();
            }
            // Only what can record a saved verdict: nothing goes out from here.
            autopilot::reconcile(&l.st, &l.sink).await;
            assert_eq!(l.verdicts(), if case == "sound" { vec![true] } else { vec![] }, "{case}, completed: {completed}");
        }
    }
}

/// Something changes while GitHub is read for the verdict: another instruction, a later message, or the
/// user puts the review or the worker away. The PASS is not saved, and nothing is used up.
#[tokio::test(flavor = "multi_thread")]
async fn a_verdict_overtaken_while_it_is_recorded_is_not_saved() {
    use std::os::unix::fs::PermissionsExt;
    for completed in [false, true] {
        for case in ["nothing", "instruction", "message", "review archived", "worker archived"] {
            let l = lost_review(false).await;
            let root = l.d.path();
            let gh = root.join("slow-gh");
            fs::write(&gh, "#!/bin/sh\ndir=$(dirname \"$0\")\n: > \"$dir/reading\"\nfor n in $(seq 400); do [ -f \"$dir/gh-hold\" ] || break; sleep 0.05; done\nexec \"$dir/fake\" \"$@\"\n").unwrap();
            fs::set_permissions(&gh, fs::Permissions::from_mode(0o700)).unwrap();
            l.said("assistant", "Codex", &l.verdict_line("PASS"), 5);
            l.quiet(6);
            if completed {
                crate::projects::stop(&l.st, &l.id).await.unwrap();
                launch_settled(&l.st, &l.reviewer()).await;
                completed_turn(&l.st, &l.reviewer());
            }
            l.touch("gh-hold");
            l.st.settings.write().unwrap().gh_path = gh.display().to_string();
            let during = async {
                eventually("the request to GitHub", || root.join("reading").exists()
                    && autopilot::history(&l.st, &l.id).unwrap().iter().any(|c| c.action == "cloud-verdict")).await;
                match case {
                    "instruction" => { l.st.store.add_item(&l.id, "user", "Coordinator", "Look at the migration too", None, Some("cloud_sent"), None).unwrap(); }
                    "message" => { l.st.store.add_item(&l.id, "assistant", "Codex", "One more thing to check.", Some(&json!({"final": false})), None, None).unwrap(); }
                    "review archived" => l.put_away(&l.id),
                    "worker archived" => l.put_away(&l.t.id),
                    _ => {}
                }
                fs::remove_file(root.join("gh-hold")).unwrap();
            };
            tokio::join!(async { if completed { autopilot::advance(&l.st, &l.sink, &l.id).await } else { autopilot::reconcile(&l.st, &l.sink).await } }, during);
            assert_eq!(l.verdicts(), if case == "nothing" { vec![true] } else { vec![] }, "{case}, completed: {completed}");
            if case != "nothing" {
                assert!(autopilot::history(&l.st, &l.id).unwrap().iter().all(|c| c.action != "cloud-verdict"), "{case}, completed: {completed}");
            }
        }
    }
}

/// An archived review or worker gets no verdict on any path: a turn that just ended, for Council or
/// for the coordinator, or a reviewer that records one itself.
#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_recorded_for_archived_work() {
    for worker in [false, true] {
        for by in ["autopilot", "cloud-review", "local"] {
            let l = lost_review(false).await;
            let r = match by {
                "autopilot" => {
                    crate::projects::stop(&l.st, &l.id).await.unwrap();
                    launch_settled(&l.st, &l.reviewer()).await;
                    l.said("assistant", "Codex", &l.verdict_line("PASS"), 0);
                    completed_turn(&l.st, &l.reviewer());
                    l.reviewer()
                }
                "cloud-review" => l.answered(&l.account("second"), &l.verdict_line("PASS")),
                _ => l.st.store.create_thread(&l.t.project_id, "Review", "x", "codex", &l.account("second"), None, "read_only", "user").unwrap(),
            };
            l.put_away(if worker { &l.t.id } else { &r.id });
            if by == "local" {
                let grant = crate::mcp::Grant { owner: crate::mcp::Owner::Worker, thread_id: r.id.clone(), project_id: l.t.project_id.clone() };
                let e = crate::mcp::tools::call(&l.st, &grant, "record_review", &json!({"id":l.t.id,"passed":true,"summary":"ok","expected_sha":l.head})).await.unwrap_err();
                assert!(format!("{e:#}").contains("archived"), "{e:#}");
            } else {
                autopilot::advance(&l.st, &l.sink, &r.id).await;
                autopilot::reconcile(&l.st, &l.sink).await;
            }
            assert!(l.verdicts().is_empty(), "{by}, worker archived: {worker}");
        }
    }
}

/// One request to GitHub fails while a saved verdict is checked. The next pass records it; in between
/// nobody is asked for it.
#[tokio::test(flavor = "multi_thread")]
async fn a_verdict_check_that_fails_once_asks_nobody() {
    let l = lost_review(false).await;
    l.said("assistant", "Codex", &l.verdict_line("PASS"), 11);
    l.quiet(11);
    l.github(true);
    l.touch("gh-once");
    l.pass().await;
    assert!(!l.d.path().join("gh-once").exists(), "GitHub was read");
    assert_eq!((l.asked().len(), l.questions(), l.verdicts()), (0, 0, vec![]));
    l.pass().await;
    assert_eq!((l.asked().len(), l.questions(), l.verdicts()), (0, 0, vec![true]));
}

/// The review's final answer is saved, but GitHub can't be read to check it. Nobody is asked again and
/// nothing takes its place, however long that lasts. It is said once, and the verdict is recorded once
/// GitHub is back.
#[tokio::test(flavor = "multi_thread")]
async fn a_saved_verdict_waits_for_github_without_another_request() {
    for completed in [false, true] {
        let l = lost_review(false).await;
        l.said("assistant", "Codex", &l.verdict_line("PASS"), 5);
        l.quiet(6);
        if completed {
            crate::projects::stop(&l.st, &l.id).await.unwrap();
            launch_settled(&l.st, &l.reviewer()).await;
            completed_turn(&l.st, &l.reviewer());
        }
        l.github(false);
        for _ in 0..6 {
            if !completed { l.lost_for(50); }
            l.sql("UPDATE autopilot_actions SET created_at=created_at-60000000 WHERE thread_id=?1 AND action LIKE 'cloud-verdict-retry:%'", [&l.id]);
            autopilot::reconcile(&l.st, &l.sink).await;
        }
        assert!(l.verdicts().is_empty());
        let users = l.st.store.items(&l.id, None).unwrap().iter().filter(|i| i.kind == "user" && i.label == "Council" && i.text != l.reviewer().task).count();
        assert_eq!((l.asked().len(), users, l.steps("lost"), reviewers(&l.st, &l.t).len()), (0, 0, 0, 1), "completed: {completed}");
        assert_eq!(l.steps("unchecked-verdict:"), 1);
        l.github(true);
        if !completed { l.lost_for(50); }
        l.sql("UPDATE autopilot_actions SET created_at=created_at-60000000 WHERE thread_id=?1 AND action LIKE 'cloud-verdict-retry:%'", [&l.id]);
        autopilot::reconcile(&l.st, &l.sink).await;
        assert_eq!(l.verdicts(), [true], "completed: {completed}");
        eventually("the worker to be done", || l.worker() == "done").await;
    }
}

/// Before Council starts a review it counts everyone who reviews the commit already: the coordinator's
/// own review, and one whose saved verdict only has to be recorded. Critical work gets exactly the
/// account that is missing.
#[tokio::test(flavor = "multi_thread")]
async fn reviews_are_counted_across_everyone_who_started_them() {
    for case in ["coordinator, at work", "coordinator, saved verdict", "critical", "critical, two at work", "critical, not eligible", "none"] {
        let l = lost_review(false).await;
        if case.starts_with("critical") { l.critical(); }
        // Council's own first review never was.
        crate::projects::stop(&l.st, &l.id).await.unwrap();
        launch_settled(&l.st, &l.reviewer()).await;
        l.sql("DELETE FROM autopilot_actions WHERE thread_id=?1 AND action LIKE 'review:%'", [&l.t.id]);
        l.sql("UPDATE threads SET status='done', created_by='user' WHERE id=?1", [&l.id]);
        let (second, third) = (l.account("second"), l.account("third"));
        l.models();
        let mut known = vec![l.id.clone()];
        match case {
            "coordinator, at work" | "critical" => known.push(l.other("cloud-review", &second, "queued").id),
            "coordinator, saved verdict" => {
                l.github(false);
                known.push(l.answered(&second, &l.verdict_line("PASS")).id);
            }
            "critical, two at work" => for a in [&second, &third] { known.push(l.other("cloud-review", a, "queued").id) },
            "critical, not eligible" => {
                let author = l.st.store.thread(&l.t.id).unwrap().account_id.unwrap();
                known.push(l.other("cloud-review", &author, "queued").id);
            }
            _ => {}
        }
        // The queued ones don't start in this test.
        if case == "coordinator, saved verdict" { l.github(true); }
        autopilot::advance(&l.st, &l.sink, &l.t.id).await;
        let new: Vec<_> = reviewers(&l.st, &l.t).into_iter().filter(|r| r.created_by == "autopilot" && !known.contains(&r.id)).collect();
        let wanted = match case { "critical" | "none" => 1, "critical, not eligible" => 2, _ => 0 };
        assert_eq!(new.len(), wanted, "{case}: {:?}", autopilot::history(&l.st, &l.t.id));
        if case == "critical" { assert_ne!(new[0].account_id.as_deref(), Some(second.as_str()), "that account reviews it already"); }
        if case == "critical, not eligible" { assert_ne!(new[0].account_id, new[1].account_id); }
        if case == "coordinator, saved verdict" {
            autopilot::advance(&l.st, &l.sink, &known[1]).await;
            assert_eq!(l.verdicts(), [true]);
        }
    }
}

/// A lost review isn't replaced while the verdict of another one only has to be recorded.
#[tokio::test(flavor = "multi_thread")]
async fn a_lost_review_is_not_replaced_before_a_saved_verdict_is_read() {
    let l = lost_review(false).await;
    let other = l.answered(&l.account("second"), &l.verdict_line("PASS"));
    l.lost_for(50);
    let hour_ago = now_ms() - 3_600_000;
    l.sql("UPDATE threads SET cloud_monitor=json_set(cloud_monitor,'$.last_event',?2,'$.since',?2), updated_at=?2 WHERE id=?1", rusqlite::params![other.id, hour_ago]);
    autopilot::advance(&l.st, &l.sink, &l.t.id).await;
    assert_eq!((l.steps("lost:"), reviewers(&l.st, &l.t).len()), (0, 1), "{:?}", autopilot::history(&l.st, &l.t.id));
    autopilot::reconcile(&l.st, &l.sink).await;
    assert_eq!(l.verdicts(), [true]);
}

/// The worker pushed again while Council's review of the older commit waited in the queue. A released
/// slot doesn't start that review. While GitHub can't say what the head is, it waits.
#[tokio::test(flavor = "multi_thread")]
async fn a_queued_review_of_a_replaced_commit_never_starts() {
    for own_pass in [false, true] {
        for case in ["replaced", "unreadable", "current"] {
            let l = lost_review(false).await;
            let queued = l.queued(&l.account("second"));
            match case {
                "replaced" => { push(l.d.path(), &l.d.path().join("cloud"), "more"); }
                "unreadable" => l.github(false),
                _ => {}
            }
            if own_pass { crate::projects::queue::recheck(&l.st, &l.sink).await } else { crate::projects::queue::start_queued(&l.st, &l.sink).await }
            match case {
                "replaced" => assert!(!l.exists(&queued.id), "taken back, own pass: {own_pass}"),
                "unreadable" => {
                    assert_eq!(l.status(&queued.id), "queued");
                    l.github(true);
                    crate::projects::queue::recheck(&l.st, &l.sink).await;
                    assert_ne!(l.status(&queued.id), "queued", "it starts once the head can be read");
                }
                _ => assert_ne!(l.status(&queued.id), "queued"),
            }
        }
    }
}

/// Other work waits for a queued review: it is never removed from under it. A decided commit's review
/// then runs, so that work goes on. One of a replaced commit doesn't, and the coordinator hears once.
#[tokio::test(flavor = "multi_thread")]
async fn a_queued_review_that_other_work_depends_on_is_not_removed() {
    for case in ["decided", "replaced", "waiting work is done"] {
        let l = lost_review(false).await;
        let queued = l.queued(&l.account("second"));
        let after = l.st.store.insert_thread(&l.t.project_id, "After it", "x", "codex", l.t.account_id.as_deref().unwrap(), None, "edit_in_worktree", "coordinator", "worker", false).unwrap();
        crate::orchestration::dispatch::attach(&l.st.store, &after, &json!({"dependencies": [queued.id]})).unwrap();
        l.sql("UPDATE threads SET status=?2 WHERE id=?1", [after.id.as_str(), if case == "waiting work is done" { "done" } else { "idle" }]);
        if case == "replaced" { push(l.d.path(), &l.d.path().join("cloud"), "more"); } else { l.review(&l.reviewer(), true); }
        for _ in 0..2 { crate::projects::queue::start_queued(&l.st, &l.sink).await; }
        match case {
            "decided" => assert!(l.exists(&queued.id) && l.status(&queued.id) != "queued"),
            "replaced" => {
                assert!(l.exists(&queued.id));
                assert_eq!((l.status(&queued.id).as_str(), l.steps("replaced-review:")), ("queued", 1));
            }
            _ => assert!(!l.exists(&queued.id)),
        }
    }
}
