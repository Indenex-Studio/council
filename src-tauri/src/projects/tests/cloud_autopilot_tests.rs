//! Autonomous handoffs for cloud workers: a Codex cloud worker's pushed commit is reviewed
//! locally, a failure goes back to the same cloud session, the corrected push is reviewed again,
//! and a pass marks it done. Claude Code cloud sessions are left to the user with one note.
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
fn enable_handoffs(st: &AppState, t: &Thread) {
    st.settings.write().unwrap().autonomous_handoffs = true;
    autopilot::sync_enabled(st);
    std::thread::sleep(std::time::Duration::from_millis(2));
    st.store.conn().execute("UPDATE threads SET started_at=?2 WHERE id=?1", rusqlite::params![t.id, now_ms()]).unwrap();
}

fn reviewers(st: &AppState, t: &Thread) -> Vec<Thread> {
    st.store.threads(Some(&t.project_id)).unwrap().into_iter().filter(|r| autopilot::review_target(st, r).as_deref() == Some(t.id.as_str())).collect()
}

/// `record_review` also hands the verdict on in the background, so a step may finish just after
/// the test's own pass returns.
async fn eventually(what: &str, mut ready: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !ready() {
        assert!(std::time::Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

async fn verdict(st: &Arc<AppState>, reviewer: &Thread, t: &Thread, sha: &str, passed: bool, summary: &str) {
    let grant = crate::mcp::Grant { owner: crate::mcp::Owner::Worker, thread_id: reviewer.id.clone(), project_id: t.project_id.clone() };
    let args = json!({"id":t.id, "passed":passed, "summary":summary, "expected_sha":sha});
    crate::mcp::tools::call(st, &grant, "record_review", &args).await.unwrap();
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

#[tokio::test(flavor = "multi_thread")]
async fn claude_cloud_worker_gets_one_manual_handoff_note() {
    let (_d, st, sink, t) = delivered_cloud_fixture(BackendKind::Claude).await;
    enable_handoffs(&st, &t);
    for _ in 0..3 {
        autopilot::advance(&st, &sink, &t.id).await;
    }
    let notes = st.store.items(&t.id, None).unwrap().into_iter().filter(|i| i.text.contains("Claude Code cloud session has finished")).count();
    assert_eq!(notes, 1);
    assert!(reviewers(&st, &t).is_empty());
    // The note's claim is complete, so a later pass never takes it over as a cut-off launch.
    st.store.conn().execute("UPDATE autopilot_actions SET created_at=0 WHERE thread_id=?1 AND action='cloud-manual'", [&t.id]).unwrap();
    autopilot::advance(&st, &sink, &t.id).await;
    let notes = st.store.items(&t.id, None).unwrap().into_iter().filter(|i| i.text.contains("Claude Code cloud session has finished")).count();
    assert_eq!(notes, 1, "the note is never repeated");
}

#[tokio::test(flavor = "multi_thread")]
async fn claude_cloud_worker_started_before_handoffs_gets_no_note() {
    let (_d, st, sink, t) = delivered_cloud_fixture(BackendKind::Claude).await;
    st.store.conn().execute("UPDATE threads SET started_at=1 WHERE id=?1", [&t.id]).unwrap();
    st.settings.write().unwrap().autonomous_handoffs = true;
    autopilot::advance(&st, &sink, &t.id).await;
    let notes = st.store.items(&t.id, None).unwrap().into_iter().filter(|i| i.text.contains("Claude Code cloud session has finished")).count();
    assert_eq!(notes, 0, "turning handoffs on never sweeps existing work");
}

#[tokio::test(flavor = "multi_thread")]
async fn cloud_handoffs_stay_off_with_the_setting() {
    let (d, st, sink, t) = delivered_cloud_fixture(BackendKind::Codex).await;
    // Handoffs are on by default, so turn them off: whether the worker counts as started after
    // they came on would otherwise depend on the clock.
    st.settings.write().unwrap().autonomous_handoffs = false;
    autopilot::sync_enabled(&st);
    fs::write(d.path().join("head"), "c".repeat(40)).unwrap();
    fs::write(d.path().join("comparison"), "1").unwrap();
    completed_turn(&st, &t);
    autopilot::advance(&st, &sink, &t.id).await;
    assert!(reviewers(&st, &t).is_empty());
    assert!(autopilot::history(&st, &t.id).unwrap().is_empty());
}
