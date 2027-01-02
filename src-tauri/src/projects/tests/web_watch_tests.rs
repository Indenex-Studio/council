//! A silent Claude web session is asked once and then replaced on the same thread and branch, and
//! its check-ins count as signs of life. Runs against the stand-in for Claude and GitHub.
use super::cloud_autopilot_tests::*;
use super::*;
use crate::projects::{autopilot, claude_cloud, web_turns, web_watch};
use std::{fs, path::Path};

type Fixture = (tempfile::TempDir, Arc<AppState>, Sink, Thread);

fn lines(root: &Path, file: &str) -> usize {
    fs::read_to_string(root.join(file)).unwrap_or_default().lines().count()
}

fn said(st: &AppState, t: &Thread, text: &str) -> usize {
    st.store.items(&t.id, None).unwrap().iter().filter(|i| i.text.contains(text)).count()
}

fn notes(st: &AppState, t: &Thread, text: &str) -> usize {
    st.store.conn().query_row("SELECT count(*) FROM coordinator_notes WHERE project_id=?1 AND instr(text,?2)>0", [&t.project_id, text], |r| r.get(0)).unwrap()
}

/// The next heartbeat, `minutes` later.
async fn after(f: &Fixture, minutes: i64) {
    minutes_pass(&f.1, &f.3, minutes);
    web_watch::summary(&f.1.store, &f.3).unwrap(); // creates the table
    f.1.store.conn().execute("UPDATE web_restarts SET at=at-?1", [minutes * 60_000]).unwrap();
    autopilot::advance(&f.1, &f.2, &f.3.id).await;
}

fn check_in(f: &Fixture, turn: i64, text: &str) {
    fs::write(f.0.path().join("report"), format!("Council-Report: {} {turn} {text}", f.3.id)).unwrap();
}

fn turn_ended(f: &Fixture, turn: i64, how: &str) {
    fs::write(f.0.path().join("turns"), format!("Council-Turn: {} {turn} {how}", web_watch::public_id(&f.3))).unwrap();
}

const ENDED: &str = "Your turn ended without Council's finish line";

/// A Claude web worker in a project with a coordinator.
async fn started() -> Fixture {
    let f = claude_fixture().await;
    f.1.store.create_thread_kind(&f.3.project_id, "Coordinator", "-", "claude", "a", None, "read_only", "user", "coordinator").unwrap();
    f
}

/// A session whose pushed commit failed review and that was sent the findings.
async fn corrected() -> (Fixture, String) {
    let (d, st, sink, t) = started().await;
    let head = "c".repeat(40);
    fs::write(d.path().join("head"), &head).unwrap();
    fs::write(d.path().join("message"), claude_cloud::done_line(&t, 0)).unwrap();
    autopilot::advance(&st, &sink, &t.id).await;
    let r = reviewers(&st, &t).remove(0);
    cloud_verdict(&st, &sink, &r, &head, false).await;
    autopilot::advance(&st, &sink, &t.id).await;
    eventually("the correction", || autopilot::completed_at(&st, &t.id, &head, "correct").is_some()).await;
    ((d, st, sink, t), head)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_silent_after_a_correction_is_replaced_from_its_last_push() {
    let (f, head) = corrected().await;
    let (root, st, t) = (f.0.path(), &f.1, &f.3);
    let old = t.session_id.clone().unwrap();
    after(&f, 40).await;
    assert_eq!(said(st, t, "Council has seen no push"), 0);
    after(&f, 10).await;
    assert_eq!((said(st, t, "Council has seen no push"), lines(root, "launches")), (1, 1), "asked first");
    after(&f, 40).await;
    assert_eq!(lines(root, "launches"), 1);
    after(&f, 10).await;

    let now = st.store.thread(&t.id).unwrap();
    assert_eq!(lines(root, "launches"), 2, "{:?}", st.store.items(&t.id, None).unwrap().iter().map(|i| &i.text).collect::<Vec<_>>());
    assert_eq!((now.status.as_str(), &now.branch, &now.cloud_env), ("cloud_pending", &t.branch, &t.cloud_env));
    assert_ne!(now.session_id.as_deref(), Some(old.as_str()));
    let brief = fs::read_to_string(root.join("briefs")).unwrap();
    let brief = brief.rsplit("Council requires").next().unwrap();
    // The correction was message 1 and the question message 2.
    for part in [head.as_str(), "Do the thing", "Checked it.", "independent review of your commit", &claude_cloud::done_line(t, 3), "Council-Report:"] {
        assert!(brief.contains(part), "no {part:?} in {brief}");
    }
    assert!(!brief.contains("Council has seen no push") && !brief.contains("on a new branch named"), "{brief}");
    // The old session is told to stop, and nobody is asked for anything.
    assert!(fs::read_to_string(root.join("followups")).unwrap().contains("handed this work to another session"));
    assert_eq!((notes(st, t, "gave the work to a fresh session"), notes(st, t, "needs a decision"), notes(st, t, "claude.ai")), (1, 0, 0));

    // An old session that wakes can't finish the new one's work. The new one can.
    let review = |c: &str, turn: i64| {
        fs::write(root.join("head"), c.repeat(40)).unwrap();
        fs::write(root.join("message"), claude_cloud::done_line(t, turn)).unwrap();
    };
    review("d", 1);
    after(&f, 1).await;
    assert_eq!(reviewers(st, t).len(), 1);
    review("e", 3);
    after(&f, 1).await;
    assert_eq!(reviewers(st, t).len(), 2, "{:?}", autopilot::history(st, &t.id));
}

/// Another web worker of the project checked in, so check-ins are known to arrive.
fn others_check_in(f: &Fixture) {
    let (st, t) = (&f.1, &f.3);
    let o = st.store.create_thread(&t.project_id, "Other", "task", "claude", "a", None, "edit_in_worktree", "user").unwrap();
    st.store.set_thread_status(&o.id, "done", None).unwrap();
    st.store.conn().execute("INSERT INTO autopilot_actions(thread_id,sha,action,detail,created_at,completed) VALUES(?1,'x','report','{\"turn\":0,\"waiting\":false,\"text\":\"x\"}',?2,1)",
        rusqlite::params![o.id, crate::store::now_ms()]).unwrap();
}

/// Where check-ins arrive, a session that never gave a sign is replaced after 65 minutes instead of 90.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_that_never_gave_a_sign_is_replaced_sooner() {
    for sign in [false, true] {
        let f = started().await;
        let (root, st, t) = (f.0.path(), &f.1, &f.3);
        others_check_in(&f);
        after(&f, 27).await;
        assert_eq!(said(st, t, "Council has seen no push"), 0);
        after(&f, 5).await;
        assert_eq!(said(st, t, "Council has seen no push"), 1);
        after(&f, 25).await;
        assert_eq!(lines(root, "launches"), 1);
        if sign {
            check_in(&f, 1, "working: a long build");
        }
        after(&f, 12).await;
        assert_eq!(lines(root, "launches"), if sign { 1 } else { 2 }, "{sign}");
        // The one that answered is at work. It has the full time again.
        if sign {
            after(&f, 40).await;
            assert_eq!((said(st, t, "Council has seen no push"), lines(root, "launches")), (1, 1));
            after(&f, 7).await;
            assert_eq!(said(st, t, "Council has seen no push"), 2);
            after(&f, 25).await;
            assert_eq!(lines(root, "launches"), 1);
            after(&f, 7).await;
            assert_eq!(lines(root, "launches"), 2);
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_check_in_is_a_sign_of_life_and_a_question_reaches_the_coordinator() {
    let (f, _) = corrected().await;
    let (root, st, t) = (f.0.path(), &f.1, &f.3);
    let summary = || web_watch::summary(&st.store, &st.store.thread(&t.id).unwrap()).unwrap();
    assert_eq!(summary()["last_message_read"], "not confirmed");
    after(&f, 40).await;
    check_in(&f, 1, "working: running the long build");
    after(&f, 3).await;
    assert_eq!(said(st, t, "The worker checked in: running the long build"), 1);
    assert_eq!((&summary()["last_message_read"], &summary()["last_check_in"]["state"]), (&json!(true), &json!("working")));
    after(&f, 40).await;
    assert_eq!(said(st, t, "Council has seen no push"), 0, "it was heard 40 minutes ago");

    // A number nobody gave out and another worker's name say nothing.
    check_in(&f, 9, "working: x");
    after(&f, 1).await;
    fs::write(root.join("report"), "Council-Report: someone 1 working: x").unwrap();
    after(&f, 1).await;
    assert_eq!(said(st, t, "The worker checked in"), 1);

    // While it waits for an answer, it is neither asked nor replaced.
    check_in(&f, 1, "waiting: Should old saves load?");
    after(&f, 1).await;
    after(&f, 300).await;
    after(&f, 300).await;
    assert_eq!((notes(st, t, "Should old saves load?"), said(st, t, "Council has seen no push"), lines(root, "launches")), (1, 0, 1));
    // The answer starts the clock again.
    send(st.clone(), f.2.clone(), &t.id, "Yes", "Coordinator").await.unwrap();
    after(&f, 50).await;
    assert_eq!(said(st, t, "Council has seen no push"), 1);
}

/// A checkpoint of a session that waits for an answer is neither asked about nor reviewed.
#[tokio::test(flavor = "multi_thread")]
async fn a_checkpoint_is_not_reviewed_while_its_question_is_open() {
    let f = started().await;
    let (root, st, t) = (f.0.path(), &f.1, &f.3);
    fs::write(root.join("head"), "c".repeat(40)).unwrap();
    check_in(&f, 0, "waiting: Which format?");
    after(&f, 0).await;
    after(&f, 25).await;
    after(&f, 300).await;
    assert_eq!((notes(st, t, "Which format?"), said(st, t, "no finish line"), reviewers(st, t).len()), (1, 0, 0));
    send(st.clone(), f.2.clone(), &t.id, "The new one", "Coordinator").await.unwrap();
    after(&f, 25).await;
    assert_eq!(said(st, t, "no finish line"), 1, "the answer starts the clock again");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_that_never_pushed_starts_over_and_replacements_end() {
    let f = started().await;
    let (root, st, t) = (f.0.path(), &f.1, &f.3);
    let waiting = queued_behind(st, t);
    let hold = || crate::orchestration::dispatch::hold(st, &waiting).unwrap();
    for n in 2..=3 {
        after(&f, 50).await;
        after(&f, 50).await;
        assert_eq!(lines(root, "launches"), n);
        let brief = fs::read_to_string(root.join("briefs")).unwrap();
        assert!(brief.rsplit("Council requires").next().unwrap().contains("pushed nothing"), "{brief}");
        assert_eq!(hold().as_deref(), Some("file_conflict"));
    }
    after(&f, 50).await;
    after(&f, 50).await;
    after(&f, 50).await;
    assert_eq!((lines(root, "launches"), notes(st, t, "Settle it yourself")), (3, 1));
    assert_eq!(hold(), None, "its files are free");
    // A later message is a new start.
    send(st.clone(), f.2.clone(), &t.id, "Try again", "Coordinator").await.unwrap();
    assert_eq!(hold().as_deref(), Some("file_conflict"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_worker_that_continues_a_silent_one_gets_its_files() {
    let (f, _) = corrected().await;
    let (root, st, t) = (f.0.path(), &f.1, &f.3);
    let next = queued_behind(st, t);
    let hold = || crate::orchestration::dispatch::hold(st, &next).unwrap();
    after(&f, 50).await;
    assert_eq!(hold().as_deref(), Some("file_conflict"));
    st.store.conn().execute("UPDATE threads SET title=?2 WHERE id=?1", [&next.id, &format!("Parser, final fixes (replaces T{} and T99)", t.number)]).unwrap();
    after(&f, 50).await;
    assert_eq!((hold(), lines(root, "launches"), notes(st, t, "continues its work")), (None, 1, 1));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_replacement_that_cannot_launch_keeps_the_old_session() {
    let (f, _) = corrected().await;
    let (root, st, t) = (f.0.path(), &f.1, &f.3);
    after(&f, 50).await;
    // Before Claude is asked: the download from GitHub runs out of time, twice.
    fs::write(root.join("slow-clones"), "2").unwrap();
    after(&f, 50).await;
    let now = || st.store.thread(&t.id).unwrap();
    assert_eq!((now().session_id, now().status.as_str(), lines(root, "launches")), (t.session_id.clone(), "cloud_pending", 1));
    assert_eq!(web_turns::latest(&st.store, &t.id).unwrap(), (3, 2), "the message was never sent");
    after(&f, 5).await;
    assert_eq!(lines(root, "launches"), 1, "not again at once");
    // After Claude was asked: the launch may have been made, so nothing is repeated right away.
    fs::write(root.join("refuse-launch"), "").unwrap();
    after(&f, 10).await;
    assert_eq!((now().session_id, now().status.as_str(), lines(root, "launches")), (t.session_id.clone(), "cloud_pending", 2));
    after(&f, 20).await;
    assert_eq!(lines(root, "launches"), 2);
    // If it went through after all, its finish counts.
    fs::write(root.join("head"), "d".repeat(40)).unwrap();
    fs::write(root.join("message"), claude_cloud::done_line(t, 4)).unwrap();
    after(&f, 1).await;
    assert_eq!(reviewers(st, t).len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_replacement_cut_off_by_a_restart_puts_the_old_session_back() {
    for (phase, session, kept) in [("configured", None, true), ("sent", None, true), ("sent", Some("session_new12345"), false)] {
        let (_d, st, _sink, t) = claude_fixture().await;
        let turn = web_turns::begin(&st.store, &t.id).unwrap();
        web_watch::begin(&st.store, &t, turn, "", t.account_id.as_deref().unwrap()).unwrap();
        st.store.conn().execute("UPDATE threads SET cloud_phase=?2,session_id=?3 WHERE id=?1", rusqlite::params![t.id, phase, session]).unwrap();
        st.store.mark_threads_interrupted().unwrap();
        let now = st.store.thread(&t.id).unwrap();
        assert_eq!((now.status.as_str(), now.session_id.as_deref()), ("cloud_pending", if kept { t.session_id.as_deref() } else { session }), "{phase}");
        assert_eq!(web_turns::latest(&st.store, &t.id).unwrap().1, i64::from(phase == "sent"));
        st.store.require_cloud_session(&now).unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn silence_of_days_is_left_to_the_coordinator_who_can_settle_it() {
    let (f, _) = corrected().await;
    let (root, st, t) = (f.0.path(), &f.1, &f.3);
    let next = queued_behind(st, t);
    after(&f, 30 * 60).await;
    assert_eq!((notes(st, t, "over a day ago"), said(st, t, "Council has seen no push"), lines(root, "launches")), (1, 0, 1));

    let coordinator = st.store.seat_thread(&t.project_id, "coordinator").unwrap().unwrap();
    let grant = crate::mcp::Grant { owner: crate::mcp::Owner::Coordinator, thread_id: coordinator.id, project_id: t.project_id.clone() };
    let call = |tool: &'static str, args: serde_json::Value| { let (st, grant) = (st.clone(), grant.clone()); async move { crate::mcp::tools::call(&st, &grant, tool, &args).await } };
    call("restart_worker", json!({"id": t.id})).await.unwrap();
    assert_eq!(lines(root, "launches"), 2);
    assert_ne!(st.store.thread(&t.id).unwrap().session_id, t.session_id);

    // Work that depends on it doesn't start on a failed review by accident.
    st.store.conn().execute("UPDATE orchestration_tasks SET body=json_set(body,'$.dependencies',json_array(?2)) WHERE id=?1", [&next.id, &t.id]).unwrap();
    let e = call("mark_worker_done", json!({"id": t.id, "reason": "covered"})).await.unwrap_err();
    assert!(format!("{e:#}").contains("depends on"), "{e:#}");
    check_in(&f, 2, "working: on it");
    after(&f, 1).await;
    call("mark_worker_done", json!({"id": t.id, "reason": "covered", "force": true})).await.unwrap();
    assert_eq!(st.store.thread(&t.id).unwrap().status, "done");
    assert_eq!(said(st, t, "The coordinator marked this done: covered"), 1);
    eventually("the check-in branch to go", || !root.join("report").exists()).await;
}

/// A message the session never answered, sent before its last checkpoint push.
#[tokio::test(flavor = "multi_thread")]
async fn message_before_a_checkpoint_survives() {
    let f = started().await;
    let (root, st, t) = (f.0.path(), &f.1, &f.3);
    send(st.clone(), f.2.clone(), &t.id, "ALSO ADD THE EXPORT BUTTON", "Coordinator").await.unwrap();
    after(&f, 20).await;
    fs::write(root.join("head"), "c".repeat(40)).unwrap();
    fs::write(root.join("message"), "checkpoint, without a finish line").unwrap();
    after(&f, 1).await;
    after(&f, 5).await;
    web_watch::restart_now(st, &f.2, &st.store.thread(&t.id).unwrap()).await.unwrap();
    assert_eq!(lines(root, "launches"), 2);
    let brief = fs::read_to_string(root.join("briefs")).unwrap();
    assert!(brief.rsplit("Council requires").next().unwrap().contains("ALSO ADD THE EXPORT BUTTON"), "MESSAGE LOST: {brief}");
}

/// Its branch had work, was merged and deleted. Nothing may be started over.
#[tokio::test(flavor = "multi_thread")]
async fn a_deleted_branch_is_not_started_over() {
    let (f, _) = corrected().await;
    let (root, st, t) = (f.0.path(), &f.1, &f.3);
    fs::remove_file(root.join("head")).unwrap();
    after(&f, 50).await;
    after(&f, 50).await;
    let brief = fs::read_to_string(root.join("briefs")).unwrap_or_default();
    assert_eq!(lines(root, "launches"), 1, "STARTED OVER: {} {:?}", brief.rsplit("Council requires").next().unwrap(), said(st, t, "nothing had been pushed"));
}

/// A later worker that only mentions the branch (to merge it once it is ready) replaces nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_mention_of_the_branch_is_no_successor() {
    let (f, _) = corrected().await;
    let (st, t) = (&f.1, &f.3);
    let next = queued_behind(st, t);
    st.store.conn().execute("UPDATE threads SET task=?2 WHERE id=?1", [&next.id, &format!("Write the notes. Don't touch `{}`: that worker is still busy with the parser.", t.branch.as_deref().unwrap())]).unwrap();
    after(&f, 50).await;
    assert_eq!((notes(st, t, "continues its work"), said(st, t, "Council has seen no push")), (0, 1), "ABANDONED WITHOUT BEING ASKED: {:?}", fs::read_to_string(f.0.path().join("followups")));
}

/// The same with an issue in common and the number in a "don't touch" sentence.
#[tokio::test(flavor = "multi_thread")]
async fn a_mention_of_the_number_is_no_successor() {
    let (f, _) = corrected().await;
    let (st, t) = (&f.1, &f.3);
    let next = queued_behind(st, t);
    st.store.conn().execute("UPDATE threads SET issue=7 WHERE id IN (?1,?2)", [&next.id, &t.id]).unwrap();
    st.store.conn().execute("UPDATE threads SET task=?2 WHERE id=?1", [&next.id, &format!("Second half of the issue. T{} does the first half, leave that alone.", t.number)]).unwrap();
    after(&f, 50).await;
    assert_eq!(notes(st, t, "continues its work"), 0, "ABANDONED");
}

/// A pass of an older commit doesn't cover what was pushed after it.
#[tokio::test(flavor = "multi_thread")]
async fn mark_done_needs_a_pass_of_the_newest_push() {
    let (d, st, sink, t) = started().await;
    let old = "c".repeat(40);
    fs::write(d.path().join("head"), &old).unwrap();
    autopilot::advance(&st, &sink, &t.id).await;
    st.store.add_item(&t.id, "review", "Reviewer", "ok", Some(&json!({"expected_sha": old, "commit": old, "passed": true, "by_thread": "r"})), None, None).unwrap();
    fs::write(d.path().join("head"), "d".repeat(40)).unwrap();
    minutes_pass(&st, &t, 5);
    autopilot::advance(&st, &sink, &t.id).await;
    let next = queued_behind(&st, &t);
    st.store.conn().execute("UPDATE orchestration_tasks SET body=json_set(body,'$.dependencies',json_array(?2)) WHERE id=?1", [&next.id, &t.id]).unwrap();
    let coordinator = st.store.seat_thread(&t.project_id, "coordinator").unwrap().unwrap();
    let grant = crate::mcp::Grant { owner: crate::mcp::Owner::Coordinator, thread_id: coordinator.id, project_id: t.project_id.clone() };
    let before = crate::orchestration::dispatch::hold(&st, &next).unwrap();
    let r = crate::mcp::tools::call(&st, &grant, "mark_worker_done", &json!({"id": t.id, "reason": "ready"})).await;
    let after = crate::orchestration::dispatch::hold(&st, &next).unwrap();
    assert!(r.is_err(), "MARKED DONE: {r:?}, dependent held before by {before:?}, after by {after:?}");
}

/// A message and a mark-done while the replacement launches.
#[tokio::test(flavor = "multi_thread")]
async fn mark_done_and_message_during_a_replacement() {
    let (f, _) = corrected().await;
    let (root, st, t) = (f.0.path().to_path_buf(), f.1.clone(), f.3.clone());
    fs::write(root.join("pause"), "").unwrap();
    let (s, k, w) = (st.clone(), f.2.clone(), st.store.thread(&t.id).unwrap());
    let job = tokio::spawn(async move { web_watch::restart_now(&s, &k, &w).await });
    eventually("the launch", || root.join("entered").exists()).await;
    let sent = send(st.clone(), f.2.clone(), &t.id, "MIDWAY", "Coordinator").await;
    let done = mark_done(&st, &f.2, &t.id).await;
    let _ = fs::write(root.join("release"), "");
    let _ = fs::remove_file(root.join("pause"));
    job.await.unwrap().unwrap();
    let now = st.store.thread(&t.id).unwrap();
    assert!(sent.is_err() && done.is_err(), "{sent:?} {done:?}");
    assert_eq!(now.status, "cloud_pending");
    assert_ne!(now.session_id, t.session_id);
}

/// Council was closed for hours while an undeclared session worked and checked in, but didn't push.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_that_checked_in_while_council_was_closed_keeps_its_files() {
    use crate::orchestration::dispatch;
    let f = started().await;
    let (st, sink, t) = (&f.1, &f.2, &f.3);
    let waiting = queued_behind(st, t);
    let hold = || dispatch::hold(st, &waiting).unwrap();
    after(&f, 1).await;
    assert_eq!(hold().as_deref(), Some("file_conflict"), "it works");
    minutes_pass(st, t, 4 * 60);
    assert_eq!(hold().as_deref(), Some("file_conflict"), "closed: not silence");
    check_in(&f, 0, "working: still busy");
    // First half of the first poll after the start.
    let p = st.store.project(&t.project_id).unwrap();
    let _ = claude_cloud::delivery(st, &p, t).await;
    let between = hold();
    autopilot::advance(st, sink, &t.id).await;
    st.claude_polls.lock().unwrap().clear();
    autopilot::advance(st, sink, &t.id).await;
    let later = hold();
    assert_eq!((between.as_deref(), later.as_deref()), (Some("file_conflict"), Some("file_conflict")));
}

/// Council reads no check-ins of graphical work, of workers from before handoffs were on, or of
/// read-only ones, while the heartbeat still reads their branch. That alone frees their slot.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_whose_check_ins_are_never_read_frees_its_slot() {
    use crate::orchestration::dispatch;
    for change in ["visual=1", "profile='read_only'", "started_at=1"] {
        let f = started().await;
        let (d, st, sink, t) = (&f.0, &f.1, &f.2, &f.3);
        st.store.conn().execute(&format!("UPDATE threads SET {change} WHERE id=?1"), [&t.id]).unwrap();
        dispatch::attach(&st.store, t, &serde_json::json!({"files": ["art"]})).unwrap();
        let waiting = queued_behind(st, t);
        crate::orchestration::ipc::set_state(st, serde_json::json!({"scope":"project","project_id":t.project_id,"policy":{"max_parallel":1}})).unwrap();
        fs::write(d.path().join("head"), "c".repeat(40)).unwrap();
        fs::write(d.path().join("message"), claude_cloud::done_line(t, 0)).unwrap();
        let project = st.store.project(&t.project_id).unwrap();
        let mut held = vec![];
        for minutes in [1, 5 * 60] {
            minutes_pass(st, t, minutes);
            autopilot::advance(st, sink, &t.id).await;
            claude_cloud::delivery(st, &project, &st.store.thread(&t.id).unwrap()).await.unwrap();
            held.push(dispatch::hold(st, &waiting).unwrap());
        }
        assert_eq!(held, [Some("parallel_limit".to_string()), None], "{change}");
    }
}

/// The report ends the wait, once for each pushed commit. Then the session's silence counts as before.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_that_stopped_after_a_correction_is_asked_within_minutes() {
    let (f, _) = corrected().await;
    let (root, st, t) = (f.0.path(), &f.1, &f.3);
    // The end of an earlier turn says nothing about the correction, which was message 1.
    turn_ended(&f, 0, "finished");
    after(&f, 5).await;
    after(&f, 5).await;
    assert_eq!(said(st, t, ENDED), 0);
    turn_ended(&f, 1, "background");
    after(&f, 5).await;
    after(&f, 5).await;
    assert_eq!(said(st, t, ENDED), 0, "something still runs there");
    turn_ended(&f, 1, "finished\n\nUncommitted: yes");
    after(&f, 0).await;
    assert_eq!(said(st, t, ENDED), 0, "its branch is read once more first");
    let summary = web_watch::summary(&st.store, &st.store.thread(&t.id).unwrap()).unwrap();
    assert_eq!((&summary["last_turn_ended"]["how"], &summary["last_turn_ended"]["uncommitted_changes"], &summary["finished"]), (&json!("finished"), &json!(true), &json!(false)));
    after(&f, 2).await;
    assert_eq!((said(st, t, ENDED), lines(root, "launches")), (1, 1));
    // It stops again without a word: not asked a second time, and replaced when it stays silent.
    turn_ended(&f, 2, "finished");
    after(&f, 2).await;
    after(&f, 30).await;
    assert_eq!((said(st, t, ENDED), lines(root, "launches")), (1, 1));
    after(&f, 20).await;
    assert_eq!((said(st, t, "Council has seen no push"), lines(root, "launches")), (0, 2));
    let brief = fs::read_to_string(root.join("briefs")).unwrap();
    assert!(!brief.rsplit("Council requires").next().unwrap().contains(ENDED));
    // The old session's report says nothing about the new one, which has message 3.
    turn_ended(&f, 2, "failed server_error");
    after(&f, 2).await;
    assert_eq!(said(st, t, "server_error"), 0);
}

/// The end of a turn is no finish line: the push is asked about sooner, and not reviewed.
#[tokio::test(flavor = "multi_thread")]
async fn a_push_without_a_finish_line_is_asked_about_when_the_turn_ended() {
    let f = started().await;
    let (root, st, t) = (f.0.path(), &f.1, &f.3);
    fs::write(root.join("head"), "c".repeat(40)).unwrap();
    turn_ended(&f, 0, "finished");
    after(&f, 0).await;
    after(&f, 2).await;
    after(&f, 2).await;
    assert_eq!((said(st, t, "no finish line"), said(st, t, ENDED), reviewers(st, t).len()), (1, 0, 0));
    fs::write(root.join("head"), "d".repeat(40)).unwrap();
    fs::write(root.join("message"), claude_cloud::done_line(t, 1)).unwrap();
    turn_ended(&f, 1, "finished");
    after(&f, 2).await;
    assert_eq!(reviewers(st, t).len(), 1);
}

/// A question that was checked in before the turn ended stays the coordinator's.
#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_session_with_an_open_question_is_not_asked() {
    let (f, _) = corrected().await;
    check_in(&f, 1, "waiting: Which format?");
    turn_ended(&f, 1, "finished");
    after(&f, 0).await;
    after(&f, 5).await;
    after(&f, 5).await;
    assert_eq!((notes(&f.1, &f.3, "Which format?"), said(&f.1, &f.3, ENDED)), (1, 0));
}

/// Another message fixes neither a limit nor an account.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_turn_is_asked_to_go_on_only_when_that_can_help() {
    for (kind, asked, told) in [("server_error", 1, 0), ("rate_limit", 0, 0), ("billing_error", 0, 1)] {
        let (f, _) = corrected().await;
        let (st, t) = (&f.1, &f.3);
        turn_ended(&f, 1, &format!("failed {kind}"));
        after(&f, 0).await;
        after(&f, 5).await;
        after(&f, 5).await;
        assert_eq!((said(st, t, ENDED), notes(st, t, kind)), (asked, told), "{kind}");
        assert_eq!(said(st, t, &format!("ended the session's turn with an error ({kind})")), 1);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn both_status_branches_go_when_the_worker_is_done() {
    let f = started().await;
    let left = || ["report", "turns"].iter().any(|b| f.0.path().join(b).exists());
    check_in(&f, 0, "working: x");
    turn_ended(&f, 0, "finished");
    f.1.store.conn().execute("UPDATE threads SET status='done' WHERE id=?1", [&f.3.id]).unwrap();
    // Neither was ever read.
    web_watch::clean_up(&f.1, &f.3);
    eventually("the clean-up", || !left()).await;
    // The session's last turn ends only now.
    turn_ended(&f, 0, "finished");
    eventually("the second look", || !left()).await;
}

/// Another Claude account, with a folder of its own. The stand-in refuses those in "refuse-accounts"
/// by the folder's name, and the first account as "default".
fn second_account(f: &Fixture) -> crate::backends::Account {
    let folder = f.0.path().join("second");
    fs::create_dir(&folder).unwrap();
    f.1.store.add_account(crate::backends::BackendKind::Claude, "Second", Some(&folder)).unwrap()
}

/// Hearthwood on Jan 2 2027: the account of the fresh session was refused with error 403. Nothing was
/// started there, so the next account takes the work at once, and the refused one isn't tried again.
#[tokio::test(flavor = "multi_thread")]
async fn a_refused_account_gives_way_to_the_next_one_at_once() {
    let (f, _) = corrected().await;
    let (root, st, t) = (f.0.path(), &f.1, &f.3);
    let (own, second) = (t.account_id.clone().unwrap(), second_account(&f));
    after(&f, 50).await;
    fs::write(root.join("refuse-accounts"), "default").unwrap();
    after(&f, 50).await;
    let now = st.store.thread(&t.id).unwrap();
    assert_eq!((now.account_id.as_deref(), now.status.as_str(), lines(root, "launches")), (Some(second.id.as_str()), "cloud_pending", 3), "{:?}", st.store.items(&t.id, None).unwrap().iter().map(|i| &i.text).collect::<Vec<_>>());
    assert_ne!(now.session_id, t.session_id);
    let refusals = || notes(st, t, "Claude refuses to open web sessions on");
    assert_eq!((refusals(), notes(st, t, "gave the work to a fresh session on Second")), (1, 1));
    assert!(crate::orchestration::web_refusal::held(&st.store, &own) && !crate::orchestration::web_refusal::held(&st.store, &second.id));

    // No route gives the refused account web work: a review, a worker, or one that names it.
    let project = st.store.project(&t.project_id).unwrap();
    let pick = |args: serde_json::Value| crate::orchestration::delegate_or_default(st, &project, &args, &mut json!({"task":{}})).unwrap().id;
    assert_eq!(pick(json!({"title":"x","task":"y","backend":"claude","cloud":true})), second.id);
    let name = st.store.account(&own).unwrap().name;
    assert_eq!(pick(json!({"title":"x","task":"y","account":name,"cloud":true})), second.id);
    let author = st.store.insert_thread(&t.project_id, "Codex", "task", "codex", "x", None, "edit_in_worktree", "user", "worker", true).unwrap();
    let web = || autopilot::web_reviewer_accounts(st, &project, &author, 1, &[]).map(|a| a[0].id.clone());
    assert_eq!(web().unwrap(), second.id);
    // Its open sessions and work on this computer go on.
    let old = st.store.insert_thread(&t.project_id, "Open", "task", "claude", &own, None, "edit_in_worktree", "user", "worker", true).unwrap();
    st.store.conn().execute("UPDATE threads SET session_id='session_12345678' WHERE id=?1", [&old.id]).unwrap();
    let launch = |id: Option<&str>| crate::orchestration::launch(&st.store, &st.settings(), &st.store.account(&own).unwrap(), Some(&t.project_id), id, None, None);
    launch(Some(&old.id)).unwrap();
    launch(None).unwrap();

    // With every account refused, nothing is launched and the review isn't either.
    crate::orchestration::web_refusal::record(&st.store, &second.id, 403).unwrap();
    assert!(web().is_err());
    crate::orchestration::web_refusal::clear(&st.store, &own).unwrap();
    assert_eq!(web().unwrap(), own);
}

/// The only account is refused: the old session stays, and Claude isn't asked again each time.
#[tokio::test(flavor = "multi_thread")]
async fn a_refusal_without_another_account_waits() {
    let (f, _) = corrected().await;
    let (root, st, t) = (f.0.path(), &f.1, &f.3);
    after(&f, 50).await;
    fs::write(root.join("refuse-accounts"), "default").unwrap();
    for _ in 0..3 {
        after(&f, 50).await;
    }
    let now = st.store.thread(&t.id).unwrap();
    assert_eq!((now.session_id, now.status.as_str(), lines(root, "launches")), (t.session_id.clone(), "cloud_pending", 2));
    assert_eq!(notes(st, t, "Claude refuses to open web sessions on"), 1);
    // The hold is over and Claude lets it in again.
    fs::remove_file(root.join("refuse-accounts")).unwrap();
    st.store.conn().execute("UPDATE web_refusals SET until=1", []).unwrap();
    after(&f, 50).await;
    assert_ne!(st.store.thread(&t.id).unwrap().session_id, t.session_id);
    assert_eq!(st.store.conn().query_row("SELECT count(*) FROM web_refusals", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
}

/// A reviewer that Claude refuses is replaced in the same pass, and nobody is asked to step in.
#[tokio::test(flavor = "multi_thread")]
async fn a_refused_reviewer_is_replaced_at_once() {
    let f = started().await;
    let (root, st, t) = (f.0.path(), &f.1, &f.3);
    second_account(&f);
    let folder = root.join("third");
    fs::create_dir(&folder).unwrap();
    let third = st.store.add_account(crate::backends::BackendKind::Claude, "Third", Some(&folder)).unwrap();
    for codex in st.store.accounts().unwrap().into_iter().filter(|a| a.kind == crate::backends::BackendKind::Codex) {
        let now = crate::store::now_ms();
        let out = json!({"account_id":codex.id,"provider":"codex","observed_at_ms":now,"weekly_remaining_pct":0.,"weekly_reset_at_ms":now + 86_400_000,"thread_id":null});
        st.store.conn().execute("INSERT INTO orchestration_usage VALUES(?1,?2)", rusqlite::params![codex.id, out.to_string()]).unwrap();
    }
    fs::write(root.join("refuse-accounts"), "second").unwrap();
    // Only the worker's branch is on GitHub, not its reviewers'.
    for dir in ["branches", "messages"] {
        fs::create_dir(root.join(dir)).unwrap();
    }
    fs::write(root.join("branches").join(t.branch.as_deref().unwrap().replace('/', "+")), "c".repeat(40)).unwrap();
    fs::write(root.join("messages").join("c".repeat(40)), claude_cloud::done_line(t, 0)).unwrap();
    autopilot::advance(st, &f.2, &t.id).await;
    let live: Vec<_> = reviewers(st, t).into_iter().filter(|r| r.status == "cloud_pending").collect();
    assert_eq!(live.len(), 1, "{:?} {:?}", reviewers(st, t).iter().map(|r| (&r.status, &r.error)).collect::<Vec<_>>(), st.store.items(&t.id, None).unwrap().iter().map(|i| &i.text).collect::<Vec<_>>());
    assert_eq!(live[0].account_id.as_deref(), Some(third.id.as_str()));
    assert_eq!((notes(st, t, "could not start a reviewer"), notes(st, t, "Claude refuses to open web sessions on Second")), (0, 1));
}

/// The state that the app shows. Council sees only check-ins and pushes, so a launch alone, a sign from long
/// ago and a message that nobody answered never count as work.
#[tokio::test(flavor = "multi_thread")]
async fn a_web_session_shows_as_working_only_while_it_gives_signs() {
    let f = started().await;
    let (st, t) = (&f.1, &f.3);
    let shown = || async {
        let row = crate::projects::workers(st).await.unwrap().into_iter().find(|r| r.thread.id == t.id).unwrap();
        row.thread.web_session.unwrap()
    };
    let state = || async { shown().await.state };
    assert_eq!(state().await, "starting");
    // Council was closed since the launch: it can't say that the session is silent.
    minutes_pass(st, t, 50);
    st.store.conn().execute("DELETE FROM autopilot_actions WHERE thread_id=?1 AND action IN ('read','heard')", [&t.id]).unwrap();
    assert_eq!(state().await, "unread");
    autopilot::advance(st, &f.2, &t.id).await;
    assert_eq!(state().await, "quiet");

    check_in(&f, 0, "working: reading the platform service");
    after(&f, 3).await;
    let s = shown().await;
    assert_eq!((s.state, s.check_in.as_deref(), s.sign_at), ("working", Some("reading the platform service"), s.check_in_at));
    assert!(s.pushed_at.is_none());
    check_in(&f, 0, "waiting: Which port?");
    after(&f, 3).await;
    assert_eq!(state().await, "asked");
    send(st.clone(), f.2.clone(), &t.id, "8080", "Coordinator").await.unwrap();
    assert_eq!(state().await, "messaged", "its question is no sign that it read the answer");
    check_in(&f, 1, "working: on port 8080");
    after(&f, 3).await;
    minutes_pass(st, t, 1);
    send(st.clone(), f.2.clone(), &t.id, "And log it", "Coordinator").await.unwrap();
    assert_eq!(state().await, "working", "a message in the middle of its work doesn't stop it");
    minutes_pass(st, t, 46);
    autopilot::advance(st, &f.2, &t.id).await;
    assert_eq!(said(st, t, "Council has seen no push"), 2, "once after the launch, and once now");
    assert_eq!(state().await, "quiet", "Council's own question is no sign of life");

    let head = "c".repeat(40);
    fs::write(f.0.path().join("head"), &head).unwrap();
    fs::write(f.0.path().join("message"), "A checkpoint").unwrap();
    after(&f, 3).await;
    let s = shown().await;
    assert_eq!((s.state, s.sign_at), ("working", s.pushed_at));
}

/// A turn that Council knows has ended is not shown as work, and what an earlier session said isn't shown
/// as the new one's.
#[tokio::test(flavor = "multi_thread")]
async fn a_web_session_that_stopped_says_so_and_why() {
    for how in ["failed rate_limit", "failed authentication_failed", "finished", "background"] {
        let f = started().await;
        let (st, t) = (&f.1, &f.3);
        let shown = || web_watch::web_session(&st.store, &st.store.thread(&t.id).unwrap(), crate::store::now_ms()).unwrap();
        check_in(&f, 0, "working: on it");
        after(&f, 3).await;
        turn_ended(&f, 0, how);
        after(&f, 1).await;
        minutes_pass(st, t, 2);
        let s = shown();
        if how == "background" {
            assert_eq!((s.state, s.ended), ("working", None));
            continue;
        }
        assert_eq!((s.state, s.ended.as_deref()), ("stopped", Some(how)));
        minutes_pass(st, t, 30);
        assert_eq!(shown().state, "stopped", "{how}");
        send(st.clone(), f.2.clone(), &t.id, "Go on", "Coordinator").await.unwrap();
        assert_eq!((shown().state, shown().ended), ("messaged", None), "{how}");
        check_in(&f, 1, "working: going on");
        after(&f, 3).await;
        assert_eq!(shown().state, "working", "{how}");
    }
    let f = started().await;
    check_in(&f, 0, "working: on it");
    for minutes in [3, 30, 14, 5, 30, 10] {
        after(&f, minutes).await;
    }
    assert_eq!(lines(f.0.path(), "launches"), 2);
    let s = web_watch::web_session(&f.1.store, &f.1.store.thread(&f.3.id).unwrap(), crate::store::now_ms()).unwrap();
    assert_eq!((s.state, s.check_in, s.check_in_at), ("starting", None, None));
}

/// Which message a turn answered counts, not only when Council read that it ended.
#[tokio::test(flavor = "multi_thread")]
async fn an_ended_turn_says_nothing_about_a_later_message() {
    for how in ["finished", "failed server_error"] {
        // Message 1 was sent during turn 0, so the session goes on with it when that turn ends.
        let f = started().await;
        let (st, t) = (&f.1, &f.3);
        let shown = || web_watch::web_session(&st.store, &st.store.thread(&t.id).unwrap(), crate::store::now_ms()).unwrap().state;
        check_in(&f, 0, "working: on it");
        after(&f, 10).await;
        send(st.clone(), f.2.clone(), &t.id, "Also do this", "Coordinator").await.unwrap();
        turn_ended(&f, 0, how);
        after(&f, 1).await;
        minutes_pass(st, t, 2);
        assert_eq!(shown(), "working", "{how}: the end of turn 0 was read after message 1");
        check_in(&f, 1, "working: on the second thing");
        after(&f, 0).await;
        assert_eq!(shown(), "working", "{how}");
        minutes_pass(st, t, 20);
        assert_eq!(shown(), "working", "{how}");
        turn_ended(&f, 1, how);
        after(&f, 1).await;
        minutes_pass(st, t, 2);
        assert_eq!(shown(), "stopped", "{how}: nothing is left to go on with");
    }

    // The answer comes right after the end, and the session checks in for it at once.
    let f = started().await;
    let (st, t) = (&f.1, &f.3);
    let shown = || web_watch::web_session(&st.store, &st.store.thread(&t.id).unwrap(), crate::store::now_ms()).unwrap().state;
    check_in(&f, 0, "working: on it");
    after(&f, 10).await;
    turn_ended(&f, 0, "failed server_error");
    after(&f, 2).await;
    assert_eq!(shown(), "stopped");
    send(st.clone(), f.2.clone(), &t.id, "Go on", "Coordinator").await.unwrap();
    assert_eq!(shown(), "messaged");
    check_in(&f, 1, "working: going on");
    after(&f, 0).await;
    assert_eq!(shown(), "working");
    minutes_pass(st, t, 20);
    assert_eq!(shown(), "working");
}

/// Claude turns down the checkout of a large repository while a fresh session takes the work over.
#[tokio::test(flavor = "multi_thread")]
async fn a_takeover_keeps_its_pin_when_claude_wants_the_whole_repository() {
    let f = started().await;
    let (root, st, t) = (f.0.path().to_path_buf(), f.1.clone(), f.3.clone());
    after(&f, 1).await;
    let before = st.store.thread(&t.id).unwrap();
    let launches = lines(&root, "launches");
    fs::write(root.join("size"), "2500000").unwrap();
    fs::write(root.join("refuse-light"), "Not uploading this working tree\n").unwrap();
    web_watch::restart_now(&st, &f.2, &before).await.unwrap();
    let now = st.store.thread(&t.id).unwrap();
    assert_ne!(now.session_id, before.session_id);
    assert_eq!(now.cloud_env, before.cloud_env);
    assert_eq!(lines(&root, "launches"), launches + 1, "one new session");
    assert_eq!(fs::read_to_string(root.join("checkouts-asked")).unwrap(), "whole\nlight\nwhole\n");
}
