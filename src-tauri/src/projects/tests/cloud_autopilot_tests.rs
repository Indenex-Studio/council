//! Autonomous handoffs for cloud workers: a Codex cloud worker's pushed commit is reviewed
//! locally, a failure goes back to the same cloud session, the corrected push is reviewed again,
//! and a pass marks it done. Claude Code cloud sessions follow the same path once their pushed head
//! carries their finish trailer or has stayed unchanged long enough.
use super::*;
use crate::store::{now_ms, CloudMonitor};
use std::fs;

pub(super) fn completed_turn(st: &AppState, t: &Thread) {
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
/// With reviews in one step, which most of these tests are about. `review_routing_tests` has the others.
pub(super) fn enable_handoffs(st: &AppState, t: &Thread) {
    let on = |s: &mut crate::settings::Settings| {
        s.autonomous_handoffs = true;
        s.codex_reviews_here = false;
    };
    on(&mut st.settings.write().unwrap());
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
    // The verdict for the reviewed commit is recorded and completes the worker.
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

/// What a full review has to say to pass work with one owner.
pub(super) const CHECKED: &str = r#"COUNCIL_CHECKED: {"requirement":"The task","how":"Read the diff","evidence":"feature:1"}"#;

/// Pin a cloud reviewer's task as a real launch would and give it a verdict line for `sha`.
pub(super) async fn cloud_verdict(st: &Arc<AppState>, sink: &Sink, r: &Thread, sha: &str, passed: bool) {
    cloud_says(st, sink, r, sha, if passed { "PASS" } else { "FAIL" }, &format!("Checked it.\n{CHECKED}")).await;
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
    assert!(crate::mcp::tools::record_verdict(&st, &t, &mut reviewer_as_target, true, "x", &head, "codex", "x", &Default::default()).await.unwrap_err().to_string().contains("never reviewed"));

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
    let (bytes, at) = autopilot::file_at_cloud_head(&st, &t, ".council/visuals/concept.png").await.unwrap();
    assert_eq!(at, format!("{}:.council/visuals/concept.png", current_head(&st, &t).await.unwrap()));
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
/// messages until the file `finished` exists and loses the stream once when `drop` does.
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
# `reply` holds another answer, as JSON text.
verdict() {
  printf '%s\n' '{"type":"turn.started"}' \
    '{"type":"item.completed","item":{"id":"a2","type":"agent_message","text":"'"$(cat "$dir/reply" 2>/dev/null || printf %s 'Read it all.\nCOUNCIL_VERDICT: PASS '"$(cat "$dir/head")")"'"}}' \
    '{"type":"turn.completed"}'
}
case "$*" in
  "exec --help"|"exec resume --help") echo "--cloud --json"; exit 0;;
  "exec resume "*)
    for a in "$@"; do msg="$a"; done
    printf '%.30s\n' "$msg" >> "$dir/asked"
    for n in $(seq 400); do [ -f "$dir/hold" ] || break; sleep 0.05; done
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
        // The worker saves its monitor once more after a refusal or a notice, and after a lost stream's
        // message is marked uncertain, when it still says `live`. `quiet` must come later.
        let saved = || self.d.path().join("attached").exists() || self.reviewer().cloud_monitor.is_none_or(|m| {
            !matches!(m.state.as_str(), "busy" | "connecting" | "live") && m.disconnect.as_ref().is_none_or(|x| x.noticed)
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

/// The Codex launcher gives up on a review that is silent for a few minutes, while its turn goes on in
/// the cloud. Council asks the task for the verdict: refused while the turn runs, answered afterwards.
#[tokio::test(flavor = "multi_thread")]
async fn a_cloud_review_whose_stream_was_lost_is_asked_for_its_verdict() {
    let l = lost_review(false).await;
    l.pass().await;
    assert!(l.asked().is_empty(), "too early");
    // A monitor restored without a message only looks on.
    let passive = |on: bool| l.st.store.conn().execute(
        "UPDATE threads SET cloud_monitor=json_set(cloud_monitor,'$.passive',json(?2)) WHERE id=?1", rusqlite::params![l.id, on.to_string()]).unwrap();
    l.quiet(6);
    passive(true);
    l.pass().await;
    assert_eq!(l.questions(), 0);
    passive(false);

    // Still at work: every try is refused, and the same message is kept.
    l.pass().await;
    assert_eq!((l.waiting().as_deref(), l.asked().len()), (Some("cloud_rejected"), 4));
    l.pass().await;
    assert_eq!(l.asked().len(), 4, "not again at once");
    assert_eq!(l.st.store.thread(&l.t.id).unwrap().status, "idle");

    l.touch("finished");
    l.quiet(6);
    l.pass().await;
    l.reviewed().await;
    assert_eq!((l.asked().len(), l.questions()), (5, 1));
}

/// The stream is lost again on the question itself: acknowledged, and asked once more.
#[tokio::test(flavor = "multi_thread")]
async fn a_question_whose_stream_is_lost_too_is_asked_again() {
    let l = lost_review(false).await;
    l.touch("drop");
    l.touch("finished");
    l.quiet(6);
    l.pass().await;
    assert_eq!((l.waiting().as_deref(), l.asked().len()), (Some("cloud_uncertain"), 1));
    l.quiet(6);
    l.pass().await;
    l.reviewed().await;
    assert_eq!((l.asked().len(), l.questions()), (2, 2));
}

/// The answer is lost twice as well: Claude reviews the same commit instead, and passes it.
#[tokio::test(flavor = "multi_thread")]
async fn a_review_whose_answers_are_lost_too_is_replaced_by_claude() {
    let l = lost_review(false).await;
    let root = l.d.path();
    fs::create_dir(root.join("branches")).unwrap();
    fs::create_dir(root.join("messages")).unwrap();
    fs::write(root.join("branches/codex+work"), &l.head).unwrap();
    {
        let mut s = l.st.settings.write().unwrap();
        s.claude_path = root.join("fake").display().to_string();
    }
    for n in 1..=2 {
        assert_eq!(reviewers(&l.st, &l.t).len(), 1);
        l.touch("drop");
        l.quiet(6);
        l.pass().await;
        assert_eq!((l.waiting().as_deref(), l.asked().len()), (Some("cloud_uncertain"), n));
    }
    autopilot::reconcile(&l.st, &l.sink).await;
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

/// Without a free slot the question is held, and it goes out once there is one.
#[tokio::test(flavor = "multi_thread")]
async fn a_question_held_for_want_of_a_slot_goes_out_later() {
    let l = lost_review(false).await;
    let slots = |n: i64| crate::orchestration::ipc::set_state(&l.st, json!({"scope":"project","project_id":l.t.project_id,"policy":{"max_parallel":n}})).unwrap();
    let busy = l.st.store.insert_thread(&l.t.project_id, "Busy", "x", "codex", l.t.account_id.as_deref().unwrap(), None, "edit_in_worktree", "user", "worker", false).unwrap();
    l.st.store.set_thread_status(&busy.id, "working", None).unwrap();
    slots(1);
    l.touch("finished");
    l.quiet(6);
    l.pass().await;
    assert_eq!((l.waiting().as_deref(), l.asked().len()), (Some("cloud_pending"), 0));

    l.st.store.set_thread_status(&busy.id, "done", None).unwrap();
    slots(4);
    l.quiet(6);
    l.pass().await;
    l.reviewed().await;
    assert_eq!(l.questions(), 1);
}

/// After the last refusal the question is withdrawn, so that the message the report asks for gets
/// through. Someone else's message goes before it at any time.
#[tokio::test(flavor = "multi_thread")]
async fn councils_question_never_stands_in_the_way_of_another_message() {
    for tries in [1, 9] {
        let l = lost_review(false).await;
        for _ in 0..tries {
            l.quiet(6);
            l.pass().await;
        }
        assert_eq!(l.waiting().as_deref(), (tries == 1).then_some("cloud_rejected"));
        assert_eq!(l.asked().len(), 4 * tries.min(8));
        l.touch("finished");
        crate::projects::send(l.st.clone(), l.sink.clone(), &l.id, "Repeat your verdict", "Coordinator").await.unwrap();
        l.pass().await;
        l.reviewed().await;
        assert!(l.asked().last().unwrap().contains("Repeat your"), "{:?}", l.asked());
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

/// A restored monitor sends nothing that was held, though Council's question goes. A new message
/// isn't held by that question either.
#[tokio::test(flavor = "multi_thread")]
async fn a_restored_monitor_drops_the_question_and_sends_nothing_that_was_held() {
    let l = lost_review(false).await;
    l.quiet(6);
    l.pass().await;
    assert_eq!(l.waiting().as_deref(), Some("cloud_rejected"));
    // Written while the question was still being tried, then held with it.
    let r = l.reviewer();
    l.st.store.enqueue_codex_followup(&r, "Coordinator", "Held message").unwrap();
    l.st.store.conn().execute("UPDATE threads SET cloud_monitor=json_set(cloud_monitor,'$.passive',json('true')) WHERE id=?1", [&l.id]).unwrap();
    autopilot::reconcile(&l.st, &l.sink).await;
    autopilot::reconcile(&l.st, &l.sink).await;
    let open = l.st.store.cloud_open(&l.id).unwrap();
    assert_eq!(open.iter().map(|m| (m.text.as_str(), m.status.as_deref())).collect::<Vec<_>>(), [("Held message", Some("cloud_pending"))]);
    assert_eq!(l.asked().len(), 4);
    // Done with something still open: left alone.
    l.st.store.set_thread_status(&l.id, "done", None).unwrap();
    autopilot::reconcile(&l.st, &l.sink).await;
    assert_eq!(l.st.store.cloud_open(&l.id).unwrap().len(), 1);

    let l = lost_review(false).await;
    l.quiet(6);
    l.pass().await;
    l.touch("finished");
    crate::projects::send(l.st.clone(), l.sink.clone(), &l.id, "Repeat your verdict", "Coordinator").await.unwrap();
    // Without any pass of Council's.
    eventually("the answer", || l.reviewer().status != "working").await;
    l.reviewed().await;
    assert_eq!(l.asked().len(), 5);
}

/// Messages written while the question is being tried are held with it. All of them go out, in
/// order, whether a heartbeat or another message comes next.
#[tokio::test(flavor = "multi_thread")]
async fn every_message_held_behind_councils_question_goes_out() {
    for (during, after) in [(&["First", "Second"][..], None), (&["First"][..], Some("Second"))] {
        let l = lost_review(false).await;
        let send = |text: &'static str| crate::projects::send(l.st.clone(), l.sink.clone(), &l.id, text, "Coordinator");
        l.quiet(6);
        l.touch("hold");
        autopilot::reconcile(&l.st, &l.sink).await;
        eventually("a try", || !l.asked().is_empty()).await;
        for text in during {
            send(text).await.unwrap();
        }
        fs::remove_file(l.d.path().join("hold")).unwrap();
        eventually("the refusal", || l.waiting().as_deref() == Some("cloud_rejected")).await;
        assert_eq!(l.st.store.cloud_open(&l.id).unwrap().len(), 1 + during.len(), "held behind the question");
        let tries = l.asked().len();
        l.touch("finished");
        match after {
            Some(text) => send(text).await.unwrap(),
            None => autopilot::reconcile(&l.st, &l.sink).await,
        }
        eventually("both messages to go out", || l.st.store.cloud_open(&l.id).unwrap().is_empty()).await;
        let asked = l.asked();
        assert_eq!(asked.len(), tries + 2, "{asked:?}");
        assert!(asked[tries].contains("First") && asked[tries + 1].contains("Second"), "{asked:?}");
    }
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

/// As `an_asked_review_of_a_finished_worker_is_replaced_once`, case "lost", but another cloud
/// worker is being launched, so the replacement has to wait in the queue. `enrolled`: with a round.
async fn queued_replacement(enrolled: bool) {
    let l = lost_review(false).await;
    let root = l.d.path();
    fs::create_dir(root.join("branches")).unwrap();
    fs::create_dir(root.join("messages")).unwrap();
    fs::write(root.join("branches/codex+work"), &l.head).unwrap();
    l.st.settings.write().unwrap().claude_path = root.join("fake").display().to_string();
    let run = |sql: &str, id: &str| { l.st.store.conn().execute(sql, [id]).unwrap(); };
    run("DELETE FROM autopilot_actions WHERE thread_id=?1", &l.t.id);
    run("UPDATE threads SET created_by='cloud-review' WHERE id=?1", &l.id);
    run("UPDATE threads SET status='done' WHERE id=?1", &l.t.id);
    if enrolled { run("INSERT OR IGNORE INTO deliveries(thread_id,created_at) VALUES(?1,1)", &l.t.id); }
    crate::orchestration::dispatch::attach(&l.st.store, &l.reviewer(), &json!({"review_of": l.t.id})).ok();
    autopilot::pin_review_head(&l.st, &l.id, &l.head);
    l.quiet(50);
    let other = l.st.cloud_start.clone().try_lock_owned().unwrap();
    autopilot::reconcile(&l.st, &l.sink).await;
    let new: Vec<_> = l.st.store.threads(None).unwrap().into_iter().filter(|r| r.created_by == "autopilot").collect();
    assert_eq!(new.len(), 1);
    assert_eq!(crate::projects::delivery::round(&l.st.store, &new[0].id).unwrap().is_some(), enrolled);
    assert_eq!(l.st.store.thread(&new[0].id).unwrap().status, "queued", "it waits, and isn't taken back");
    drop(other);
    for _ in 0..3 {
        l.st.claude_polls.lock().unwrap().clear();
        autopilot::reconcile(&l.st, &l.sink).await;
        crate::projects::queue::start_queued(&l.st, &l.sink).await;
    }
    assert_eq!(l.st.store.thread(&new[0].id).unwrap().status, "cloud_pending", "the review that was asked for was taken back");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_asked_review_survives_the_queue_without_round() { queued_replacement(false).await }

#[tokio::test(flavor = "multi_thread")]
async fn an_asked_review_survives_the_queue_with_round() { queued_replacement(true).await }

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

/// A message to a web session waits while the user signs in to its account.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_waits_for_a_sign_in_but_not_past_done() {
    let (d, st, sink, t) = claude_fixture().await;
    let sent = || fs::read_to_string(d.path().join("followups")).unwrap_or_default();
    let texts = || st.store.items(&t.id, None).unwrap().into_iter().map(|i| i.text).collect::<Vec<_>>();
    let account = t.account_id.clone().unwrap();
    let start = |text: &'static str| {
        let (s, k, id) = (st.clone(), sink.clone(), t.id.clone());
        tokio::spawn(async move { send(s, k, &id, text, "User").await })
    };
    // Two that wait arrive in order.
    let closed = st.gate.close(&account).unwrap();
    let first = start("The first");
    eventually("the note", || texts().iter().any(|t| t.contains("waits for the sign-in"))).await;
    let second = start("The second");
    eventually("the second to be recorded", || texts().iter().any(|t| t == "The second")).await;
    assert!(!sent().contains("The first"));
    drop(closed);
    first.await.unwrap().unwrap();
    second.await.unwrap().unwrap();
    assert!(sent().find("The first").unwrap() < sent().find("The second").unwrap());

    // It gives up before a tool call would, and says that nothing was sent.
    let closed = st.gate.close(&account).unwrap();
    // One that waits behind another gets no longer, and Council's own questions count as still to be asked.
    let began = std::time::Instant::now();
    for late in [start("Too late"), start("Too late as well")] {
        let e = late.await.unwrap().unwrap_err();
        assert!(format!("{e:#}").contains("wasn't sent"), "{e:#}");
        assert!(crate::account_gate::caused(&e) && e.is::<crate::orchestration::dispatch::Held>());
    }
    assert!(began.elapsed() < std::time::Duration::from_secs(5), "{:?}", began.elapsed());

    let waiting = start("After done");
    eventually("the message to be recorded", || texts().iter().any(|t| t == "After done")).await;
    // Nothing holds up marking it done, not even the lock for messages.
    drop(tokio::time::timeout(std::time::Duration::from_secs(1), claude_cloud::hold_sends(&st, &t.id)).await.expect("free"));
    crate::projects::mark_done(&st, &sink, &t.id).await.unwrap();
    drop(closed);
    let e = waiting.await.unwrap().unwrap_err();
    assert!(format!("{e:#}").contains("marked done"), "{e:#}");
    assert!(!sent().contains("Too late") && !sent().contains("After done"));
}

impl LostReview {
    /// Every request to GitHub fails from now on, as without a connection, or works again.
    fn github(&self, up: bool) {
        use std::os::unix::fs::PermissionsExt;
        let gh = self.d.path().join("maybe-gh");
        fs::write(&gh, "#!/bin/sh\ndir=$(dirname \"$0\")\n[ -f \"$dir/gh-down\" ] && { echo 'error connecting to api.github.com' >&2; exit 1; }\nexec \"$dir/fake\" \"$@\"\n").unwrap();
        fs::set_permissions(&gh, fs::Permissions::from_mode(0o700)).unwrap();
        if up { let _ = fs::remove_file(self.d.path().join("gh-down")); } else { self.touch("gh-down"); }
        self.st.settings.write().unwrap().gh_path = gh.display().to_string();
    }

    /// The review ends with this verdict. Its launcher is gone, and its last sign is a while ago.
    async fn says(&self, word: &str) {
        let _ = crate::projects::stop(&self.st, &self.id).await;
        launch_settled(&self.st, &self.reviewer()).await;
        self.st.store.add_item(&self.id, "assistant", "Codex", &format!("Read it all, {word}.\nCOUNCIL_VERDICT: {word} {}", self.head), None, None, None).unwrap();
        completed_turn(&self.st, &self.reviewer());
    }

    /// As the coordinator starts one, with handoffs off.
    fn by_coordinator(&self) {
        self.st.store.conn().execute("UPDATE threads SET created_by='cloud-review' WHERE id=?1", [&self.id]).unwrap();
        crate::orchestration::dispatch::attach(&self.st.store, &self.reviewer(), &json!({"review_of": self.t.id, "routing_fallback": true})).unwrap();
        autopilot::pin_review_head(&self.st, &self.id, &self.head);
    }

    /// Work with one owner, whose review ends with a bare verdict while its launcher is attached.
    async fn ends_incomplete(&self, own: bool, word: &str) {
        crate::projects::delivery::enrol(&self.st.store, &self.t, &json!({"enrol": true})).unwrap();
        if !own { self.by_coordinator(); }
        fs::write(self.d.path().join("reply"), format!("Read it all.\\nCOUNCIL_VERDICT: {word} {}", self.head)).unwrap();
        self.touch("go");
        eventually("the review to end", || self.reviewer().status == "idle").await;
    }

    fn verdicts(&self) -> Vec<bool> {
        self.st.store.items(&self.t.id, None).unwrap().iter().filter(|i| i.kind == "review").map(|i| i.data.as_ref().unwrap()["passed"] == true).collect()
    }

    fn told(&self, what: &str) -> usize {
        self.st.store.items(&self.t.id, None).unwrap().iter().filter(|i| i.kind == "system" && i.text.contains(what)).count()
    }
}

/// GitHub is away for longer than three passes while a review ends. The verdict waits, across a restart
/// too: nobody is asked again, nothing takes the review's place, it is said once, and the failure is
/// recorded once when GitHub is back.
#[tokio::test(flavor = "multi_thread")]
async fn a_cloud_failure_is_recorded_once_when_github_is_back() {
    for own in [true, false] {
        let l = lost_review(false).await;
        if !own { l.by_coordinator(); }
        l.says("FAIL").await;
        l.github(false);
        let at = l.st.store.items(&l.id, None).unwrap().iter().filter(|i| i.kind == "user").count();
        for _ in 0..6 {
            autopilot::reconcile(&l.st, &l.sink).await;
            // An hour passes, for everything but the answer itself.
            l.quiet(60);
            l.st.store.conn().execute("UPDATE autopilot_actions SET created_at=created_at+1800000 WHERE thread_id=?1 AND action LIKE 'cloud-verdict-wait:%'", [&l.id]).unwrap();
            l.st.store.conn().execute("UPDATE thread_items SET created_at=created_at-3600000 WHERE thread_id=?1", [&l.id]).unwrap();
        }
        l.st.store.mark_threads_interrupted().unwrap();
        assert_eq!((l.verdicts(), l.told("can't be checked and recorded")), (vec![], 1), "own: {own}");
        assert_eq!(reviewers(&l.st, &l.t).len(), usize::from(own), "nobody replaces it");
        assert_eq!(l.st.store.items(&l.id, None).unwrap().iter().filter(|i| i.kind == "user").count(), at, "not asked again");
        assert_ne!(l.reviewer().status, "done");

        l.github(true);
        for _ in 0..3 { autopilot::reconcile(&l.st, &l.sink).await; }
        assert_eq!(l.verdicts(), [false], "own: {own}");
        eventually("the reviewer to be done", || l.reviewer().status == "done").await;
    }
}

/// After three passes the attempts get rarer, but never stop.
#[tokio::test(flavor = "multi_thread")]
async fn attempts_to_record_a_verdict_get_rarer() {
    let l = lost_review(false).await;
    l.says("FAIL").await;
    l.github(false);
    let attempts = || autopilot::history(&l.st, &l.id).unwrap().iter().filter(|c| c.action.starts_with("cloud-verdict-wait:")).count();
    for _ in 0..5 { autopilot::advance(&l.st, &l.sink, &l.id).await; }
    assert_eq!(attempts(), 3);
    l.st.store.conn().execute("UPDATE autopilot_actions SET created_at=created_at-360000 WHERE thread_id=?1", [&l.id]).unwrap();
    l.st.store.conn().execute("UPDATE thread_items SET created_at=created_at-360000 WHERE thread_id=?1", [&l.id]).unwrap();
    for _ in 0..3 { autopilot::advance(&l.st, &l.sink, &l.id).await; }
    assert_eq!(attempts(), 4);
}

/// An older version marked the verdict handled after three attempts without GitHub.
#[tokio::test(flavor = "multi_thread")]
async fn a_verdict_an_older_version_dropped_is_recorded_after_all() {
    for attempts in [3, 2] {
        let l = lost_review(false).await;
        l.by_coordinator();
        l.says("FAIL").await;
        let step = |action: &str| l.st.store.conn().execute("INSERT INTO autopilot_actions(thread_id,sha,action,created_at,completed) VALUES(?1,?2,?3,?4,1)",
            rusqlite::params![l.id, l.head, action, now_ms()]).unwrap();
        step("cloud-verdict");
        for n in 1..=attempts { step(&format!("cloud-verdict-retry:{n}")); }
        for _ in 0..3 { autopilot::advance(&l.st, &l.sink, &l.id).await; }
        // With fewer, it was refused for a reason of its own.
        assert_eq!(l.verdicts(), if attempts == 3 { vec![false] } else { vec![] });
    }
}

/// A cloud reviewer changes its mind about the same commit: both verdicts are recorded, once each, and
/// the newest one of that reviewer stands.
#[tokio::test(flavor = "multi_thread")]
async fn a_cloud_reviewers_second_opposite_verdict_counts() {
    let l = lost_review(false).await;
    l.by_coordinator();
    l.st.settings.write().unwrap().autonomous_handoffs = false;
    let gate = || async { crate::projects::review_gate(&l.st, &l.st.store.thread(&l.t.id).unwrap()).await.is_ok() };
    let mut all = vec![];
    for word in ["PASS", "FAIL", "FAIL", "PASS", "FAIL"] {
        l.says(word).await;
        for _ in 0..2 { autopilot::advance(&l.st, &l.sink, &l.id).await; }
        let passed = word == "PASS";
        if all.last() != Some(&passed) { all.push(passed); }
        assert_eq!(l.verdicts(), all);
        assert_eq!(gate().await, passed, "{all:?}");
    }
}

/// Someone writes to the reviewer after its answer, and Council reads that answer later. A pass then
/// waits for the next answer. A failure stands.
#[tokio::test(flavor = "multi_thread")]
async fn a_pass_from_before_the_newest_message_does_not_count() {
    for (word, counts) in [("PASS", 0), ("FAIL", 1)] {
        let l = lost_review(false).await;
        l.by_coordinator();
        l.says(word).await;
        l.st.store.add_item(&l.id, "user", "Coordinator", "Look at the migration too before you decide", None, Some("cloud_queued"), None).unwrap();
        autopilot::advance(&l.st, &l.sink, &l.id).await;
        assert_eq!(l.verdicts().len(), counts, "{word}");
        if counts == 0 {
            // Delivered, and answered.
            l.st.store.conn().execute("UPDATE thread_items SET status='cloud_sent' WHERE thread_id=?1 AND status LIKE 'cloud_%'", [&l.id]).unwrap();
            l.says("PASS").await;
            autopilot::advance(&l.st, &l.sink, &l.id).await;
            assert_eq!(l.verdicts(), [true]);
        }
    }
}

/// A failure is saved between the check of the evidence and the end of the work.
#[tokio::test(flavor = "multi_thread")]
async fn a_failure_that_comes_in_while_a_pass_is_acted_on_keeps_the_work_open() {
    let l = lost_review(false).await;
    l.says("PASS").await;
    l.st.settings.write().unwrap().autonomous_handoffs = false;
    autopilot::advance(&l.st, &l.sink, &l.t.id).await;
    let (sink, t) = (l.sink.clone(), l.st.store.thread(&l.t.id).unwrap());
    let save = |by: &str, passed: bool| l.st.store.add_item(&l.t.id, "review", by, "x", Some(&json!({"passed":passed,"commit":l.head,"expected_sha":l.head,"by_thread":by})), Some("x"), None).unwrap();
    save("one", true);
    save("two", false);
    let e = crate::projects::mark_passed_if(&l.st, &sink, &t, &l.head).await.unwrap_err();
    assert!(e.is::<crate::projects::publication::Failed>(), "{e:#}");
    assert_ne!(l.st.store.thread(&l.t.id).unwrap().status, "done");
    save("two", true);
    assert!(crate::projects::mark_passed_if(&l.st, &sink, &t, &l.head).await.unwrap());
}

/// Work with one owner. An incomplete cloud report is asked about once, in the reviewer's own task. After
/// that a failure is kept as it is, and a pass that doesn't say what was checked never counts.
#[tokio::test(flavor = "multi_thread")]
async fn an_incomplete_cloud_report_is_asked_about_once() {
    let checked = r#"COUNCIL_CHECKED: {\"requirement\":\"a\",\"how\":\"b\",\"evidence\":\"c\"}"#;
    for own in [true, false] {
        for (first, again, verdicts) in [
            ("FAIL", "It panics.\\nCOUNCIL_VERDICT: FAIL @".to_string(), vec![false]),
            ("FAIL", "I said so.".to_string(), vec![false]),
            ("FAIL", "Fine.\\nCOUNCIL_VERDICT: PASS @".to_string(), vec![false]),
            ("FAIL", format!("Fine after all.\\n{checked}\\nCOUNCIL_VERDICT: PASS @"), vec![true]),
            ("PASS", "Fine.\\nCOUNCIL_VERDICT: PASS @".to_string(), vec![]),
            ("PASS", format!("Fine.\\n{checked}\\nCOUNCIL_VERDICT: PASS @"), vec![true]),
        ] {
            let case = format!("own: {own}, {first}, then {again}");
            let l = lost_review(true).await;
            l.ends_incomplete(own, first).await;
            l.touch("finished");
            fs::write(l.d.path().join("reply"), again.replace('@', &l.head)).unwrap();
            autopilot::advance(&l.st, &l.sink, &l.id).await;
            assert!(l.verdicts().is_empty(), "{case}");
            eventually("the question", || l.asked().len() == 1).await;
            eventually("the answer", || l.reviewer().status == "idle" && l.waiting().is_none()).await;
            for _ in 0..3 {
                autopilot::advance(&l.st, &l.sink, &l.id).await;
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            assert_eq!(l.verdicts(), verdicts, "{case}");
            assert_eq!(l.asked().len(), 1, "{case}");
            if verdicts == [false] {
                let open = crate::projects::delivery::open_ids(&l.st.store, &l.t.id).unwrap();
                assert_eq!(open, ["F1"], "{case}");
            }
            assert!(!verdicts.is_empty() || crate::projects::review_gate(&l.st, &l.t).await.is_err(), "{case}");
        }
    }
}

/// The reviewer's task is gone by the time its failure could be completed.
#[tokio::test(flavor = "multi_thread")]
async fn an_incomplete_failure_outlives_its_reviewer() {
    for own in [true, false] {
        let l = lost_review(true).await;
        l.ends_incomplete(own, "FAIL").await;
        l.touch("drop");
        autopilot::advance(&l.st, &l.sink, &l.id).await;
        eventually("the stream to be lost", || l.reviewer().cloud_monitor.is_some_and(|m| m.disconnected)).await;
        assert!(l.verdicts().is_empty());
        for _ in 0..3 {
            l.quiet(50);
            l.st.store.conn().execute("UPDATE autopilot_actions SET created_at=created_at-3000000 WHERE thread_id=?1", [&l.t.id]).unwrap();
            autopilot::reconcile(&l.st, &l.sink).await;
        }
        assert_eq!(l.verdicts(), [false], "own: {own}");
        assert_eq!(reviewers(&l.st, &l.t).len(), usize::from(own), "nobody takes its place");
    }
}

impl LostReview {
    /// The review's turn ends with this message (`@` is the commit).
    async fn ends(&self, text: &str) {
        let _ = crate::projects::stop(&self.st, &self.id).await;
        launch_settled(&self.st, &self.reviewer()).await;
        self.st.store.add_item(&self.id, "assistant", "Codex", &text.replace('@', &self.head), None, None, None).unwrap();
        completed_turn(&self.st, &self.reviewer());
    }

    /// What the stand-in answers from now on.
    fn replies(&self, text: &str) {
        let text = serde_json::to_string(&text.replace('@', &self.head)).unwrap();
        fs::write(self.d.path().join("reply"), text.trim_matches('"')).unwrap();
    }

    fn message(&self, status: &str) -> String {
        self.st.store.add_item(&self.id, "user", "Coordinator", "Look at the migration too before you decide", None, Some(status), None).unwrap().id
    }

    async fn gate(&self) -> Result<crate::projects::publication::Approval> {
        crate::projects::review_gate(&self.st, &self.st.store.thread(&self.t.id).unwrap()).await
    }

    async fn passes(&self, n: usize) {
        for _ in 0..n {
            autopilot::reconcile(&self.st, &self.sink).await;
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }
    }
}

/// A reviewer passes the commit, and then fails the same commit without saying how. It is asked once. The
/// failure counts whether it then repeats itself, adds nothing, or never answers again. Until then nothing
/// is finished on the strength of its pass.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_bare_failure_after_the_reviewers_own_pass_is_kept() {
    let pass = format!("Fine.\n{CHECKED}\nCOUNCIL_VERDICT: PASS @");
    for own in [true, false] {
        for (then, all) in [
            (Some("I already said so.".to_string()), vec![true, false]),
            (Some("It deletes data.\nCOUNCIL_VERDICT: FAIL @".into()), vec![true, false]),
            (Some("Fine.\nCOUNCIL_VERDICT: PASS @".into()), vec![true, false]),
            (Some(pass.replace("Fine.", "Fine after all.")), vec![true, true]),
            (None, vec![true, false]),
        ] {
            let case = format!("own {own}, then {then:?}");
            let l = lost_review(true).await;
            // The pass is recorded while the reviewer gets more to do, so it isn't marked done.
            l.st.store.add_item(&l.t.id, "review", "Review", "Fine.", Some(&json!({"passed": true, "branch": l.t.branch, "commit": l.head, "expected_sha": l.head,
                "by_thread": l.id, "by_account": l.reviewer().account_id, "answer": "earlier"})), Some("passed"), None).unwrap();
            assert!(l.gate().await.is_ok(), "{case}");
            l.ends_incomplete(own, "FAIL").await;
            l.touch("finished");
            match &then { Some(text) => l.replies(text), None => l.touch("drop") }
            l.touch("hold");
            autopilot::advance(&l.st, &l.sink, &l.id).await;
            eventually("the question", || l.asked().len() == 1).await;
            autopilot::advance(&l.st, &l.sink, &l.t.id).await;
            assert!(l.verdicts() == [true] && l.reviewer().status != "done", "{case}");
            assert!(l.st.store.thread(&l.t.id).unwrap().status != "done" && l.gate().await.is_err(), "{case}");
            fs::remove_file(l.d.path().join("hold")).unwrap();
            if then.is_none() {
                eventually("the stream to be lost", || l.reviewer().cloud_monitor.is_some_and(|m| m.disconnected)).await;
            } else {
                eventually("the answer", || l.reviewer().status == "idle" && l.waiting().is_none()).await;
            }
            for _ in 0..40 {
                if l.verdicts().len() == 2 { break; }
                if then.is_none() {
                    l.quiet(50);
                    l.st.store.conn().execute("UPDATE autopilot_actions SET created_at=created_at-3000000 WHERE thread_id=?1", [&l.t.id]).unwrap();
                }
                l.passes(1).await;
            }
            l.passes(2).await;
            assert_eq!((l.verdicts(), l.asked().iter().filter(|a| !a.starts_with("Council lost")).count()), (all.clone(), 1), "{case}: {:?}", l.asked());
            assert_eq!(l.gate().await.is_ok(), all[1], "{case}");
            if own && then.is_some() { assert_eq!(l.reviewer().status, "done", "{case}"); }
            assert_eq!(reviewers(&l.st, &l.t).len(), usize::from(own), "{case}: nobody takes its place");
        }
    }
}

/// The user marks the reviewer done before it completes its failure.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_bare_failure_outlives_a_reviewer_that_is_marked_done() {
    for own in [true, false] {
        let l = lost_review(true).await;
        l.ends_incomplete(own, "FAIL").await;
        l.touch("finished");
        l.touch("hold");
        autopilot::advance(&l.st, &l.sink, &l.id).await;
        eventually("the question", || l.asked().len() == 1).await;
        crate::projects::mark_done(&l.st, &l.sink, &l.id).await.unwrap();
        l.passes(3).await;
        assert_eq!(l.verdicts(), [false], "own: {own}");
    }
}

/// No pass counts while somebody's message to the reviewer waits or is on its way, whenever it was written.
/// A failure does. The answer to the message decides once it is delivered.
#[tokio::test(flavor = "multi_thread")]
async fn a_pass_from_before_an_undelivered_message_does_not_count() {
    for status in ["cloud_pending", "cloud_queued", "cloud_retry", "cloud_sending", "cloud_rejected", "cloud_uncertain"] {
        for word in ["PASS", "FAIL"] {
            let l = lost_review(false).await;
            l.by_coordinator();
            let _ = crate::projects::stop(&l.st, &l.id).await;
            launch_settled(&l.st, &l.reviewer()).await;
            let m = l.message(status);
            l.ends(&format!("Read it all.\nCOUNCIL_VERDICT: {word} @")).await;
            l.st.store.conn().execute("UPDATE thread_items SET status=?2 WHERE id=?1", [&m, status]).unwrap();
            for _ in 0..3 { autopilot::advance(&l.st, &l.sink, &l.id).await; }
            if word == "FAIL" {
                assert_eq!(l.verdicts(), [false], "{status}");
                continue;
            }
            assert!(l.verdicts().is_empty(), "{status}");
            let resting = matches!(status, "cloud_pending" | "cloud_rejected" | "cloud_uncertain");
            assert_eq!(l.told("settle that message"), usize::from(resting), "{status}");
            l.st.store.conn().execute("UPDATE thread_items SET status='cloud_sent' WHERE id=?1", [&m]).unwrap();
            l.ends("The migration deletes data.\nCOUNCIL_VERDICT: FAIL @").await;
            autopilot::advance(&l.st, &l.sink, &l.id).await;
            assert_eq!(l.verdicts(), [false], "{status}");
        }
    }
}

/// The same through Council's own ways: the message is written during the review's turn and held by a pause.
/// After the pause it goes out, and its answer decides.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_message_held_by_a_pause_keeps_the_pass_from_counting() {
    for own in [true, false] {
        for (form, answer) in [
            ("complete", "No.\nCOUNCIL_FINDING: {\"problem\":\"It deletes data\",\"steps\":\"run\",\"acceptance\":\"kept\"}\nCOUNCIL_VERDICT: FAIL @"),
            ("bare", "The migration deletes data.\nCOUNCIL_VERDICT: FAIL @"),
        ] {
            let case = format!("own {own}, {form}");
            let l = lost_review(true).await;
            crate::projects::delivery::enrol(&l.st.store, &l.t, &json!({"enrol": true})).unwrap();
            if !own { l.by_coordinator(); }
            l.replies(&format!("Fine.\n{CHECKED}\nCOUNCIL_VERDICT: PASS @"));
            crate::projects::send(l.st.clone(), l.sink.clone(), &l.id, "Look at the migration too before you decide", "Coordinator").await.unwrap();
            crate::projects::pause::pause(&l.st, &l.sink, &l.t.project_id, None).await.unwrap();
            l.touch("finished");
            l.touch("go");
            eventually("the turn to end", || l.reviewer().status == "idle").await;
            for _ in 0..4 { autopilot::advance(&l.st, &l.sink, &l.id).await; }
            assert_eq!((l.verdicts(), l.waiting().as_deref(), l.asked().len()), (vec![], Some("cloud_pending"), 0), "{case}");
            l.touch("hold");
            crate::projects::pause::resume(&l.st, &l.sink, &l.t.project_id).await.unwrap();
            if let Some(m) = l.st.store.cloud_head(&l.id).unwrap().filter(|m| m.status.as_deref() == Some("cloud_pending")) {
                crate::projects::recover_cloud(&l.st, &l.sink, &l.id, l.reviewer().generation, &m.id, "cloud_pending").await.unwrap();
            }
            eventually("the message to go out", || l.asked().len() == 1).await;
            autopilot::advance(&l.st, &l.sink, &l.id).await;
            assert!(l.verdicts().is_empty(), "{case}: it is on its way");
            l.replies(answer);
            fs::remove_file(l.d.path().join("hold")).unwrap();
            eventually("the failure", || l.st.store.items(&l.id, None).unwrap().iter().any(|i| i.kind == "assistant" && i.text.contains("FAIL"))).await;
            l.replies("I already said so.");
            for _ in 0..40 {
                if !l.verdicts().is_empty() { break; }
                l.passes(1).await;
            }
            assert_eq!(l.verdicts(), [false], "{case}");
            assert!(l.gate().await.is_err(), "{case}");
        }
    }
}

/// GitHub goes away after Council has seen that a cloud owner's commit only takes in main. The correction goes
/// out for that reason all the same, and so does one that an exit cut off after that look. While nobody can
/// look at all, it waits.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_base_only_correction_survives_github_going_away() {
    use std::os::unix::fs::PermissionsExt;
    // Council's first and last look that succeeds before GitHub is back for good, and what an exit left.
    for (from, to, cut) in [(1, 1, None), (1, 0, Some(Some("base: "))), (3, 99, None), (3, 99, Some(None))] {
        let case = format!("looks {from} to {to}, cut off: {cut:?}");
        let l = lost_review(false).await;
        crate::projects::delivery::enrol(&l.st.store, &l.t, &json!({"enrol": true})).unwrap();
        let (root, first, main) = (l.d.path(), "a".repeat(40), "e".repeat(40));
        assert!(autopilot::claim(&l.st, &l.t.id, &first, "correct", Some("finding: F9")).unwrap());
        autopilot::complete(&l.st, &l.t.id, &first, "correct");
        let gh = root.join("one-look");
        fs::write(&gh, format!(r#"#!/bin/sh
dir=$(dirname "$0")
case "$2" in
  */commits/{head}) echo x >> "$dir/looks"; n=$(wc -l < "$dir/looks"); [ "$n" -ge 8 ] || {{ [ "$n" -ge {from} ] && [ "$n" -le {to} ]; }} || {{ echo 'error connecting to api.github.com' >&2; exit 1; }}; echo "{first} {main}" ;;
  */compare/*...{main}) echo 0 ;;
  *) exec "$dir/fake" "$@" ;;
esac
"#, head = l.head)).unwrap();
        fs::set_permissions(&gh, fs::Permissions::from_mode(0o700)).unwrap();
        l.st.settings.write().unwrap().gh_path = gh.display().to_string();
        if let Some(detail) = cut {
            l.st.store.conn().execute("INSERT INTO autopilot_actions(thread_id,sha,action,detail,created_at,completed) VALUES(?1,?2,'correct',?3,?4,0)",
                rusqlite::params![l.t.id, l.head, detail, now_ms() - 6 * 60_000]).unwrap();
        }
        l.touch("finished");
        l.ends("No.\nCOUNCIL_FINDING: {\"problem\":\"It deletes data\",\"steps\":\"run\",\"acceptance\":\"kept\"}\nCOUNCIL_VERDICT: FAIL @").await;
        let correction = || autopilot::history(&l.st, &l.t.id).unwrap().into_iter().find(|c| c.action == "correct" && c.sha == l.head && c.completed);
        for _ in 0..40 {
            if correction().is_some() { break; }
            l.passes(1).await;
        }
        assert_eq!(correction().and_then(|c| c.detail).as_deref(), Some("base: F1"), "{case}, {:?}", l.st.store.items(&l.t.id, None).unwrap());
        // Only the first one counts towards the limit.
        let causes: Vec<_> = autopilot::history(&l.st, &l.t.id).unwrap().iter().filter(|c| c.action == "correct").map(crate::projects::corrections::Cause::of).collect();
        assert_eq!(causes.iter().filter(|c| **c == crate::projects::corrections::Cause::Finding).count(), 1, "{case}");
    }
}
