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

    // The verdict for the reviewed commit is recorded and completes the worker.
    st.store.add_item(&r.id, "assistant", "Codex", &format!("Built and ran the tests.\nCOUNCIL_VERDICT: PASS {head}"), None, None, None).unwrap();
    completed_turn(&st, &r);
    autopilot::advance(&st, &sink, &r.id).await;
    let reviews: Vec<_> = st.store.items(&t.id, None).unwrap().into_iter().filter(|i| i.kind == "review").collect();
    assert_eq!(reviews.len(), 1, "{reviews:?}");
    assert_eq!(reviews[0].data.as_ref().unwrap()["expected_sha"], head.as_str());
    assert_eq!(reviews[0].data.as_ref().unwrap()["by_thread"], r.id.as_str());
    eventually("the worker to be done", || st.store.thread(&t.id).unwrap().status == "done").await;
    // Recorded once, even when the same turn is read again.
    autopilot::advance(&st, &sink, &r.id).await;
    assert_eq!(st.store.items(&t.id, None).unwrap().iter().filter(|i| i.kind == "review").count(), 1);
}

#[test]
fn cloud_verdict_lines_are_parsed_strictly() {
    use crate::projects::cloud::parse_verdict;
    let sha = "a".repeat(40);
    assert_eq!(parse_verdict(&format!("ok\nCOUNCIL_VERDICT: PASS {sha}")), Some((true, sha.clone())));
    assert_eq!(parse_verdict(&format!("COUNCIL_VERDICT: FAIL `{sha}`\n")), Some((false, sha.clone())));
    // The last verdict line wins.
    assert_eq!(parse_verdict(&format!("COUNCIL_VERDICT: FAIL {sha}\nCOUNCIL_VERDICT: PASS {sha}")), Some((true, sha.clone())));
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
    if r.session_id.is_none() {
        let _ = st.store.begin_cloud_dispatch(&r.id);
        st.store.pin_codex_session(&r.id, r.generation, "cloud-review-2").unwrap();
    }
    // A read-only worker is never reviewed (its branch is never published).
    let mut reviewer_as_target = st.store.thread(&r.id).unwrap();
    assert!(crate::mcp::tools::record_verdict(&st, &t, &mut reviewer_as_target, true, "x", &head, "codex", "x").await.unwrap_err().to_string().contains("never reviewed"));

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
async fn local_work_is_pushed_for_review_and_cloud_images_are_read_from_the_branch() {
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

    // Local work: its exact commit goes to its own branch on GitHub.
    let wt = root.join("local-wt");
    git::git(&repo, &["worktree", "add", "-q", "-b", "local/work", wt.to_str().unwrap(), "main"]).unwrap();
    fs::write(wt.join("local.txt"), "x").unwrap();
    git::git(&wt, &["add", "."]).unwrap();
    git::git(&wt, &["-c", "user.name=W", "-c", "user.email=w@example.invalid", "commit", "-qm", "local"]).unwrap();
    let local_head = git::git(&wt, &["rev-parse", "HEAD"]).unwrap().trim().to_string();
    let mut local = t.clone();
    local.cloud = false;
    local.worktree_path = Some(wt.display().to_string());
    local.branch = Some("local/work".into());
    autopilot::push_for_review(&st, &local, &local_head).await.unwrap();
    assert_eq!(git::git(&origin, &["rev-parse", "refs/heads/local/work"]).unwrap().trim(), local_head);
    // A branch on GitHub that moved elsewhere is never overwritten.
    let other = git::git(&repo, &["rev-parse", "main"]).unwrap().trim().to_string();
    git::git(&repo, &["push", "-q", "-f", "origin", &format!("{other}:refs/heads/local/work")]).unwrap();
    fs::write(wt.join("local2.txt"), "y").unwrap();
    git::git(&wt, &["add", "."]).unwrap();
    git::git(&wt, &["-c", "user.name=W", "-c", "user.email=w@example.invalid", "commit", "-qm", "local2"]).unwrap();
    let rewritten = git::git(&wt, &["rev-parse", "HEAD"]).unwrap().trim().to_string();
    git::git(&origin, &["update-ref", "refs/heads/local/work", &git::git(&origin, &["commit-tree", "-m", "elsewhere", &format!("{other}^{{tree}}")]).unwrap().trim().to_string()]).unwrap();
    assert!(autopilot::push_for_review(&st, &local, &rewritten).await.is_err());
    // Cloud work and work on another computer are never pushed from here.
    assert!(autopilot::push_for_review(&st, &t, &local_head).await.is_err());
}
