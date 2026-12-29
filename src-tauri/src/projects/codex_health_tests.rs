use super::*;
use crate::{backends::BackendKind, store::ProjectInput};
use serde_json::json;

fn thread(s: &Store, profile: &str) -> String {
    let project = match s.projects().unwrap().first() {
        Some(p) => p.id.clone(),
        None => s.create_project(&ProjectInput { name: "P".into(), short: "p".into(), ..Default::default() }).unwrap().id,
    };
    let account = match s.accounts().unwrap().first() {
        Some(a) => a.id.clone(),
        None => s.add_account(BackendKind::Codex, "C", None).unwrap().id,
    };
    let id = s.create_thread(&project, "T", "do", "codex", &account, None, profile, "user").unwrap().id;
    s.conn().execute("UPDATE threads SET cloud=1,session_id=?1 WHERE id=?1", [&id]).unwrap();
    if profile == "read_only" {
        s.conn().execute("INSERT INTO orchestration_tasks(id,body) VALUES(?1,'{\"review_of\":\"w\"}')", [&id]).unwrap();
    }
    id
}

fn loss(turn: &str, at: i64, progress: Option<i64>) -> CloudDisconnect {
    CloudDisconnect::new(Cause::LauncherExit, at, Some(turn), None, None, progress, Some(1))
}

#[test]
fn a_lost_review_counts_once_and_an_answer_settles_it() {
    let s = Store::in_memory().unwrap();
    let (worker, reviewer) = (thread(&s, "edit_in_worktree"), thread(&s, "read_only"));
    began(&s, &worker, "w1", true, Some("0.180.0"));
    ended(&s, &worker, "w1", End::Completed);
    began(&s, &reviewer, "r1", true, Some("0.180.0"));
    let start: i64 = s.conn().query_row("SELECT started_at FROM codex_turns WHERE turn='r1'", [], |r| r.get(0)).unwrap();
    lost(&s, "r1", &loss("r1", start + 900_000, Some(start + 60_000)));
    // The consequence of the same loss changes nothing.
    lost(&s, "r1", &loss("r1", start + 999_000, None));
    ended(&s, &reviewer, "r1", End::Failed);
    // Asked for the verdict, and lost again.
    began(&s, &reviewer, "r2", true, Some("0.180.0"));
    lost(&s, "r2", &loss("r2", start + 1_000_000, None));

    let h = read(&s).unwrap();
    let group = |role: &str| h.groups.iter().find(|g| g.role == role).cloned().unwrap();
    assert_eq!((group("worker").sessions, group("worker").lost), (1, 0));
    assert_eq!((group("reviewer").sessions, group("reviewer").lost, group("reviewer").answered), (1, 1, 0));
    assert_eq!(group("reviewer").version.as_deref(), Some(env!("CARGO_PKG_VERSION")));
    assert_eq!(group("reviewer").codex.as_deref(), Some("0.180.0"));
    let first = h.recent.last().unwrap();
    assert_eq!((first.ran_ms, first.silent_ms, first.answered), (Some(900_000), Some(840_000), false));
    assert_eq!(first.why, "The Codex launcher exited with code 1 before a result");

    // A busy refusal is no turn at all. The answer that comes in the end settles both losses.
    began(&s, &reviewer, "r3", true, Some("0.180.0"));
    never_began(&s, "r3");
    began(&s, &reviewer, "r4", true, Some("0.180.0"));
    ended(&s, &reviewer, "r4", End::Completed);
    let h = read(&s).unwrap();
    let g = h.groups.iter().find(|g| g.role == "reviewer").unwrap();
    assert_eq!((g.sessions, g.lost, g.answered), (1, 1, 1));
    assert!(h.recent.iter().all(|l| l.answered));
}

#[test]
fn versions_stay_apart_and_the_newest_comes_first() {
    let s = Store::in_memory().unwrap();
    for (turn, version, codex) in [("a", "0.9.0", "0.178.0"), ("b", "0.10.0", "0.178.0"), ("c", "0.10.0", "0.180.0")] {
        let t = thread(&s, "read_only");
        began(&s, &t, turn, true, Some(codex));
        s.conn().execute("UPDATE codex_turns SET version=?2 WHERE turn=?1", [turn, version]).unwrap();
    }
    let seen: Vec<_> = read(&s).unwrap().groups.into_iter().map(|g| (g.version.unwrap(), g.codex.unwrap())).collect();
    assert_eq!(seen, [("0.10.0", "0.180.0"), ("0.10.0", "0.178.0"), ("0.9.0", "0.178.0")].map(|(a, b)| (a.to_string(), b.to_string())));
}

#[test]
fn work_from_before_is_read_from_its_timeline() {
    let s = Store::in_memory().unwrap();
    let (fine, silent, answered) = (thread(&s, "read_only"), thread(&s, "read_only"), thread(&s, "read_only"));
    for t in [&silent, &answered] {
        let d = CloudDisconnect::new(Cause::StreamError, 5_000, Some("t"), None, None, Some(2_000), None);
        s.add_item(t, "system", "Council", "No live cloud stream", Some(&json!({"disconnect": d})), None, Some("disconnect-t-5000")).unwrap();
    }
    s.add_item(&answered, "assistant", "C", "COUNCIL_VERDICT: PASS x", None, None, None).unwrap();
    let h = read(&s).unwrap();
    assert_eq!(h.groups, [Group { version: None, codex: None, role: "reviewer".into(), cloud: true, sessions: 3, lost: 2, answered: 1 }]);
    assert_eq!(h.recent.len(), 2);
    assert!(h.recent.iter().all(|l| l.why == "Codex reported that its stream was lost" && l.silent_ms == Some(3_000)));
    // Once it takes a turn that is kept, it is no longer counted from its timeline.
    began(&s, &fine, "new", true, None);
    let h = read(&s).unwrap();
    assert_eq!(h.groups.iter().map(|g| g.sessions).collect::<Vec<_>>(), [1, 2]);

    // One that was lost before stays in the old count when it goes on, or that count would improve by itself.
    s.conn().execute("UPDATE thread_items SET created_at=created_at-1000", []).unwrap();
    began(&s, &silent, "again", true, None);
    let h = read(&s).unwrap();
    assert_eq!(h.groups.iter().map(|g| (g.sessions, g.lost)).collect::<Vec<_>>(), [(2, 0), (2, 2)]);
    assert_eq!(h.recent.len(), 2);
}

#[test]
fn only_a_version_is_read_from_codex() {
    assert_eq!(version_in("codex-cli 0.180.0\n").as_deref(), Some("0.180.0"));
    assert_eq!(version_in("WARNING: /home/me/x token=abc"), None);
}

#[tokio::test]
async fn a_session_on_this_computer_is_counted_too() {
    use crate::projects::{start_thread, tests::{new, setup, wait_status}};
    let (_dir, st, sink, _, project) = setup(true);
    let t = start_thread(st.clone(), sink.clone(), new(&project, &st, BackendKind::Codex, "Fix")).await.unwrap();
    wait_status(&st, &t.id, &["waiting_for_you"]).await;
    // Waiting for an approval is still the same turn.
    assert_eq!(st.store.conn().query_row("SELECT count(*) FROM codex_turns WHERE end IS NULL", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
    crate::projects::stop(&st, &t.id).await.unwrap();
    wait_status(&st, &t.id, &["stopped"]).await;
    let h = read(&st.store).unwrap();
    assert_eq!(h.groups.iter().map(|g| (g.role.as_str(), g.cloud, g.sessions, g.lost)).collect::<Vec<_>>(), [("worker", false, 1, 0)]);
    let end: String = st.store.conn().query_row("SELECT end FROM codex_turns", [], |r| r.get(0)).unwrap();
    assert_eq!(end, "stopped");
    // The same turn, had it ended on a lost connection.
    st.store.conn().execute("UPDATE codex_turns SET end=NULL", []).unwrap();
    let turn: String = st.store.conn().query_row("SELECT turn FROM codex_turns", [], |r| r.get(0)).unwrap();
    lost_here(&st.store, &turn);
    assert_eq!(read(&st.store).unwrap().recent[0].why, "The connection was lost");
}

/// Opening a session again without a message, or interrupting its turn, answers nothing.
#[tokio::test]
async fn only_a_completed_turn_answers_an_earlier_loss() {
    use crate::projects::{interrupt, is_running, resume, start_thread, stop, tests::{new, setup, wait_status}};
    let (_dir, st, sink, _, project) = setup(true);
    let start = |task: &str| {
        let mut n = new(&project, &st, BackendKind::Codex, "Fix");
        n.task = task.into();
        start_thread(st.clone(), sink.clone(), n)
    };
    let nap = || tokio::time::sleep(std::time::Duration::from_millis(20));

    let t = start("Fix").await.unwrap();
    wait_status(&st, &t.id, &["waiting_for_you"]).await;
    let turn: String = st.store.conn().query_row("SELECT turn FROM codex_turns", [], |r| r.get(0)).unwrap();
    lost_here(&st.store, &turn);
    stop(&st, &t.id).await.unwrap();
    wait_status(&st, &t.id, &["stopped"]).await;
    while is_running(&st, &t.id).await { nap().await; }
    resume(st.clone(), sink.clone(), &t.id, None).await.unwrap();
    wait_status(&st, &t.id, &["idle"]).await;
    assert!(!read(&st.store).unwrap().recent[0].answered);
    stop(&st, &t.id).await.unwrap();

    let t = start("steer-me").await.unwrap();
    wait_status(&st, &t.id, &["working"]).await;
    while !st.store.items(&t.id, None).unwrap().iter().any(|i| i.kind == "tool") { nap().await; }
    interrupt(&st, &t.id).await.unwrap();
    wait_status(&st, &t.id, &["idle"]).await;
    let ends: Vec<Option<String>> = st.store.conn().prepare("SELECT end FROM codex_turns ORDER BY rowid").unwrap().query_map([], |r| r.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap();
    assert_eq!(ends, [Some("lost".into()), Some("stopped".into())]);
    stop(&st, &t.id).await.unwrap();
}

/// Through the real turn, not by hand: Codex reports the lost stream as a failed turn.
#[tokio::test]
async fn a_stream_lost_on_this_computer_is_counted_as_lost() {
    use crate::projects::{start_thread, stop, tests::{new, setup, wait_status}};
    let (_dir, st, sink, _, project) = setup(true);
    let mut n = new(&project, &st, BackendKind::Codex, "Fix");
    n.task = "lose-me".into();
    let t = start_thread(st.clone(), sink.clone(), n).await.unwrap();
    wait_status(&st, &t.id, &["failed"]).await;
    let h = read(&st.store).unwrap();
    assert_eq!(h.groups.iter().map(|g| (g.role.as_str(), g.cloud, g.sessions, g.lost, g.answered)).collect::<Vec<_>>(), [("worker", false, 1, 1, 0)]);
    assert_eq!(h.recent[0].why, "The connection was lost");
    stop(&st, &t.id).await.unwrap();
}

/// Read-only work is a review only when it reviews something.
#[test]
fn only_a_review_counts_as_a_reviewer() {
    let s = Store::in_memory().unwrap();
    let (review, research, coordinator) = (thread(&s, "read_only"), thread(&s, "read_only"), thread(&s, "read_only"));
    s.conn().execute("UPDATE orchestration_tasks SET body='{\"task_kind\":\"research\"}' WHERE id=?1", [&research]).unwrap();
    s.conn().execute("DELETE FROM orchestration_tasks WHERE id=?1", [&coordinator]).unwrap();
    s.conn().execute("UPDATE threads SET kind='coordinator' WHERE id=?1", [&coordinator]).unwrap();
    let c = s.conn();
    assert_eq!([&review, &research, &coordinator].map(|t| role(&c, t).unwrap()), ["reviewer", "worker", "coordinator"]);
}
