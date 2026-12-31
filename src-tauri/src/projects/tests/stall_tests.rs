//! Work that waits while nothing starts is told in the project chat, with the reason. Work that is
//! under way, or waits for work that is, never is.
use super::cloud_autopilot_tests::*;
use super::*;
use crate::projects::{pause, stall};
use crate::store::{now_ms, CloudDisconnect, CloudDisconnectCause};

const MIN: i64 = 60_000;

struct Stall {
    _d: tempfile::TempDir,
    st: Arc<AppState>,
    sink: Sink,
    /// A Claude web worker at work.
    t: Thread,
    seat: Thread,
    now: i64,
}

async fn project() -> Stall {
    let (d, st, sink, t) = claude_fixture().await;
    let seat = st.store.create_thread_kind(&t.project_id, "Coordinator", "-", "claude", "a", None, "read_only", "user", "coordinator").unwrap();
    st.store.conn().execute("UPDATE threads SET session_id='s', status='idle' WHERE id=?1", [&seat.id]).unwrap();
    Stall { _d: d, st, sink, t, seat, now: now_ms() }
}

impl Stall {
    /// The heartbeat looks every 30 seconds. Every four minutes is enough here.
    async fn pass(&mut self, minutes: i64) {
        let end = self.now + minutes * MIN;
        while self.now < end {
            self.now = (self.now + 4 * MIN).min(end);
            stall::check(&self.st, &self.sink, self.now).await;
        }
    }

    fn said(&self, text: &str) -> usize {
        self.st.store.items(&self.seat.id, None).unwrap().iter().filter(|i| i.kind == "system" && i.text.contains(text)).count()
    }

    /// A worker with files of its own that waits in the queue, on the account that `t` has.
    fn queued(&self) -> Thread {
        crate::orchestration::dispatch::attach(&self.st.store, &self.t, &json!({"files": ["art"]})).unwrap();
        let w = queued_behind(&self.st, &self.t);
        self.st.store.conn().execute("UPDATE threads SET account_id=?2 WHERE id=?1", [Some(&w.id), self.t.account_id.as_ref()]).unwrap();
        self.st.store.thread(&w.id).unwrap()
    }

    fn dump(&self) -> String {
        format!("{:?}", self.st.store.items(&self.seat.id, None).unwrap().iter().map(|i| &i.text).collect::<Vec<_>>())
    }

    fn does_something(&self) {
        let i = self.st.store.add_item(&self.seat.id, "assistant", "Claude", "On it.", None, None, None).unwrap();
        self.st.store.conn().execute("UPDATE thread_items SET created_at=?2 WHERE id=?1", rusqlite::params![i.id, self.now]).unwrap();
    }

    fn status(&self, t: &Thread, status: &str) {
        self.st.store.conn().execute("UPDATE threads SET status=?2 WHERE id=?1", [t.id.as_str(), status]).unwrap();
    }

    fn news(&self) {
        coordinator::hold_plain(&self.st, &self.t.project_id, "[Council] Something finished".into());
    }
}

const STALLED: &str = "Work has stalled";

#[tokio::test(flavor = "multi_thread")]
async fn a_coordinator_that_takes_no_news_is_told_about_until_it_does() {
    let mut s = project().await;
    s.status(&s.seat, "working");
    s.pass(60).await;
    assert_eq!(s.said(STALLED), 0, "no news waits");
    s.news();
    s.pass(20).await;
    assert_eq!(s.said(STALLED), 0);
    s.pass(8).await;
    assert_eq!((s.said("news has waited for the coordinator"), s.said("still in a turn")), (1, 1));
    s.pass(170).await;
    assert_eq!(s.said(STALLED), 1);
    s.pass(20).await;
    assert_eq!(s.said(STALLED), 2, "it still lasts");
    s.now += MIN;
    s.does_something();
    s.pass(4).await;
    assert_eq!((s.said("at work again"), s.said(STALLED)), (1, 2));
    // Its own long turn is no stall while it does something.
    for _ in 0..10 {
        s.pass(15).await;
        s.does_something();
    }
    assert_eq!((s.said("at work again"), s.said(STALLED)), (1, 2));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sleeping_computer_a_pause_or_an_unused_coordinator_is_no_stall() {
    let mut s = project().await;
    s.status(&s.seat, "working");
    s.news();
    s.pass(16).await;
    s.now += 8 * 60 * MIN;
    s.pass(16).await;
    assert_eq!(s.said(STALLED), 0, "the computer slept");
    pause::pause(&s.st, &s.sink, &s.t.project_id, None).await.unwrap();
    s.pass(60).await;
    assert_eq!(s.said(STALLED), 0, "paused");

    let mut s = project().await;
    s.st.store.conn().execute("UPDATE threads SET session_id=NULL WHERE id=?1", [&s.seat.id]).unwrap();
    s.news();
    s.pass(60).await;
    assert_eq!(s.said(STALLED), 0, "nobody has used it");
}

/// Nothing in the test starts the queue, as when Council's own queue is stuck.
#[tokio::test(flavor = "multi_thread")]
async fn ready_work_that_never_starts_is_told_although_others_run() {
    let mut s = project().await;
    let w = s.queued();
    s.pass(16).await;
    assert_eq!(s.said(STALLED), 0);
    s.pass(12).await;
    assert_eq!((s.said("a worker waits to start"), s.said(&format!("nothing that holds T{} back", w.number))), (1, 1), "{} {:?}", s.dump(), crate::projects::queue::waiting_for(&s.st, &w));
    // The coordinator hears it as well.
    assert!(coordinator::has_notes(&s.st, &s.t.project_id));
    s.st.store.conn().execute("UPDATE threads SET status='working', started_at=?2 WHERE id=?1", rusqlite::params![w.id, s.now + MIN]).unwrap();
    s.pass(4).await;
    assert_eq!(s.said("Queued work is starting again"), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn held_work_is_told_once_and_only_when_nothing_is_at_work() {
    let mut s = project().await;
    let w = s.queued();
    crate::orchestration::ipc::set_state(&s.st, json!({"scope":"project","project_id":s.t.project_id,"policy":{"max_parallel":1}})).unwrap();
    s.pass(60).await;
    assert_eq!(s.said(STALLED), 0, "T{} is at work", s.t.number);
    // Every place is free, but the project allows none.
    crate::orchestration::ipc::set_state(&s.st, json!({"scope":"project","project_id":s.t.project_id,"policy":{"max_parallel":0}})).unwrap();
    s.status(&s.t, "done");
    s.pass(16).await;
    assert_eq!(s.said(STALLED), 0, "the work has only just ended");
    s.pass(16).await;
    assert_eq!((s.said("Nothing has been at work"), s.said(&format!("T{} \"Next\": New work is paused", w.number))), (1, 1), "{}", s.dump());
    s.pass(400).await;
    assert_eq!(s.said("Nothing has been at work"), 1, "the reason is known by now");
}

#[tokio::test(flavor = "multi_thread")]
async fn work_lost_at_codex_is_left_alone_for_two_hours_and_then_told_once() {
    let (_d, st, sink, t) = delivered_cloud_fixture(BackendKind::Codex).await;
    st.settings.write().unwrap().notifications = false;
    let told = || st.store.items(&t.id, None).unwrap().iter().filter(|i| i.text.contains(&format!("(continues T{})", t.number))).count();
    for (status, minutes, disconnected, count) in [("working", 90, true, 0), ("working", 130, false, 0), ("done", 130, true, 0), ("working", 3 * 24 * 60, true, 0), ("working", 130, true, 1), ("working", 130, true, 1)] {
        let at = now_ms() - minutes * MIN;
        let m = json!({"state":"stale","since":at,"last_activity":at,"disconnected":disconnected,"transport_error":at,
            "disconnect":disconnected.then_some(CloudDisconnect { cause: CloudDisconnectCause::StreamError, at, turn: None, item: None, task: None, last_progress: None, exit_code: None, noticed: true })});
        // The second look at the same loss has the same times.
        if told() == 0 {
            st.store.conn().execute("UPDATE threads SET status=?2, started_at=?4, cloud_monitor=?3 WHERE id=?1", rusqlite::params![t.id, status, m.to_string(), at]).unwrap();
        }
        stall::check(&st, &sink, now_ms()).await;
        assert_eq!(told(), count, "{status} {minutes} {disconnected} {:?} {:?}", st.store.thread(&t.id).unwrap().cloud_monitor, crate::projects::cloud_capacity::lost(&st.store, &st.store.thread(&t.id).unwrap(), now_ms()));
    }
    let notes: i64 = st.store.conn().query_row("SELECT count(*) FROM coordinator_notes WHERE instr(text,'lost its connection to Codex')>0", [], |r| r.get(0)).unwrap();
    assert_eq!(notes, 1);
}

fn redo(s: &Stall, t: &Thread, task: serde_json::Value) {
    s.st.store.conn().execute("DELETE FROM orchestration_tasks WHERE id=?1", [&t.id]).unwrap();
    crate::orchestration::dispatch::attach(&s.st.store, t, &task).unwrap();
}

/// Work was under way for an hour and ended 30 seconds ago. Nothing has stood still for 20 minutes.
#[tokio::test(flavor = "multi_thread")]
async fn no_alarm_seconds_after_running_work_ended() {
    let mut s = project().await;
    s.queued();
    crate::orchestration::ipc::set_state(&s.st, json!({"scope":"project","project_id":s.t.project_id,"policy":{"max_parallel":1}})).unwrap();
    s.pass(60).await;
    assert_eq!(s.said(STALLED), 0);
    s.now += 4 * MIN + MIN / 2;
    s.status(&s.t, "done");
    s.now += MIN / 2;
    // The first look after it: the heartbeat looks every 30 seconds.
    stall::check(&s.st, &s.sink, s.now).await;
    assert_eq!(s.said(STALLED), 0, "{}", s.dump());
}

/// The same, but what is queued waits for the result, which the coordinator is accepting now.
#[tokio::test(flavor = "multi_thread")]
async fn no_alarm_while_the_coordinator_settles_the_result() {
    let mut s = project().await;
    let w = s.queued();
    redo(&s, &w, json!({"files": ["docs/next.md"], "dependencies": [s.t.id]}));
    s.status(&s.seat, "working");
    s.pass(60).await;
    assert_eq!(s.said(STALLED), 0, "{}", s.dump());
    s.status(&s.t, "idle"); // ended its turn, result not accepted yet
    s.now += 5 * MIN;
    s.does_something();
    stall::check(&s.st, &s.sink, s.now).await;
    assert_eq!(s.said(STALLED), 0, "{}", s.dump());
}

/// Another project starts a worker every 15 minutes.
#[tokio::test(flavor = "multi_thread")]
async fn another_busy_project_does_not_hide_a_stall() {
    let mut s = project().await;
    s.queued();
    let other = s.st.store.create_project(&crate::store::ProjectInput { name: "Other".into(), short: "oth".into(), ..Default::default() }).unwrap();
    for _ in 0..24 {
        let o = s.st.store.create_thread(&other.id, "Other", "task", "claude", "a", None, "edit_in_worktree", "user").unwrap();
        s.st.store.conn().execute("UPDATE threads SET status='done', started_at=?2 WHERE id=?1", rusqlite::params![o.id, s.now]).unwrap();
        s.pass(15).await;
    }
    assert!(s.said(STALLED) > 0, "six hours, untold: {}", s.dump());
}

/// Eight older workers wait for good reason. The ninth is ready and never starts.
#[tokio::test(flavor = "multi_thread")]
async fn a_ready_worker_behind_eight_held_ones_is_told() {
    let mut s = project().await;
    redo(&s, &s.t, json!({"files": ["art"]}));
    for _ in 0..8 {
        let h = queued_behind(&s.st, &s.t);
        redo(&s, &h, json!({"files": ["docs/next.md"], "dependencies": [s.t.id]}));
    }
    let w = queued_behind(&s.st, &s.t);
    s.st.store.conn().execute("UPDATE threads SET account_id=?1 WHERE status='queued'", [&s.t.account_id]).unwrap();
    redo(&s, &w, json!({"files": ["src/free.rs"]}));
    let w = s.st.store.thread(&w.id).unwrap();
    assert!(crate::projects::queue::waiting_for(&s.st, &w).is_none(), "{:?}", crate::projects::queue::waiting_for(&s.st, &w));
    s.pass(360).await;
    assert!(s.said(STALLED) > 0, "six hours, untold: {}", s.dump());
}
