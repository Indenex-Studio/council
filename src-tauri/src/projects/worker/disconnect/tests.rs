//! Offline: a shell script plays `codex exec --cloud --json` and loses its stream in one known way.

use super::*;
use crate::projects::worker::{spawn_cloud, CloudLaunch};
use crate::projects::{is_running, project_input, recover_cloud, send, stop, tests::setup, update_project};
use crate::backends::BackendKind;
use crate::chats::Sink;
use crate::state::AppState;
use crate::store::{now_ms, Item, Thread};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Text the fake CLI prints in every diagnostic. None of it may be recorded.
const LEAKS: [&str; 5] = ["fixture-secret", "/home/fixture", "auth.json", "token=", "stream disconnected:"];

struct Fixture {
    dir: tempfile::TempDir,
    st: Arc<AppState>,
    sink: Sink,
    events: Arc<Mutex<Vec<(String, Value)>>>,
    id: String,
}

impl Fixture {
    /// A Codex cloud worker whose task already exists, so every prompt is a follow-up turn.
    fn new() -> Self {
        Self::with_task(true)
    }

    /// Without a task, the first prompt is the brief of a new one.
    fn with_task(exists: bool) -> Self {
        let (dir, st, sink, events, project) = setup(true);
        let mut input = project_input(&project);
        input.github_repo = Some("org/demo".into());
        let project = update_project(&st, &project.id, input).unwrap();
        let account = st.store.accounts().unwrap().into_iter().find(|a| a.kind == BackendKind::Codex).unwrap();
        let t = st.store.insert_thread(&project.id, "Worker", "task", "codex", &account.id, None,
            "edit_in_worktree", "user", "worker", true).unwrap();
        st.store.reserve_branch(&t.id, &project, "codex/work", "main").unwrap();
        st.store.set_thread_cloud(&t.id, None, "codex/work", "main").unwrap();
        st.store.set_thread_started(&t.id).unwrap();
        if exists {
            st.store.begin_cloud_dispatch(&t.id).unwrap();
            st.store.pin_codex_session(&t.id, t.generation, "cloud-thread-1").unwrap();
        }
        crate::projects::git::git(dir.path(), &["init", "-q", "-b", "main"]).unwrap();
        crate::projects::git::git(dir.path(), &["remote", "add", "origin", "https://github.com/org/demo.git"]).unwrap();
        Self { dir, st, sink, events, id: t.id }
    }

    fn thread(&self) -> Thread {
        self.st.store.thread(&self.id).unwrap()
    }

    fn items(&self) -> Vec<Item> {
        self.st.store.items(&self.id, None).unwrap()
    }

    fn user_item(&self, text: &str) -> Item {
        self.items().into_iter().find(|i| i.kind == "user" && i.text == text).unwrap()
    }

    fn notices(&self) -> Vec<Item> {
        self.items().into_iter().filter(|i| i.text.starts_with("No live cloud stream")).collect()
    }

    /// Start a monitor. With a prompt it sends one follow-up turn.
    async fn monitor(&self, prompt: Option<&str>) {
        self.start(prompt, false).await;
    }

    fn noticed(&self) -> bool {
        self.thread().cloud_monitor.is_some_and(|m| m.disconnect.is_some_and(|d| d.noticed))
    }

    async fn start(&self, prompt: Option<&str>, create: bool) {
        let t = self.thread();
        let launch = CloudLaunch {
            program: format!("{}/tests/fakes/fake_codex_cloud_disconnect.sh", env!("CARGO_MANIFEST_DIR")).into(),
            account: self.st.store.account(t.account_id.as_deref().unwrap()).unwrap(),
            cwd: self.dir.path().to_owned(), env: None, model: None,
        };
        spawn_cloud(self.st.clone(), self.sink.clone(), self.id.clone(), t.generation, launch,
            prompt.map(Into::into), create).await.unwrap();
    }

    async fn until(&self, what: &str, done: impl Fn(&Self) -> bool) {
        tokio::time::timeout(Duration::from_secs(10), async {
            while !done(self) { tokio::time::sleep(Duration::from_millis(5)).await; }
        }).await.unwrap_or_else(|_| panic!("never: {what}; monitor {:?}", self.thread().cloud_monitor));
    }

    async fn delivered(&self, text: &str, status: &str) {
        self.until(&format!("{text} is {status}"), |f| f.items().iter().any(|i|
            i.kind == "user" && i.text == text && i.status.as_deref() == Some(status))).await;
    }

    async fn settled(&self, prompt: &str, status: &str) {
        self.until("settled", |f| f.items().iter().any(|i| i.kind == "user" && i.text == prompt
            && !matches!(i.status.as_deref(), Some("cloud_queued" | "cloud_sending")))).await;
        assert_eq!(self.user_item(prompt).status.as_deref(), Some(status), "{prompt}");
    }

    async fn stop(&self) {
        let _ = stop(&self.st, &self.id).await;
        tokio::time::timeout(Duration::from_secs(10), async {
            while is_running(&self.st, &self.id).await { tokio::time::sleep(Duration::from_millis(5)).await; }
        }).await.unwrap();
    }

    async fn acknowledge(&self, item: &Item, from: &str) {
        recover_cloud(&self.st, &self.sink, &self.id, self.thread().generation, &item.id, from).await.unwrap();
    }

    /// Everything a client, the coordinator or a later session can read about this worker.
    fn exposed(&self) -> String {
        json!([self.thread(), self.items(), *self.events.lock().unwrap()]).to_string()
    }

    /// As [exposed], without Council's own IDs and timestamps: a random ID or
    /// a time can hold any short run of digits, and would look like a leak.
    fn exposed_text(&self) -> String {
        let mut out = String::new();
        let mut run = String::new();
        for c in self.exposed().chars().chain([' ']) {
            if c.is_ascii_hexdigit() || c == '-' {
                run.push(c);
            } else {
                out.push_str(if run.len() >= 10 { "#" } else { &run });
                run.clear();
                out.push(c);
            }
        }
        out
    }

    fn assert_redacted(&self, case: &str) {
        let exposed = self.exposed();
        for leak in LEAKS {
            assert!(!exposed.contains(leak), "{case}: {leak} was recorded");
        }
    }
}

#[tokio::test]
async fn each_stream_loss_records_its_own_cause_time_and_turn_without_cli_text() {
    for (prompt, cause, exit_code, phrase) in [
        ("d498-lost-event", Cause::StreamError, None, "Codex reported that its stream was lost"),
        ("d498-lost-stderr", Cause::StreamError, None, "Codex reported that its stream was lost"),
        ("d498-eof", Cause::EofWithoutTerminal, None, "the stream closed without a result"),
        ("d498-exit", Cause::LauncherExit, Some(3), "the Codex launcher exited with code 3 before a result"),
        ("d498-signal", Cause::LauncherExit, None, "the Codex launcher exited before a result"),
        ("d498-malformed", Cause::MalformedStream, None, "the stream had unreadable output"),
        ("d498-typeless", Cause::MalformedStream, None, "the stream had unreadable output"),
        ("d498-unbound", Cause::AmbiguousStream, None, "the stream's output could not be matched to this task"),
        ("d498-read", Cause::ReadFailure, None, "the stream could not be read"),
    ] {
        let f = Fixture::new();
        let before = now_ms();
        f.monitor(Some(prompt)).await;
        f.delivered(prompt, "cloud_uncertain").await;
        f.until("a disconnect notice", Fixture::noticed).await;
        let t = f.thread();
        let m = t.cloud_monitor.clone().unwrap();
        let d = m.disconnect.clone().unwrap_or_else(|| panic!("{prompt}: no cause"));
        assert_eq!((d.cause, d.exit_code), (cause, exit_code), "{prompt}");
        assert!(d.at >= before && d.at <= now_ms(), "{prompt}");
        // The same turn, row and task that the monitor itself is bound to.
        assert_eq!(d.item, Some(f.user_item(prompt).id), "{prompt}");
        assert_eq!(d.task.as_deref(), Some("cloud-thread-1"), "{prompt}");
        assert!(d.turn.as_deref().is_some_and(|turn| uuid::Uuid::parse_str(turn).is_ok()), "{prompt}");
        if prompt != "d498-unbound" {
            assert_eq!(d.turn, m.receipt_turn, "{prompt}");
        }
        // Real progress is kept as it was seen, and never invented.
        assert_eq!(d.last_progress, m.last_activity, "{prompt}");
        assert_eq!(m.last_activity.is_some(), prompt == "d498-eof", "{prompt}");
        // The record keeps the first sign. The older timestamp still follows the last detach.
        assert!(m.transport_error.is_some_and(|at| at >= d.at && at <= now_ms()), "{prompt}");
        assert_eq!(m.state, "unknown", "{prompt}");
        assert_eq!(t.status, "working", "{prompt}");
        assert_eq!(t.cloud_status.as_ref().unwrap().connectivity, "unknown", "{prompt}");

        // Exposed in the serialized worker, the live event and the one notice.
        assert_eq!(json!(t)["cloud_monitor"]["disconnect"], json!(d), "{prompt}");
        assert!(f.events.lock().unwrap().iter().any(|(_, e)|
            e["kind"] == "cloud_monitor" && e["monitor"]["disconnect"] == json!(d)), "{prompt}");
        let notices = f.notices();
        assert_eq!(notices.len(), 1, "{prompt}");
        let (early, reason) = (timing(&d), details(&d));
        assert!(early.contains(" after Council started it to send a follow-up, "), "{prompt}: {early}");
        assert_eq!(notices[0].text, format!("No live cloud stream: {phrase}{early}.{reason} Task status unknown. Council cannot \
            passively reconnect or replay missed messages and logs. It goes by what the task pushes. Sending a message \
            starts a follow-up turn."), "{prompt}");
        assert_eq!(notices[0].data, Some(json!({"disconnect": d})), "{prompt}");
        assert!(!f.items().iter().any(|i| i.kind == "error"), "{prompt}");
        f.assert_redacted(prompt);
        f.stop().await;
        // Stopping the monitor afterwards is not another disconnect and does not erase this one.
        assert_eq!(f.thread().cloud_monitor.unwrap().disconnect, Some(d), "{prompt}");
        f.assert_redacted(prompt);
    }
}

#[tokio::test]
async fn user_stop_provider_failure_and_busy_record_no_disconnect() {
    // A user stop in the middle of a live turn.
    let f = Fixture::new();
    f.monitor(Some("d498-hold")).await;
    f.until("live", |f| f.thread().cloud_monitor.is_some_and(|m| m.state == "live" && m.last_activity.is_some())).await;
    f.stop().await;
    let t = f.thread();
    let m = t.cloud_monitor.unwrap();
    assert_eq!((t.status.as_str(), m.disconnect, m.transport_error), ("stopped", None, None));
    assert!(f.notices().is_empty());
    assert_eq!(f.user_item("d498-hold").status.as_deref(), Some("cloud_uncertain"));

    // A failure the provider itself reported.
    let f = Fixture::new();
    f.monitor(Some("d498-failed")).await;
    f.delivered("d498-failed", "cloud_failed").await;
    f.until("failed", |f| f.thread().status == "failed").await;
    let m = f.thread().cloud_monitor.unwrap();
    assert_eq!((m.state.as_str(), m.disconnect, m.transport_error), ("failed", None, None));
    assert!(f.notices().is_empty());
    f.assert_redacted("failed");
    f.stop().await;

    // An explicit busy rejection, also after its retries run out.
    let f = Fixture::new();
    f.monitor(Some("d498-busy")).await;
    f.delivered("d498-busy", "cloud_rejected").await;
    f.until("busy note", |f| f.items().iter().any(|i| i.text.contains("three retries"))).await;
    f.until("detached", |f| f.thread().cloud_monitor.is_some_and(|m| m.state == "unknown")).await;
    let m = f.thread().cloud_monitor.unwrap();
    assert!(m.last_busy.is_some());
    assert_eq!((m.disconnect, m.transport_error), (None, None));
    // Any notice of this detach keeps its old wording and carries no cause.
    assert!(f.notices().iter().all(|n| n.data.is_none() && n.text.starts_with("No live cloud stream. Task status unknown.")));
    assert!(!f.exposed().contains("\"disconnect\":"));
    f.stop().await;
}

/// A rejection is only sent again when all of it was read. An unreadable diagnostic beside it could
/// mean anything, and sending again could start a second turn.
#[tokio::test]
async fn a_busy_rejection_with_an_unreadable_diagnostic_is_never_sent_again() {
    let f = Fixture::new();
    f.monitor(Some("d498-busy-unreadable")).await;
    f.delivered("d498-busy-unreadable", "cloud_uncertain").await;
    f.assert_redacted("busy-unreadable");
    f.stop().await;
}

#[tokio::test]
async fn late_terminal_settles_the_turn_and_clears_the_cause() {
    let f = Fixture::new();
    f.monitor(Some("d498-late")).await;
    // While the outcome is unknown, the cause is stored and announced.
    f.until("stream error", Fixture::noticed).await;
    let lost = f.thread().cloud_monitor.unwrap().disconnect.unwrap();
    assert_eq!(lost.cause, Cause::StreamError);
    assert_eq!(lost.item, Some(f.user_item("d498-late").id));
    f.delivered("d498-late", "cloud_sent").await;
    f.until("idle", |f| f.thread().status == "idle").await;
    let t = f.thread();
    let m = t.cloud_monitor.clone().unwrap();
    assert_eq!((m.state.as_str(), m.disconnect.clone()), ("completed", None));
    assert!(json!(t)["cloud_monitor"].get("disconnect").is_none());
    // The time of the loss stays, as before this change.
    assert!(m.transport_error.is_some_and(|at| at >= lost.at));
    assert_eq!(f.items().iter().filter(|i| i.kind == "assistant").map(|i| i.text.as_str()).collect::<Vec<_>>(), ["Late answer"]);
    let notices = f.notices();
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].data, Some(json!({"disconnect": lost})));
    // The last monitor event a client receives carries no cause either.
    let events = f.events.lock().unwrap();
    let last = events.iter().rev().find(|(_, e)| e["kind"] == "cloud_monitor").unwrap();
    assert!(last.1["monitor"].get("disconnect").is_none());
    drop(events);
    f.assert_redacted("late");
    f.stop().await;
    assert_eq!(f.thread().cloud_monitor.unwrap().disconnect, None);
}

#[tokio::test]
async fn cause_survives_restart_and_busy_and_resets_only_on_a_new_turn() {
    let f = Fixture::new();
    f.monitor(Some("d498-eof")).await;
    f.delivered("d498-eof", "cloud_uncertain").await;
    f.until("first loss", Fixture::noticed).await;
    let first_row = f.user_item("d498-eof");
    let before = f.thread();
    let first = before.cloud_monitor.clone().unwrap().disconnect.unwrap();
    let progress = before.cloud_monitor.as_ref().unwrap().last_activity;
    assert_eq!((first.cause, first.last_progress), (Cause::EofWithoutTerminal, progress));
    assert!(progress.is_some());
    f.stop().await;

    // Restart: a new local monitor generation restores the snapshot and sends nothing.
    f.st.store.set_thread_status(&f.id, "working", None).unwrap();
    *f.st.interrupted.lock().unwrap() = f.st.store.mark_threads_interrupted().unwrap();
    f.monitor(None).await;
    f.until("restored", |f| f.thread().status == "working").await;
    let restored = f.thread();
    assert!(restored.generation > before.generation);
    let m = restored.cloud_monitor.clone().unwrap();
    assert_eq!(m.disconnect, Some(first.clone()));
    assert_eq!(m.last_activity, progress);
    assert!(m.transport_error.is_some_and(|at| at >= first.at));
    assert_eq!(restored.session_id.as_deref(), first.task.as_deref());
    assert_eq!(json!(restored)["cloud_monitor"]["disconnect"]["cause"], "eof_without_terminal");
    assert_eq!(f.notices().len(), 1, "a restart announces nothing new");

    // A second lost turn replaces the record. The older real progress stays.
    f.acknowledge(&first_row, "cloud_uncertain").await;
    send(f.st.clone(), f.sink.clone(), &f.id, "d498-exit", "Council").await.unwrap();
    f.delivered("d498-exit", "cloud_uncertain").await;
    f.until("second loss", |f| f.thread().cloud_monitor.is_some_and(|m|
        m.disconnect.is_some_and(|d| d.cause == Cause::LauncherExit && d.noticed))).await;
    let second_row = f.user_item("d498-exit");
    let m = f.thread().cloud_monitor.unwrap();
    let second = m.disconnect.clone().unwrap();
    assert_eq!((second.exit_code, second.item.as_ref(), second.last_progress), (Some(3), Some(&second_row.id), progress));
    assert!(second.turn.is_some() && second.turn != first.turn && second.at >= first.at);
    assert_eq!(m.last_activity, progress);
    assert_eq!(f.notices().len(), 2);

    // A busy rejection starts no new turn, even after the task's receipt (T505):
    // the lost one is still the one running.
    f.acknowledge(&second_row, "cloud_uncertain").await;
    send(f.st.clone(), f.sink.clone(), &f.id, "d498-busy-then-hold", "Council").await.unwrap();
    f.delivered("d498-busy-then-hold", "cloud_rejected").await;
    f.until("busy note", |f| f.items().iter().any(|i| i.text.contains("three retries"))).await;
    f.until("detached", |f| f.thread().cloud_monitor.is_some_and(|m| m.state == "unknown")).await;
    let m = f.thread().cloud_monitor.unwrap();
    assert!(m.last_busy.is_some());
    assert_eq!(m.disconnect, Some(second.clone()));
    assert_eq!(f.notices().len(), 2);

    // Only the next turn the task confirms resets it.
    std::fs::write(f.dir.path().join("ready"), "").unwrap();
    f.acknowledge(&f.user_item("d498-busy-then-hold"), "cloud_rejected").await;
    f.until("new turn", |f| f.thread().cloud_monitor.is_some_and(|m| m.state == "live")).await;
    let t = f.thread();
    let m = t.cloud_monitor.clone().unwrap();
    assert_eq!(m.disconnect, None);
    assert!(m.receipt_turn.is_some() && m.receipt_turn != second.turn);
    assert!(json!(t)["cloud_monitor"].get("disconnect").is_none());
    f.assert_redacted("restart");
    f.stop().await;
    assert_eq!(f.thread().cloud_monitor.unwrap().disconnect, None);
}

#[test]
fn first_sign_wins_with_its_own_time_and_an_unexplained_end_is_never_given_a_reason() {
    let when = |at, progress| When { at, last_progress: Some(progress) };
    let exit = |ok, code| End { eof: true, exit: Some((ok, code, when(90, 80))), at: 90, last_progress: Some(80), ..Default::default() };
    let clean = Tracker::default();
    let ended = |cause, exit_code| Lost { exit_code, ..Lost::new(cause, 90, Some(80)) };
    assert_eq!(clean.finish(exit(true, Some(0))), ended(Cause::EofWithoutTerminal, None));
    assert_eq!(clean.finish(End { exit: None, ..exit(true, None) }), ended(Cause::EofWithoutTerminal, None));
    assert_eq!(clean.finish(exit(false, Some(2))), ended(Cause::LauncherExit, Some(2)));
    assert_eq!(clean.finish(exit(false, None)), ended(Cause::LauncherExit, None));
    assert_eq!(clean.finish(End { stream_error: Some(when(90, 80)), ..exit(false, Some(1)) }), ended(Cause::StreamError, None));
    assert_eq!(clean.finish(End { unrecorded: true, stream_error: Some(when(90, 80)), ..exit(false, Some(1)) }), ended(Cause::OutcomeNotRecorded, None));

    // T530. Each part of the end is dated by its own observation.
    // Output closed at 90, the launcher was seen to exit at 130: the exit is not backdated.
    let late_exit = End { exit: Some((false, Some(3), when(130, 120))), ..exit(false, None) };
    assert_eq!(clean.finish(late_exit), Lost { exit_code: Some(3), ..Lost::new(Cause::LauncherExit, 130, Some(120)) });
    // The launcher was seen to exit at 60, a child held the output open until 90.
    let early_exit = End { exit: Some((false, Some(3), when(60, 50))), ..exit(false, None) };
    assert_eq!(clean.finish(early_exit), Lost { exit_code: Some(3), ..Lost::new(Cause::LauncherExit, 60, Some(50)) });
    // A clean exit is no cause: the closed output is, at its own time.
    assert_eq!(clean.finish(End { exit: Some((true, Some(0), when(130, 120))), ..exit(true, None) }), ended(Cause::EofWithoutTerminal, None));
    // A loss stated in the diagnostic at 30, before progress at 80 and the end at 90.
    let stated = End { stream_error: Some(When { at: 30, last_progress: None }), ..exit(false, Some(1)) };
    assert_eq!(clean.finish(stated), Lost::new(Cause::StreamError, 30, None));
    // Output trouble and a stated loss: the one seen first is the cause, in either order.
    let mut output = Tracker::default();
    output.note(Cause::MalformedStream, 50, Some(40));
    assert_eq!(output.finish(stated), Lost::new(Cause::StreamError, 30, None));
    assert_eq!(output.finish(End { stream_error: Some(when(70, 60)), ..exit(false, Some(1)) }), Lost::new(Cause::MalformedStream, 50, Some(40)));
    assert_eq!(output.finish(End { stream_error: Some(when(50, 40)), ..exit(false, Some(1)) }), Lost::new(Cause::MalformedStream, 50, Some(40)));
    assert_eq!(output.finish(End { unrecorded: true, ..late_exit }), Lost::new(Cause::MalformedStream, 50, Some(40)));
    assert_eq!(clean.finish(End::default()), Lost::new(Cause::AmbiguousStream, 0, None));

    // The first sign keeps its own time and the progress known then, whatever follows it.
    let mut seen = Tracker::default();
    seen.note(Cause::MalformedStream, 50, Some(40));
    seen.note(Cause::ReadFailure, 70, Some(60));
    let lost = seen.finish(End { unrecorded: true, said: Some("fixed"), ..exit(false, Some(1)) });
    assert_eq!(lost, Lost { said: Some("fixed"), ..Lost::new(Cause::MalformedStream, 50, Some(40)) });

    // One turn keeps its first record. Another turn replaces it. Progress is only copied.
    let mut m = CloudMonitor { last_activity: Some(65), activity: Some("Writing".into()), ..Default::default() };
    record(&mut m, lost, "turn-1", Some("item-1"), Some("task-1"));
    record(&mut m, ended(Cause::LauncherExit, Some(1)), "turn-1", None, None);
    let kept = m.disconnect.clone().unwrap();
    assert_eq!((kept.cause, kept.at, kept.last_progress, kept.exit_code), (Cause::MalformedStream, 50, Some(40), None));
    new_turn(&mut m, "turn-1");
    assert_eq!(m.disconnect, Some(kept.clone()));
    record(&mut m, ended(Cause::LauncherExit, Some(1)), "turn-2", None, Some("task-1"));
    let next = m.disconnect.clone().unwrap();
    assert_eq!((next.cause, next.at, next.last_progress, next.exit_code), (Cause::LauncherExit, 90, Some(80), Some(1)));
    assert_ne!(notice_ref(&kept), notice_ref(&next));
    assert_eq!(notice_ref(&kept), "disconnect-turn-1-50");
    new_turn(&mut m, "turn-3");
    assert_eq!(m.disconnect, None);
    assert_eq!((m.last_activity, m.activity.as_deref()), (Some(65), Some("Writing")));

    // Notices are fixed wording. An unknown cause from a newer build adds none.
    let unknown = CloudDisconnect::new(Cause::Unknown, 1, None, None, None, None, None);
    assert!(notice(Some(&unknown)).starts_with("No live cloud stream. Task status unknown."));
    assert_eq!(notice(Some(&unknown)), notice(None));
}

#[tokio::test]
async fn a_launch_without_a_task_id_stores_no_path_or_prompt_text() {
    // T505: the launcher's diagnostic named a private path and echoed the brief.
    // The brief has repeated spaces and words that read like a lost stream.
    let brief = "d498-nolaunch SENTINEL-BRIEF-FIRST  private   plan, reconnect when the stream ended\nSENTINEL-BRIEF-SECOND line  of the brief: transport error, timed out";
    let f = Fixture::with_task(false);
    f.start(Some(brief), true).await;
    f.until("failed", |f| f.thread().status == "failed").await;
    f.until("unregistered", |f| f.st.workers.try_lock().is_ok_and(|w| !w.contains_key(&f.id))).await;
    let t = f.thread();
    let error = "No cloud task ID received (the Codex launcher exited with code 2 before a result; Codex reported \
        a sign-in or permission problem). Verify the task in Codex before creating another worker.";
    assert_eq!(t.error.as_deref(), Some(error));
    assert_eq!(f.items().iter().filter(|i| i.kind == "error").map(|i| i.text.as_str()).collect::<Vec<_>>(), [error]);
    let d = t.cloud_monitor.clone().unwrap().disconnect.unwrap();
    assert_eq!((d.cause, d.exit_code, d.task, d.item, d.noticed), (Cause::LauncherExit, Some(2), None, None, true));
    assert_eq!(f.notices().len(), 1);
    let exposed = f.exposed();
    for leak in ["SENTINEL", "/home/fixture", "notes.txt", "fixture-home", "fixture\\\\dir", "private", "plan,", "failed to read", "timed out", "transport error"] {
        assert!(!exposed.contains(leak), "{leak} was recorded");
    }

    // A refused launch still quotes the stated limit, and nothing private around it.
    let brief = "d498-refused SENTINEL-BRIEF-FIRST  private   plan\nSENTINEL-BRIEF-SECOND line  of the brief";
    let f = Fixture::with_task(false);
    f.start(Some(brief), true).await;
    f.until("failed", |f| f.thread().status == "failed").await;
    f.until("unregistered", |f| f.st.workers.try_lock().is_ok_and(|w| !w.contains_key(&f.id))).await;
    let t = f.thread();
    let error = t.error.clone().unwrap();
    assert!(error.starts_with(crate::projects::cloud_capacity::REFUSED), "{error}");
    // Fixed words and the validated limit. The wait is the account's cooldown.
    let fixed = "Codex did not accept the cloud task: Codex reported a capacity or rate limit (limit 30). Nothing was created in Codex. New cloud tasks on this account wait ";
    assert!(error.strip_prefix(fixed).and_then(|rest| rest.strip_suffix(" min.")).is_some_and(|n| n.parse::<u32>().is_ok()), "{error}");
    // Nothing was created, so there is no stream to have lost.
    assert_eq!(t.cloud_monitor.and_then(|m| m.disconnect), None);
    assert!(f.notices().is_empty());
    let exposed = f.exposed();
    for leak in ["SENTINEL", "/home/fixture", "private", "of the brief", "too many", "sending", "[prompt]", "[path]"] {
        assert!(!exposed.contains(leak), "{leak} was recorded");
    }
}

#[test]
fn only_recognized_statements_at_the_start_of_a_line_are_read() {
    const SIGN_IN: Option<&str> = Some("Codex reported a sign-in or permission problem");
    const LIMIT: Option<&str> = Some("Codex reported a usage or rate limit");
    const NOTHING: (Option<&str>, bool, Option<u32>) = (None, false, None);
    let read = |stderr: &str, prompt: &str| {
        let d = Echo::new(prompt).diagnostic(stderr);
        (d.said(), d.stream_error(), match d.refusal() { Refusal::Reported(n) => n, Refusal::Unverified => None })
    };
    for (stderr, expected) in [
        // Approved forms: the statements this repository's fakes and Codex's known messages use.
        ("Error: app-server stream disconnected: Cloud stream ended. Reopen the conversation to reconnect.", (None, true, None)),
        ("Error: too many concurrent cloud tasks for this account (limit 30). token=fixture-secret", (LIMIT, false, Some(30))),
        ("Error: too many concurrent cloud tasks for this account (limit 30)", (LIMIT, false, Some(30))),
        ("Error: too many requests (limit 30) for this account", (LIMIT, false, Some(30))),
        ("too many requests (limit 9999).", (LIMIT, false, Some(9999))),
        ("Error: too many requests", (LIMIT, false, None)),
        ("ERROR: Rate limit exceeded, retry later", (LIMIT, false, None)),
        ("error: rate-limited", (LIMIT, false, None)),
        ("Usage limit reached. token=fixture-secret", (LIMIT, false, None)),
        ("stream disconnected: token=fixture-secret /home/fixture/x", (None, true, None)),
        ("transport error: fixture-secret", (None, true, None)),
        ("connection reset", (None, true, None)),
        ("Reconnecting... 2/5", (None, true, None)),
        ("Error: request timed out", (None, true, None)),
        ("error: unauthorized, log in again", (SIGN_IN, false, None)),
        ("error: unauthorized: cannot read /home/fixture/.codex/reconnect.json", (SIGN_IN, false, None)),
        ("  Error: permission denied\t", (SIGN_IN, false, None)),
        ("\n\nError: forbidden\n", (SIGN_IN, false, None)),
        // Whole recognized lines are read one after another, with any line break.
        ("Error: too many requests\nError: rate limit reached (limit 30)\nReconnecting", (LIMIT, true, Some(30))),
        ("Error: too many requests (limit 30)\r\nerror: stream disconnected.\r\n", (LIMIT, true, Some(30))),
        ("error: unauthorized\rError: stream ended", (SIGN_IN, true, None)),

        // A statement is read only at the start of its line. Free text is never searched.
        ("the stream disconnected", NOTHING),
        ("note: stream disconnected", NOTHING),
        ("warning: too many requests (limit 30)", NOTHING),
        ("failed: unauthorized", NOTHING),
        ("Error:  unauthorized", NOTHING),
        ("Error:unauthorized", NOTHING),
        ("error: cannot read /etc/unauthorized.d/login.conf (quota.json)", NOTHING),
        ("error: failed to read /home/fixture/x", NOTHING),
        ("the logic inside prevents a streamlined outcome", NOTHING),
        ("please reconnect", NOTHING),
        ("reconnect", NOTHING),
        ("", NOTHING),
        // The statement must end where its words end.
        ("unauthorizedx", NOTHING),
        ("unauthorized-private", NOTHING),
        ("unauthorized_token", NOTHING),
        ("unauthorized=1", NOTHING),
        ("unauthorized/x", NOTHING),
        ("stream  disconnected", NOTHING),
        ("stream\tdisconnected", NOTHING),
        ("stream\ndisconnected", NOTHING),
        // Sentence punctuation ends a statement only before a space or the end of the line (T526).
        ("reconnecting.json", NOTHING),
        ("reconnecting...json", NOTHING),
        ("Reconnecting.json: 2/5", NOTHING),
        ("unauthorized.txt", NOTHING),
        ("unauthorized:x", NOTHING),
        ("unauthorized,x", NOTHING),
        ("unauthorized;x", NOTHING),
        ("unauthorized.:x", NOTHING),
        ("stream disconnected.log", NOTHING),
        ("timed out.json was not found", NOTHING),
        ("too many requests.csv (limit 30)", NOTHING),
        ("Error: connection reset.d/private", NOTHING),
        ("Error: too many requests (limit 30).json", (LIMIT, false, None)),
        ("Error: too many requests (limit 30):x", (LIMIT, false, None)),
        // The launcher's own punctuation still does.
        ("reconnecting", (None, true, None)),
        ("reconnecting.", (None, true, None)),
        ("reconnecting...", (None, true, None)),
        ("Reconnecting... 2/5", (None, true, None)),
        ("reconnecting. json", (None, true, None)),
        ("unauthorized: x", (SIGN_IN, false, None)),
        ("unauthorized, x", (SIGN_IN, false, None)),
        ("unauthorized; x", (SIGN_IN, false, None)),
        ("unauthorized.\tx", (SIGN_IN, false, None)),
        ("unauthorized:", (SIGN_IN, false, None)),
        ("stream disconnected.", (None, true, None)),
        ("Error: too many requests (limit 30), x", (LIMIT, false, Some(30))),
        ("Error: too many requests (limit 30).", (LIMIT, false, Some(30))),
        ("Error: too many requests (limit 30): x", (LIMIT, false, Some(30))),
        // Unfamiliar delimiters and Unicode punctuation directly after it: unknown.
        ("unauthorized\u{2003}token", NOTHING),
        ("unauthorized\u{a0}token", NOTHING),
        ("unauthorized\u{3000}", NOTHING),
        ("unauthorized\u{ff1a} x", NOTHING),
        ("unauthorized\u{2014}x", NOTHING),
        ("unauthorized\u{201c}x\u{201d}", NOTHING),
        ("unauthorized\u{2026}", NOTHING),
        ("stream disconnected\u{2028}x", NOTHING),
        ("\u{201c}unauthorized\u{201d}", NOTHING),
        ("\u{feff}unauthorized", NOTHING),
        ("\u{2003}unauthorized", NOTHING),
        ("un\u{200b}authorized", NOTHING),
        ("unauthorized|x", NOTHING),
        ("unauthorized>x", NOTHING),
        ("unauthorized!", NOTHING),

        // Nothing after a statement is read. No suffix adds a cause or a number, however it is written (T520, T522, T524).
        ("Error: too many requests \u{201c}private (limit 7341) value\u{201d}", (LIMIT, false, None)),
        ("Error: too many requests \u{2018}private (limit 7341) value\u{2019}", (LIMIT, false, None)),
        ("Error: too many requests \u{ab}private (limit 7341) value\u{bb}", (LIMIT, false, None)),
        ("Error: too many requests \u{300c}private (limit 7341) value\u{300d}", (LIMIT, false, None)),
        ("Error: too many requests \u{201e}private (limit 7341) value\u{201c}", (LIMIT, false, None)),
        ("Error: too many requests \u{ff02}private (limit 7341) value\u{ff02}", (LIMIT, false, None)),
        ("Error: too many requests token=\"private (limit 7341) value\"", (LIMIT, false, None)),
        ("Error: too many requests token='private (limit 7341) value'", (LIMIT, false, None)),
        ("Error: too many requests token=`private (limit 7341) value`", (LIMIT, false, None)),
        ("Error: too many requests <private (limit 7341) value>", (LIMIT, false, None)),
        ("Error: too many requests {private (limit 7341) value}", (LIMIT, false, None)),
        ("Error: too many requests | private (limit 7341) value", (LIMIT, false, None)),
        ("Error: too many requests private (limit 7341) value", (LIMIT, false, None)),
        ("Error: too many requests, limit 7341", (LIMIT, false, None)),
        ("Error: too many requests limit 7341", (LIMIT, false, None)),
        ("Error: too many requests: (limit 7341)", (LIMIT, false, None)),
        ("Error: too many requests  (limit 7341)", (LIMIT, false, None)),
        ("Error: too many requests\u{2003}(limit 7341)", NOTHING),
        ("Error: too many requests\u{a0}(limit 7341)", NOTHING),
        ("Error: too many requests, token limit-7341-private limit=7341 limit:7341", (LIMIT, false, None)),
        ("Error: too many requests (limit 30) \u{201c}private (limit 7341) reconnect\u{201d}", (LIMIT, false, Some(30))),
        ("Error: too many requests (limit 30) (limit 7341)", (LIMIT, false, Some(30))),
        ("error: unauthorized \u{201c}reconnect\u{201d}", (SIGN_IN, false, None)),
        ("error: unauthorized path=\u{201c}/private/reconnect reconnect file\u{201d}", (SIGN_IN, false, None)),
        ("error: unauthorized path=\"/private/reconnect reconnect file\"", (SIGN_IN, false, None)),
        ("error: unauthorized: stream disconnected, reconnecting, timed out", (SIGN_IN, false, None)),
        ("error: unauthorized reconnect.json reconnect_state mode=reconnect C:\\reconnect ~/reconnect", (SIGN_IN, false, None)),
        ("error: path=\"/private/reconnect reconnect file\" unauthorized", NOTHING),
        // A limit only in the one exact shape, directly after the statement.
        ("Error: too many requests (limit 30000)", (LIMIT, false, None)),
        ("Error: too many requests (limit 0)", (LIMIT, false, None)),
        ("Error: too many requests (limit 030)", (LIMIT, false, None)),
        ("Error: too many requests (limit 3x)", (LIMIT, false, None)),
        ("Error: too many requests (limit 3.5)", (LIMIT, false, None)),
        ("Error: too many requests (limit -3)", (LIMIT, false, None)),
        ("Error: too many requests (limit  30)", (LIMIT, false, None)),
        ("Error: too many requests (limit 30 )", (LIMIT, false, None)),
        ("Error: too many requests (limit 30", (LIMIT, false, None)),
        ("Error: too many requests (limit 30)x", (LIMIT, false, None)),
        ("Error: too many requests (limit 30)\u{2003}x", (LIMIT, false, None)),
        ("Error: too many requests (limit \u{663}\u{660})", (LIMIT, false, None)),
        ("Error: too many requests (limit \u{ff13}\u{ff10})", (LIMIT, false, None)),
        ("Error: too many requests (LIMIT 30)", (LIMIT, false, Some(30))),
        // Only a capacity statement can give one.
        ("error: unauthorized (limit 30)", (SIGN_IN, false, None)),
        ("stream disconnected (limit 30)", (None, true, None)),

        // The first line that is not one whole statement is the last one looked at: what follows a
        // statement may be a value running on over further lines, in any quoting (T522).
        ("Error: too many requests token=\"private\nError: too many requests (limit 7341)\nend\"", (LIMIT, false, None)),
        ("Error: too many requests token=\"private\r\nError: too many requests (limit 7341)\r\nend\"", (LIMIT, false, None)),
        ("Error: too many requests \u{201c}private\nError: too many requests (limit 7341)\nreconnecting\u{201d}", (LIMIT, false, None)),
        ("Error: too many requests token=\"a \\\" b\nError: too many requests (limit 7341)\n\\\" c\"", (LIMIT, false, None)),
        ("Error: too many requests token=\"never closed\nError: too many requests (limit 7341)\nreconnecting", (LIMIT, false, None)),
        ("Error: too many requests id=private\nError: too many requests (limit 7341)\nreconnecting", (LIMIT, false, None)),
        ("Error: too many requests private\nError: too many requests (limit 7341)", (LIMIT, false, None)),
        ("error: unauthorized note='first\nreconnecting\nstream ended'\ntimed out", (SIGN_IN, false, None)),
        ("error: unauthorized\u{2003}token=\"private\nreconnecting\"", NOTHING),
        ("note: \u{201c}private\nError: stream disconnected\nError: too many requests (limit 7341)\u{201d}", NOTHING),
        ("warning: slow\nError: stream disconnected", NOTHING),
        ("Error: too many requests (limit 30)\nnote: token=\"private\nError: too many requests (limit 7341)\"\nreconnecting", (LIMIT, false, Some(30))),
    ] {
        assert_eq!(read(stderr, "Build the thing"), expected, "{stderr:?}");
    }

    // T526. An echo is the prompt coming back, not a statement that shares words with it.
    let prompt = "Check the stream handling and why we reconnect so often; unauthenticated users were timing out twice.\n\
        Limit the rate, requests and streams. The app-server disconnected twice (limit 77).";
    for (stderr, expected) in [
        ("Error: stream disconnected", (None, true, None)),
        ("Error: app-server stream disconnected: Cloud stream ended. Reopen the conversation to reconnect.", (None, true, None)),
        ("Error: stream ended", (None, true, None)),
        ("Reconnecting... 2/5", (None, true, None)),
        ("Error: connection reset", (None, true, None)),
        ("Error: request timed out", (None, true, None)),
        ("Error: too many requests (limit 30)", (LIMIT, false, Some(30))),
        ("Error: too many requests (limit 77)", (LIMIT, false, Some(77))),
        ("Error: rate limit exceeded", (LIMIT, false, None)),
        ("error: unauthorized: cannot read /home/fixture/x", (SIGN_IN, false, None)),
        ("error: unauthorized, log in again", (SIGN_IN, false, None)),
        ("Error: timed out waiting for the server", (None, true, None)),
    ] {
        assert_eq!(read(stderr, prompt), expected, "{stderr:?}");
    }
    // The prompt itself, at the start of a line: whole, one line of several, cut short, or with the launcher resuming after it.
    let prompt = "Reconnecting to the app\n\nError: stream disconnected\nunauthorized, then too many requests (limit 77)\nfix it when timed out";
    for stderr in [
        "Reconnecting to the app",
        "Reconnecting to the",
        "Reconnecting",
        "RECONNECTING  to   the APP",
        "Error: stream disconnected",
        "error: Error: stream disconnected",
        "stream disconnected",
        "stream disconnected is not a valid argument",
        "unauthorized, then too many requests (limit 77)",
        "unauthorized, then too",
        "unauthorized, then too many requests (limit 77) and more",
        "too many requests (limit 77)",
        "Error: too many requests (limit 77) fix it",
        "timed out",
        "timed out is not a valid argument",
        "Reconnecting to the app\n\nError: stream disconnected\nunauthorized, then too many requests (limit 77)",
        "Error: stream disconnected\nError: forbidden",
    ] {
        assert_eq!(read(stderr, prompt), NOTHING, "{stderr:?}");
    }
    // A statement the prompt holds may be an echo cut at a word and followed by the launcher's
    // own words (T530). Nothing tells that apart from the launcher's statement, so it is unknown.
    for stderr in ["Reconnecting... 2/5", "unauthorized: cannot read the file", "Error: too many requests (limit 30)",
        "unauthorized, then log in again", "Reconnecting to the server"] {
        assert_eq!(read(stderr, prompt), NOTHING, "{stderr:?}");
    }
    // Statements the prompt does not hold are the launcher's own.
    assert_eq!(read("error: forbidden. Prompt was: Reconnecting to the app", prompt), (SIGN_IN, false, None));
    assert_eq!(read("Error: rate limit exceeded (limit 30)", prompt), (LIMIT, false, Some(30)));
    assert_eq!(read("Error: connection reset", prompt), (None, true, None));
    assert_eq!(read("Error: timed out waiting for the server", prompt), NOTHING);
    // A different whole word in the prompt is not the statement.
    assert_eq!(read("unauthorized", "the deauthorized user is reconnecting"), (SIGN_IN, false, None));
    assert_eq!(read("stream ended", "streams ended"), (None, true, None));
    assert_eq!(read("stream ended: retrying", "the stream was ended"), (None, true, None));
    assert_eq!(read("stream ended: retrying", "ended the stream"), (None, true, None));

    // T530. An echo cut inside a word, at either end, at every byte of the prompt.
    for prompt in [
        "note that too many requests (limit 7341) valuable items were sent and the downstream disconnected yesterday",
        "Error: too many requests (limit 7341)\nError: app-server stream disconnected\nreconnecting soon",
        "we timed outside the window; rate limit exceeded (limit 7341)x; unauthorized-users forbidden",
        "the stream ended\ttoo many requests (limit 7341), connection resets, misstream disconnected",
        // T533: one word cut at both ends.
        "isReconnectingNow or xforbiddeny, an_unauthorizedly_named flag and nonreconnectingness",
    ] {
        let at: Vec<usize> = prompt.char_indices().map(|(i, _)| i).chain([prompt.len()]).collect();
        for (n, &from) in at.iter().enumerate() {
            for &to in &at[n..] {
                let piece = &prompt[from..to];
                for line in [piece.to_string(), format!("{piece}..."), format!("{piece}\u{2026} [truncated]"), format!("{piece} is not a valid argument")] {
                    assert_eq!(read(&line, prompt), NOTHING, "{line:?} of {prompt:?}");
                }
            }
        }
    }
    for (stderr, prompt) in [("Reconnecting", "isReconnectingNow"), ("Reconnecting... 2/5", "isReconnectingNow"),
        ("error: forbidden", "xforbiddeny"), ("unauthorized: no", "preunauthorizedly"), ("Reconnecting", "Reconnecting")] {
        assert_eq!(read(stderr, prompt), NOTHING, "{stderr:?} of {prompt:?}");
    }
    // A prompt word that does not hold the whole statement word suppresses nothing.
    assert_eq!(read("Reconnecting... 2/5", "isReconnectNow, reconnect, reconnected, connecting"), (None, true, None));
    assert_eq!(read("error: forbidden", "forbid, forbidding, bidden"), (SIGN_IN, false, None));
    assert_eq!(read("error: unauthorized, log in again", "authorized or unauthorize"), (SIGN_IN, false, None));
    // Only a one-word statement is looked for inside one word.
    assert_eq!(read("stream ended", "xstream endedy"), NOTHING);
    assert_eq!(read("stream ended", "mainstreamy ended"), (None, true, None));
    // The launcher's own statements beside those prompts still count.
    let prompt = "note that too many requests (limit 7341) valuable items were sent and the downstream disconnected yesterday";
    assert_eq!(read("Error: too many concurrent cloud tasks for this account (limit 30)", prompt), (LIMIT, false, Some(30)));
    assert_eq!(read("Error: rate limit exceeded (limit 7341)", prompt), (LIMIT, false, Some(7341)), "its own statement and number");
    assert_eq!(read("Error: app-server stream disconnected", prompt), (None, true, None));
    assert_eq!(read("Error: connection reset", prompt), (None, true, None));
    assert_eq!(read("Reconnecting... 1/5", prompt), (None, true, None));
    assert_eq!(read("error: unauthorized, log in again", prompt), (SIGN_IN, false, None));
    assert_eq!(read("stream ended", "stream\nended"), NOTHING, "an echo may be reflowed");
    assert_eq!(read("stream ended", ""), (None, true, None));

    // The vocabulary is ordered so that a longer statement is never cut short by its own beginning.
    for (i, (longer, _)) in STATEMENTS.iter().enumerate() {
        for (shorter, _) in &STATEMENTS[..i] {
            assert!(!longer.starts_with(shorter) || longer == shorter, "{shorter:?} hides {longer:?}");
        }
        assert_eq!(*longer, longer.to_ascii_lowercase());
        assert!(Statement::read(longer).is_some_and(|s| s.whole && s.words == *longer), "{longer}");
    }

    let lost = Lost { exit_code: Some(1), said: Echo::new("").diagnostic("unauthorized SENTINEL /home/fixture").said(), ..Lost::new(Cause::LauncherExit, 1, None) };
    assert_eq!(no_task_id(lost), "No cloud task ID received (the Codex launcher exited with code 1 before a result; \
        Codex reported a sign-in or permission problem). Verify the task in Codex before creating another worker.");
    assert_eq!(no_task_id(Lost::new(Cause::Unknown, 1, None)), "No cloud task ID received. Verify the task in Codex before creating another worker.");
    assert_eq!(refused(Refusal::Reported(None), 2), "Codex did not accept the cloud task: Codex reported a capacity or rate limit. \
        Nothing was created in Codex. New cloud tasks on this account wait 2 min.");
    assert_eq!(refused(Refusal::Unverified, 2), "Codex did not accept the cloud task: the launcher ended without creating one, \
        and Council did not recognize its reason. Nothing was created in Codex. New cloud tasks on this account wait 2 min.");
    for refusal in [Refusal::Reported(Some(30)), Refusal::Reported(None), Refusal::Unverified] {
        assert!(crate::projects::cloud_capacity::never_created(Some(&refused(refusal, 1))), "the queue sends it again");
    }
    assert_eq!(Refusal::Reported(Some(30)).log(7), "council: Codex refused a cloud task for thread 7 (capacity or rate limit)");
    assert_eq!(Refusal::Unverified.log(7), "council: no cloud task was created for thread 7 (reason not recognized)");
    // A limit is claimed only for a recognized capacity statement and nothing that contradicts it.
    let refusal = |stderr: &str, prompt: &str| Echo::new(prompt).diagnostic(stderr).refusal();
    for (stderr, prompt, expected) in [
        ("Error: too many requests (limit 30)", "", Refusal::Reported(Some(30))),
        ("Error: too many requests", "", Refusal::Reported(None)),
        ("Error: rate limit exceeded, retry later", "explain rate limits", Refusal::Reported(None)),
        ("error: invalid argument: explain rate limits", "explain rate limits", Refusal::Unverified),
        ("error: invalid argument: too many requests (limit 30)", "", Refusal::Unverified),
        ("explain rate limits", "explain rate limits", Refusal::Unverified),
        ("rate limit exceeded", "is the rate limit exceeded", Refusal::Unverified),
        ("error: unknown option --rate-limited", "", Refusal::Unverified),
        ("HTTP 429", "", Refusal::Unverified),
        ("", "", Refusal::Unverified),
        ("Error: forbidden\nnote: too many requests", "", Refusal::Unverified),
    ] {
        assert_eq!(refusal(stderr, prompt), expected, "{stderr:?}");
    }
}

#[tokio::test]
async fn an_echoed_prompt_never_decides_the_cause() {
    // The review's case: "reconnect" in the prompt turned a sign-in failure into stream_error.
    for (prompt, cause, exit_code) in [
        ("d498-signin then reconnect  if the stream ended or timed out", Cause::LauncherExit, Some(1)),
        ("d498-signin plain", Cause::LauncherExit, Some(1)),
        // The stream's own error event still ends the turn as before, but is not called a stream error.
        ("d498-echo-error then reconnect", Cause::AmbiguousStream, None),
    ] {
        let f = Fixture::new();
        f.monitor(Some(prompt)).await;
        f.delivered(prompt, "cloud_uncertain").await;
        f.until("noticed", Fixture::noticed).await;
        let d = f.thread().cloud_monitor.unwrap().disconnect.unwrap();
        assert_eq!((d.cause, d.exit_code), (cause, exit_code), "{prompt}");
        assert_eq!(f.notices().len(), 1, "{prompt}");
        assert!(!f.notices()[0].text.contains("stream was lost"), "{prompt}");
        f.stop().await;
    }
}

#[tokio::test]
async fn a_cause_is_timed_when_it_is_first_seen_not_when_the_stream_ends() {
    let f = Fixture::new();
    f.monitor(Some("d498-malformed-progress")).await;
    f.delivered("d498-malformed-progress", "cloud_uncertain").await;
    f.until("noticed", Fixture::noticed).await;
    let m = f.thread().cloud_monitor.unwrap();
    let d = m.disconnect.clone().unwrap();
    let progress = m.last_activity.unwrap();
    assert_eq!(d.cause, Cause::MalformedStream);
    // The unreadable line came 0.4 s before the progress and the end of the stream.
    assert!(d.at + 300 <= progress, "cause at {} after progress at {progress}", d.at);
    assert!(m.transport_error.unwrap() >= progress);
    assert_eq!(d.last_progress, None, "progress after the cause is not what was known at it");
    f.stop().await;
}

#[tokio::test]
async fn one_notice_per_disconnect_episode_also_across_turns_and_restarts() {
    let causes = |f: &Fixture| f.notices().iter().map(|n| n.data.as_ref().unwrap()["disconnect"]["cause"].clone()).collect::<Vec<_>>();
    // T505, duplicate: one turn reports the loss, shows more progress, then ends. One episode.
    let f = Fixture::new();
    f.monitor(Some("d498-flap")).await;
    f.delivered("d498-flap", "cloud_uncertain").await;
    f.until("first notice", Fixture::noticed).await;
    assert_eq!(causes(&f), ["stream_error"]);
    let first = f.thread().cloud_monitor.unwrap().disconnect.unwrap();
    assert_eq!(f.notices()[0].data, Some(json!({"disconnect": first})));

    // T505, missing: the next turn is lost before the task confirms it, while the
    // monitor never counted as connected again. A new episode, so a new notice.
    f.acknowledge(&f.user_item("d498-flap"), "cloud_uncertain").await;
    send(f.st.clone(), f.sink.clone(), &f.id, "d498-unbound", "Council").await.unwrap();
    f.delivered("d498-unbound", "cloud_uncertain").await;
    f.until("second notice", |f| f.thread().cloud_monitor.is_some_and(|m|
        m.disconnect.is_some_and(|d| d.noticed && d.turn != first.turn))).await;
    assert_eq!(causes(&f), ["stream_error", "ambiguous_stream"]);
    let second = f.thread().cloud_monitor.unwrap().disconnect.unwrap();
    assert_eq!(f.notices()[1].data, Some(json!({"disconnect": second})));

    // A restart repeats nothing.
    for _ in 0..2 {
        f.stop().await;
        f.monitor(None).await;
        f.until("restored", |f| f.thread().status == "working").await;
        assert_eq!(f.thread().cloud_monitor.unwrap().disconnect, Some(second.clone()));
    }
    f.stop().await;
    assert_eq!(causes(&f), ["stream_error", "ambiguous_stream"]);

    assert_eq!(f.thread().cloud_monitor.unwrap().disconnect, Some(second));
    f.assert_redacted("notices");
}

#[tokio::test]
async fn failed_notice_writes_leave_exactly_one_notice_after_restart() {
    let unmark = |f: &Fixture| {
        let mut m = f.thread().cloud_monitor.unwrap();
        m.disconnect.as_mut().unwrap().noticed = false;
        f.st.store.save_cloud_monitor(&f.id, f.thread().generation, &m).unwrap();
    };
    let stored_mark = |f: &Fixture| f.thread().cloud_monitor.unwrap().disconnect.unwrap().noticed;
    async fn restart(f: &Fixture) {
        f.stop().await;
        f.monitor(None).await;
        f.until("restored", |f| f.thread().status == "working").await;
    }

    // 1. The notice cannot be inserted. Nothing is marked, monitoring goes on, and it is written later.
    let f = Fixture::new();
    f.st.store.conn().execute_batch("CREATE TRIGGER t498_no_notice BEFORE INSERT ON thread_items
        WHEN NEW.ref LIKE 'disconnect-%' BEGIN SELECT RAISE(ABORT, 'simulated write failure'); END;").unwrap();
    f.monitor(Some("d498-eof")).await;
    f.delivered("d498-eof", "cloud_uncertain").await;
    f.until("recorded", |f| f.thread().cloud_monitor.is_some_and(|m| m.disconnect.is_some())).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(f.notices().is_empty() && !stored_mark(&f));
    assert!(is_running(&f.st, &f.id).await && f.thread().status == "working", "a failed notice does not fail the worker");
    restart(&f).await;
    assert!(f.notices().is_empty() && !stored_mark(&f), "still failing: still unmarked");
    f.st.store.conn().execute_batch("DROP TRIGGER t498_no_notice").unwrap();
    for _ in 0..2 {
        restart(&f).await;
        f.until("noticed", Fixture::noticed).await;
        assert_eq!(f.notices().len(), 1);
    }
    f.stop().await;

    // 2. The notice is inserted but its mark cannot be stored. The notice itself prevents a second one.
    let f = Fixture::new();
    f.st.store.conn().execute_batch("CREATE TRIGGER t498_no_mark BEFORE UPDATE OF cloud_monitor ON threads
        WHEN json_extract(NEW.cloud_monitor, '$.disconnect.noticed') = 1
        BEGIN SELECT RAISE(ABORT, 'simulated write failure'); END;").unwrap();
    f.monitor(Some("d498-eof")).await;
    f.delivered("d498-eof", "cloud_uncertain").await;
    f.until("notice", |f| f.notices().len() == 1).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!stored_mark(&f));
    assert!(is_running(&f.st, &f.id).await && f.thread().status == "working", "a failed mark does not fail the worker");
    restart(&f).await;
    assert!(!stored_mark(&f) && f.notices().len() == 1, "still failing: found, not written again");
    f.st.store.conn().execute_batch("DROP TRIGGER t498_no_mark").unwrap();
    for _ in 0..2 {
        restart(&f).await;
        f.until("marked", Fixture::noticed).await;
        assert_eq!(f.notices().len(), 1);
    }

    // 3. Either half lost on its own, as after a close between the two writes.
    restart(&f).await;
    f.stop().await;
    unmark(&f);
    restart(&f).await;
    f.until("marked again", Fixture::noticed).await;
    assert_eq!(f.notices().len(), 1, "the mark was lost, the notice was not");
    f.stop().await;
    unmark(&f);
    f.st.store.conn().execute("DELETE FROM thread_items WHERE thread_id=?1 AND ref LIKE 'disconnect-%'", [&f.id]).unwrap();
    for _ in 0..2 {
        f.monitor(None).await;
        f.until("written again", |f| f.thread().status == "working" && f.noticed()).await;
        f.stop().await;
        assert_eq!(f.notices().len(), 1, "the notice was lost, so it is written once");
    }
    let record = f.thread().cloud_monitor.unwrap().disconnect.unwrap();
    assert_eq!(f.notices()[0].data, Some(json!({"disconnect": record})));
    assert_eq!(f.notices()[0].ref_, Some(notice_ref(&record)));
}

#[tokio::test]
async fn a_file_name_or_token_in_the_diagnostic_decides_neither_cause_nor_limit() {
    // T518: settings.json or reconnect.json, the same unauthorized launch.
    for name in ["settings", "reconnect"] {
        let prompt = format!("d498-authfile-{name}");
        let f = Fixture::new();
        f.monitor(Some(&prompt)).await;
        f.delivered(&prompt, "cloud_uncertain").await;
        f.until("noticed", Fixture::noticed).await;
        let d = f.thread().cloud_monitor.unwrap().disconnect.unwrap();
        assert_eq!((d.cause, d.exit_code), (Cause::LauncherExit, Some(1)), "{name}");
        assert_eq!(f.notices()[0].text, notice(Some(&d)));
        assert!(f.notices()[0].text.contains("launcher exited with code 1"), "{name}");
        f.stop().await;
    }
    // The same for the first turn of a new task.
    for name in ["settings", "reconnect"] {
        let f = Fixture::with_task(false);
        f.start(Some(&format!("d498-authfile-{name}")), true).await;
        f.until("noticed", Fixture::noticed).await;
        assert_eq!(f.thread().cloud_monitor.unwrap().disconnect.unwrap().cause, Cause::LauncherExit, "{name}");
        f.stop().await;
    }

    // T518: limit-7341-private is a token, not a stated limit. The refusal stays, the number goes.
    let f = Fixture::with_task(false);
    f.start(Some("d498-limit-token"), true).await;
    f.until("failed", |f| f.thread().status == "failed").await;
    f.until("unregistered", |f| f.st.workers.try_lock().is_ok_and(|w| !w.contains_key(&f.id))).await;
    let error = f.thread().error.unwrap();
    let fixed = "Codex did not accept the cloud task: Codex reported a capacity or rate limit. Nothing was created in Codex. New cloud tasks on this account wait ";
    assert!(error.starts_with(fixed), "{error}");
    assert!(!f.exposed_text().contains("7341"), "{error}");
}

#[tokio::test]
async fn a_loss_before_the_receipt_learns_the_task_the_same_turn_then_pins() {
    // T518: follow-up turns already know their task. A new task does not, until its receipt.
    for prompt in ["d498-early-loss", "d498-early-loss-then-end"] {
        let f = Fixture::with_task(false);
        f.start(Some(prompt), true).await;
        f.until("loss before the receipt", |f| f.thread().cloud_monitor.is_some_and(|m| m.disconnect.is_some_and(|d| d.noticed))).await;
        let early = f.thread().cloud_monitor.unwrap().disconnect.unwrap();
        assert_eq!((early.cause, early.task.clone()), (Cause::StreamError, None), "{prompt}");
        assert_eq!(f.thread().session_id, None, "{prompt}");
        f.until("task bound", |f| f.thread().cloud_monitor.is_some_and(|m| m.disconnect.is_some_and(|d| d.task.is_some()))).await;
        let t = f.thread();
        let bound = t.cloud_monitor.clone().unwrap().disconnect.unwrap();
        assert_eq!(t.session_id.as_deref(), Some("cloud-thread-1"), "{prompt}");
        // Only the task changed: the same cause, first time, turn and notice.
        assert_eq!(bound, crate::store::CloudDisconnect { task: t.session_id.clone(), ..early.clone() }, "{prompt}");
        if prompt.ends_with("-then-end") {
            f.until("stream ended", |f| f.thread().cloud_monitor.is_some_and(|m| m.state == "unknown" && m.receipt_turn.is_some())).await;
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        // It survives a stop and a restart of the monitor, with still one notice.
        for _ in 0..2 {
            f.stop().await;
            assert_eq!(f.thread().cloud_monitor.unwrap().disconnect, Some(bound.clone()), "{prompt}");
            f.monitor(None).await;
            f.until("restored", |f| f.thread().status == "working").await;
        }
        assert_eq!(json!(f.thread())["cloud_monitor"]["disconnect"]["task"], "cloud-thread-1", "{prompt}");
        assert_eq!(f.notices().len(), 1, "{prompt}");
        assert_eq!(f.notices()[0].ref_, Some(notice_ref(&bound)), "{prompt}");
        f.assert_redacted(prompt);
        f.stop().await;
    }
}

#[test]
fn only_a_same_turn_record_without_a_task_is_bound() {
    let lost = Lost::new(Cause::StreamError, 50, Some(40));
    let mut m = CloudMonitor::default();
    assert!(!bind_task(&mut m, "turn-1", "task-1"), "nothing to bind");
    record(&mut m, lost, "turn-1", Some("item-1"), None);
    m.disconnect.as_mut().unwrap().noticed = true;
    let first = m.disconnect.clone().unwrap();
    // Another turn, or a malformed ID, proves nothing.
    assert!(!bind_task(&mut m, "turn-2", "task-2"));
    assert!(!bind_task(&mut m, "turn-1", "../task"));
    assert!(!bind_task(&mut m, "turn-1", ""));
    assert_eq!(m.disconnect, Some(first.clone()));
    assert!(bind_task(&mut m, "turn-1", "task-1"));
    let bound = m.disconnect.clone().unwrap();
    assert_eq!(bound, CloudDisconnect { task: Some("task-1".into()), ..first });
    assert_eq!(notice_ref(&bound), "disconnect-turn-1-50");
    // A named task is never replaced, also not through a later detach of the same turn.
    assert!(!bind_task(&mut m, "turn-1", "task-9"));
    record(&mut m, Lost::new(Cause::LauncherExit, 90, None), "turn-1", None, Some("task-9"));
    assert_eq!(m.disconnect, Some(bound));
    // A later detach of the same turn binds as well, and changes nothing else.
    let mut m = CloudMonitor::default();
    record(&mut m, lost, "turn-1", None, None);
    record(&mut m, Lost::new(Cause::LauncherExit, 90, None), "turn-1", None, Some("task-1"));
    let d = m.disconnect.unwrap();
    assert_eq!((d.cause, d.at, d.task.as_deref()), (Cause::StreamError, 50, Some("task-1")));
}

#[tokio::test]
async fn quoted_values_decide_neither_cause_nor_limit() {
    // T520: path="/private/reconnect reconnect file" on an unauthorized launch.
    let f = Fixture::new();
    f.monitor(Some("d498-quoted-path")).await;
    f.delivered("d498-quoted-path", "cloud_uncertain").await;
    f.until("noticed", Fixture::noticed).await;
    let d = f.thread().cloud_monitor.unwrap().disconnect.unwrap();
    assert_eq!((d.cause, d.exit_code), (Cause::LauncherExit, Some(1)));
    assert!(f.notices()[0].text.contains("launcher exited with code 1"));
    assert!(!f.exposed().contains("/private"));
    f.stop().await;
    // Positive control: the launcher's own unquoted statement is still read.
    let f = Fixture::new();
    f.monitor(Some("d498-lost-stderr")).await;
    f.delivered("d498-lost-stderr", "cloud_uncertain").await;
    f.until("noticed", Fixture::noticed).await;
    assert_eq!(f.thread().cloud_monitor.unwrap().disconnect.unwrap().cause, Cause::StreamError);
    f.stop().await;

    // T520: too many requests token="private (limit 7341) value". Refused, with no number.
    let refusal = |f: &Fixture| f.thread().error.unwrap();
    for (prompt, limit) in [("d498-quoted-limit", ""), ("d498-plain-cap", " (limit 30)")] {
        let f = Fixture::with_task(false);
        f.start(Some(prompt), true).await;
        f.until("failed", |f| f.thread().status == "failed").await;
        f.until("unregistered", |f| f.st.workers.try_lock().is_ok_and(|w| !w.contains_key(&f.id))).await;
        let fixed = format!("Codex did not accept the cloud task: Codex reported a capacity or rate limit{limit}. Nothing was created in Codex. New cloud tasks on this account wait ");
        assert!(refusal(&f).starts_with(&fixed), "{prompt}: {}", refusal(&f));
        // Neither the stored error, an item, a notice nor an event holds a private number or word.
        let exposed = f.exposed_text();
        for leak in ["7341", "7342", "7343", "private", "token"] {
            assert!(!exposed.contains(leak), "{prompt}: {leak} was recorded");
        }
        assert!(f.notices().is_empty(), "{prompt}");
    }
}

#[tokio::test]
async fn private_text_in_a_multiline_value_never_changes_cause_or_limit() {
    // T522. `{P}` is private text inside a value. Whatever it holds, the stored result is the same.
    fn payload(f: &Fixture, template: &str, private: &str) {
        std::fs::write(f.dir.path().join("stderr-payload"), template.replace("{P}", private)).unwrap();
    }
    const PRIVATE: [&str; 6] = ["alpha beta", "reconnect", "stream ended", "Reconnecting... connection reset",
        "error: transport error, timed out", "Error: app-server stream disconnected"];
    // A follow-up turn that fails to sign in. (template, stored cause)
    for (name, template, cause) in [
        ("lf", "error: unauthorized token=\"first\n{P}\nlast\"\n", Cause::LauncherExit),
        ("crlf", "error: unauthorized token=\"first\r\n{P}\r\nlast\"\r\n", Cause::LauncherExit),
        ("escaped", "error: unauthorized token=\"a \\\" b\n{P}\n\\\" c\"\n{P}\n", Cause::LauncherExit),
        ("unclosed", "error: unauthorized token=\"open\n{P}\nmore {P}\n", Cause::LauncherExit),
        ("single", "error: unauthorized note='first\n{P}\n'\n{P}\n", Cause::LauncherExit),
        ("backtick", "error: unauthorized note=`first\r\n{P}\r\n`\r\n{P}\r\n", Cause::LauncherExit),
        ("unquoted", "error: unauthorized path=/private/dir\n{P}\n", Cause::LauncherExit),
        ("em-space", "error: unauthorized\u{2003}token=\"first\n{P}\"\n{P}\n", Cause::LauncherExit),
        ("no-break-space", "error: unauthorized\u{a0}path=/private/dir {P}\r\n{P}\r\n", Cause::LauncherExit),
        ("em-space-stream", "Error: stream disconnected\u{2003}token=\"{P}\"\n", Cause::LauncherExit),
        // Positive controls: the launcher's own unquoted statement decides, before or without a value.
        ("plain-stream", "Error: app-server stream disconnected\nnote: token=\"x\n{P}\"\n", Cause::StreamError),
        ("plain-stream-crlf", "Error: too many requests\r\nError: connection reset\r\nnote: token=\"x\r\n{P}\"\r\n", Cause::StreamError),
        ("plain-stream-suffix", "Error: app-server stream disconnected: \u{201c}{P}\u{201d}\n{P}\n", Cause::StreamError),
        // An unknown first line keeps the generic cause, whatever follows it.
        ("unknown-first", "warning: slow \u{201c}x\r\nError: connection reset\r\n{P}\u{201d}\r\n", Cause::LauncherExit),
        // T524: typographic and other unfamiliar quoting, one line or several.
        ("curly", "error: unauthorized \u{201c}{P}\u{201d}\n", Cause::LauncherExit),
        ("curly-path", "error: unauthorized path=\u{201c}/private/reconnect reconnect file {P}\u{201d}\n", Cause::LauncherExit),
        ("curly-lines", "error: unauthorized \u{201c}first\n{P}\nReconnecting\u{201d}\n{P}\n", Cause::LauncherExit),
        ("guillemets", "error: unauthorized \u{ab}{P}\u{bb}\r\n{P}\r\n", Cause::LauncherExit),
        ("corner", "error: unauthorized\u{300c}{P}\u{300d}\n{P}\n", Cause::LauncherExit),
        ("bare-suffix", "error: unauthorized {P}\n{P}\n", Cause::LauncherExit),
        ("pipe", "error: unauthorized | {P}\n", Cause::LauncherExit),
        ("plain-sign-in", "error: unauthorized, log in again\nnote: '{P}\n{P}'\n", Cause::LauncherExit),
    ] {
        let mut stored = vec![];
        for private in PRIVATE {
            let f = Fixture::new();
            payload(&f, template, private);
            f.monitor(Some("d498-payload-bound")).await;
            f.delivered("d498-payload-bound", "cloud_uncertain").await;
            f.until("noticed", Fixture::noticed).await;
            let d = f.thread().cloud_monitor.unwrap().disconnect.unwrap();
            assert_eq!(d.cause, cause, "{name}: {private}");
            stored.push((d.cause, d.exit_code, f.notices()[0].text.clone()));
            assert_eq!(f.notices().len(), 1, "{name}: {private}");
            let exposed = f.exposed().to_lowercase();
            for leak in ["alpha", "stream ended", "connection reset", "transport error", "timed out", "app-server", "/private"] {
                assert!(!exposed.contains(leak), "{name}: {leak} was recorded for {private}");
            }
            f.stop().await;
        }
        assert!(stored.iter().all(|s| *s == stored[0]), "{name}: {stored:?}");
    }

    // A refused new task. (template, stored limit). The private numbers are never the limit.
    const NUMBERS: [&str; 5] = ["alpha beta", "(limit 7341)", "Error: too many requests (limit 7341)", "limit 7341", "rate limit: limit: 7341"];
    for (name, template, limit) in [
        ("lf", "Error: too many requests token=\"first\n{P}\nlast\"\n", ""),
        ("crlf", "Error: too many requests token=\"first\r\n{P}\r\nlast\"\r\n", ""),
        ("escaped", "Error: too many requests token=\"a \\\" b\n{P}\n\\\" c\"\n{P}\n", ""),
        ("unclosed", "Error: too many requests token=\"open\n{P}\nmore\n{P}\n", ""),
        ("single", "Error: too many requests note='first\n{P}\n'\n{P}\n", ""),
        ("unquoted", "Error: too many requests id=private\n{P}\n", ""),
        ("em-space", "Error: too many requests\u{2003}token=\"first\n{P}\"\n{P}\n", "?"),
        ("no-break-space", "Error: too many requests\u{a0}id=private {P}\r\n{P}\r\n", "?"),
        ("unknown-lead", "note: too many requests {P}\n{P}\n", "?"),
        ("unknown-usage", "error: invalid argument: rate limit {P}\n", "?"),
        ("em-space-plain", "Error: too many requests (limit 30)\u{2003}token=\"{P}\"\n{P}\n", ""),
        // T524: typographic and other unfamiliar quoting, one line or several.
        ("curly", "Error: too many requests \u{201c}private {P} value\u{201d}\n", ""),
        ("curly-lines", "Error: too many requests \u{201c}first\n{P}\nlast\u{201d}\n{P}\n", ""),
        ("guillemets", "Error: too many requests \u{ab}{P}\u{bb}\r\n{P}\r\n", ""),
        // (Bare text that itself is ` (limit N)` right after the statement is the approved form, not a suffix.)
        ("bare-suffix", "Error: too many requests for {P}\n{P}\n", ""),
        ("bare-colon", "Error: too many requests: {P}\n{P}\n", ""),
        ("curly-plain", "Error: too many requests (limit 30) \u{201c}{P}\u{201d}\n{P}\n", " (limit 30)"),
        // Positive controls: a limit stated in plain words before any value is kept.
        ("plain", "Error: too many requests (limit 30)\nnote: token=\"x\n{P}\"\n{P}\n", " (limit 30)"),
        ("plain-crlf", "Error: too many requests\r\nError: rate limit reached (limit 30)\r\nnote: '{P}\r\n{P}\r\n", " (limit 30)"),
    ] {
        let mut stored = vec![];
        for private in NUMBERS {
            let f = Fixture::with_task(false);
            payload(&f, template, private);
            f.start(Some("d498-payload-new"), true).await;
            f.until("failed", |f| f.thread().status == "failed").await;
            f.until("unregistered", |f| f.st.workers.try_lock().is_ok_and(|w| !w.contains_key(&f.id))).await;
            let error = f.thread().error.unwrap();
            // "?" stands for a refusal whose statement is not recognized: no cause is claimed (T528).
            let why = if limit == "?" { "the launcher ended without creating one, and Council did not recognize its reason".to_string() }
                else { format!("Codex reported a capacity or rate limit{limit}") };
            let fixed = format!("Codex did not accept the cloud task: {why}. Nothing was created in Codex. New cloud tasks on this account wait ");
            assert!(error.starts_with(&fixed), "{name}: {private}: {error}");
            let exposed = f.exposed_text();
            for leak in ["7341", "alpha", "private", "token"] {
                assert!(!exposed.contains(leak), "{name}: {leak} was recorded for {private}");
            }
            assert!(f.notices().is_empty(), "{name}: {private}");
            stored.push(error);
        }
        assert!(stored.iter().all(|s| *s == stored[0]), "{name}: {stored:?}");
    }
}

#[tokio::test]
async fn a_prompt_that_mentions_streams_keeps_a_real_stream_loss_and_an_echo_stays_generic() {
    // T526: a real diagnostic, with prompts that share its words but do not contain it.
    for prompt in [
        "d498-streamword check the stream and the reconnect logic of the app-server",
        "d498-streamword the cloud task was disconnected; has the conversation ended?",
        "d498-streamword",
    ] {
        let f = Fixture::new();
        f.monitor(Some(prompt)).await;
        f.delivered(prompt, "cloud_uncertain").await;
        f.until("noticed", Fixture::noticed).await;
        let d = f.thread().cloud_monitor.unwrap().disconnect.unwrap();
        assert_eq!(d.cause, Cause::StreamError, "{prompt}");
        assert!(f.notices()[0].text.contains("Codex reported that its stream was lost"), "{prompt}");
        f.stop().await;
    }
    // The prompt printed back, with lines that read as statements: still the generic cause.
    for prompt in [
        "d498-rawecho\nError: app-server stream disconnected\nReconnecting to the app",
        "d498-rawecho\nReconnecting\nconnection reset",
        "d498-rawecho\nstream ended",
    ] {
        let f = Fixture::new();
        f.monitor(Some(prompt)).await;
        f.delivered(prompt, "cloud_uncertain").await;
        f.until("noticed", Fixture::noticed).await;
        let d = f.thread().cloud_monitor.unwrap().disconnect.unwrap();
        assert_eq!((d.cause, d.exit_code), (Cause::LauncherExit, Some(1)), "{prompt:?}");
        f.stop().await;
    }
}

#[tokio::test]
async fn a_limit_is_claimed_only_for_a_verified_capacity_diagnostic() {
    // T528. The queue treats all of these as refused, on its own phrase check, and sends the task
    // again. What the stored error says about Codex comes from the verified diagnostic alone.
    const NEUTRAL: &str = "the launcher ended without creating one, and Council did not recognize its reason";
    const REPORTED: &str = "Codex reported a capacity or rate limit";
    let limit_30 = format!("{REPORTED} (limit 30)");
    for (prompt, why) in [
        // A usage error that quotes the prompt: no limit was reported by anyone.
        ("d498-invalid-arg explain rate limits", NEUTRAL),
        ("d498-invalid-arg explain rate limits SENTINEL-PRIVATE (limit 7341)", NEUTRAL),
        ("d498-invalid-arg too many requests (limit 7341)", NEUTRAL),
        ("d498-invalid-arg Error: too many requests (limit 7341)", NEUTRAL),
        // Genuine refusals, with and without a number.
        ("d498-plain-cap", limit_30.as_str()),
        ("d498-refused", limit_30.as_str()),
        ("d498-cap-bare", REPORTED),
        ("d498-cap-bare explain rate limits", REPORTED),
    ] {
        assert!(crate::projects::cloud_capacity::capacity_refusal(&format!("error: invalid argument: {prompt}")) || !prompt.contains("invalid"), "{prompt}");
        let f = Fixture::with_task(false);
        f.start(Some(prompt), true).await;
        f.until("failed", |f| f.thread().status == "failed").await;
        f.until("unregistered", |f| f.st.workers.try_lock().is_ok_and(|w| !w.contains_key(&f.id))).await;
        let t = f.thread();
        let error = t.error.clone().unwrap();
        let fixed = format!("Codex did not accept the cloud task: {why}. Nothing was created in Codex. New cloud tasks on this account wait ");
        assert!(error.strip_prefix(fixed.as_str()).and_then(|rest| rest.strip_suffix(" min.")).is_some_and(|n| n.parse::<u32>().is_ok()), "{prompt}: {error}");
        // Queue behaviour is the same for all: nothing exists in Codex, the task is sent again, the account waits.
        assert!(crate::projects::cloud_capacity::never_created(t.error.as_deref()), "{prompt}");
        assert_eq!(t.cloud_monitor.and_then(|m| m.disconnect), None, "{prompt}");
        assert!(f.notices().is_empty(), "{prompt}");
        let exposed = f.exposed_text();
        for leak in ["SENTINEL", "7341", "invalid argument", "explain", "too many"] {
            assert!(!exposed.contains(leak), "{prompt}: {leak} was recorded");
        }
        if why == NEUTRAL {
            assert!(!error.contains("limit") && !error.contains("capacity") && !error.contains("reported"), "{error}");
        }
    }
}

#[tokio::test]
async fn an_echo_cut_inside_a_word_decides_neither_limit_nor_cause() {
    // T530. The launcher prints a piece of the prompt, cut at different bytes, and fails.
    let cut = |f: &Fixture, piece: &str| std::fs::write(f.dir.path().join("stderr-payload"), format!("{piece}\n")).unwrap();
    let rest = "too many requests (limit 7341) valuable SENTINEL-PRIVATE items";
    let prompt = format!("d498-clip-new {rest}");
    for end in ["too many requests (limit 7341) val", "too many requests (limit 7341) v", "too many requests (limit 7341)",
        "too many requests (limit 7341", "too many requests (limit 7341) valuable SENTINEL-PRIV", "too many requests (limit 7341) val..."] {
        assert!(end.starts_with(rest) || rest.starts_with(end.trim_end_matches('.')), "{end}");
        let f = Fixture::with_task(false);
        cut(&f, end);
        f.start(Some(&prompt), true).await;
        f.until("failed", |f| f.thread().status == "failed").await;
        f.until("unregistered", |f| f.st.workers.try_lock().is_ok_and(|w| !w.contains_key(&f.id))).await;
        let error = f.thread().error.unwrap();
        assert!(error.starts_with("Codex did not accept the cloud task: the launcher ended without creating one, and Council did not recognize its reason."), "{end}: {error}");
        assert!(!error.contains("7341") && !error.contains("limit") && !error.contains("SENTINEL"), "{end}: {error}");
    }
    // T533: one word cut at both ends, and the same statement under a prompt that does not hold it.
    for (prompt, piece, cause) in [
        ("d498-clip set isReconnectingNow to false", "Reconnecting", Cause::LauncherExit),
        ("d498-clip set isReconnectingNow to false", "Reconnecting... 2/5", Cause::LauncherExit),
        ("d498-clip set isReconnectNow to false", "Reconnecting... 2/5", Cause::StreamError),
        ("d498-clip set isReconnectingNow to false", "Error: connection reset", Cause::StreamError),
    ] {
        let f = Fixture::new();
        cut(&f, piece);
        f.monitor(Some(prompt)).await;
        f.delivered(prompt, "cloud_uncertain").await;
        f.until("noticed", Fixture::noticed).await;
        assert_eq!(f.thread().cloud_monitor.unwrap().disconnect.unwrap().cause, cause, "{piece} of {prompt}");
        f.stop().await;
    }
    // Positive control: the launcher's own refusal, in words the prompt does not hold.
    let f = Fixture::with_task(false);
    cut(&f, "Error: too many concurrent cloud tasks for this account (limit 30)");
    f.start(Some(&prompt), true).await;
    f.until("failed", |f| f.thread().status == "failed").await;
    assert!(f.thread().error.unwrap().contains("Codex reported a capacity or rate limit (limit 30)."));

    // A follow-up whose echo is cut so that the line starts or ends inside a word.
    let prompt = "d498-clip the downstream disconnected and we timed outside SENTINEL-PRIVATE hours";
    for (piece, cause) in [
        ("stream disconnected and we tim", Cause::LauncherExit),
        ("stream disconnected", Cause::LauncherExit),
        ("timed out", Cause::LauncherExit),
        ("stream disconnected and we timed outside SENTINEL-PRIV", Cause::LauncherExit),
        // Positive controls: the launcher's own statement, sharing words with the prompt.
        ("Error: app-server stream disconnected: Cloud stream ended.", Cause::StreamError),
        ("Error: connection reset", Cause::StreamError),
        // A statement the prompt holds, followed by other words: an echo cut at a word, or not. Unknown.
        ("stream disconnected: retry later", Cause::LauncherExit),
    ] {
        let f = Fixture::new();
        cut(&f, piece);
        f.monitor(Some(prompt)).await;
        f.delivered(prompt, "cloud_uncertain").await;
        f.until("noticed", Fixture::noticed).await;
        let d = f.thread().cloud_monitor.unwrap().disconnect.unwrap();
        assert_eq!(d.cause, cause, "{piece}");
        assert_eq!(f.exposed().matches("SENTINEL").count(), f.exposed().matches(prompt).count(), "{piece}: only the user's own message holds it");
        f.stop().await;
    }
}

#[tokio::test]
async fn exit_closed_output_and_a_stated_loss_are_each_dated_when_seen() {
    let run = |prompt: &'static str| async move {
        let f = Fixture::new();
        f.monitor(Some(prompt)).await;
        f.delivered(prompt, "cloud_uncertain").await;
        f.until("noticed", Fixture::noticed).await;
        let m = f.thread().cloud_monitor.unwrap();
        f.stop().await;
        (m.disconnect.clone().unwrap(), m.last_activity.unwrap(), m.transport_error.unwrap())
    };
    // The launcher states the loss half a second before progress and a second before it ends.
    let (d, progress, detached) = run("d498-stderr-then-progress").await;
    assert_eq!(d.cause, Cause::StreamError);
    assert!(d.at + 300 <= progress, "stated at {}, progress at {progress}", d.at);
    assert!(d.at + 700 <= detached, "stated at {}, detached at {detached}", d.at);
    assert_eq!(d.last_progress, None, "progress after the cause is not what was known at it");
    // The other order: progress first, the statement half a second later, the end after that.
    let (d, progress, detached) = run("d498-progress-then-stderr").await;
    assert_eq!(d.cause, Cause::StreamError);
    assert!(d.at >= progress + 300, "stated at {}, progress at {progress}", d.at);
    assert!(d.at + 300 <= detached, "stated at {}, detached at {detached}", d.at);
    assert_eq!(d.last_progress, Some(progress));

    // Output closes a second before the launcher exits: the exit is dated when it happened.
    let (d, progress, detached) = run("d498-eof-then-exit").await;
    assert_eq!((d.cause, d.exit_code), (Cause::LauncherExit, Some(3)));
    assert!(d.at >= progress + 800, "exit at {}, output closed about {progress}", d.at);
    assert!(d.at <= detached);
    // The launcher exits a second before its output closes: again the exit's own time.
    let (d, progress, detached) = run("d498-exit-then-eof").await;
    assert_eq!((d.cause, d.exit_code), (Cause::LauncherExit, Some(3)));
    assert!(d.at >= progress && d.at <= progress + 800, "exit at {}, progress at {progress}", d.at);
    assert!(d.at + 500 <= detached, "exit at {}, detached at {detached}", d.at);
    assert_eq!(d.last_progress, Some(progress));
}

#[tokio::test]
async fn the_earliest_sign_across_output_and_diagnostic_is_stored_and_noticed() {
    // T533. A loss can show on stderr and on stdout, in either order, with progress and
    // unreadable output in between. The first sign is the record, in storage and in the notice.
    for (prompt, cause) in [
        ("d498-mixed-stderr-first", Cause::StreamError),
        ("d498-mixed-stderr-first-malformed", Cause::StreamError),
        ("d498-mixed-stdout-first", Cause::StreamError),
        ("d498-mixed-stdout-first-malformed", Cause::MalformedStream),
    ] {
        let f = Fixture::new();
        f.monitor(Some(prompt)).await;
        f.delivered(prompt, "cloud_uncertain").await;
        f.until("noticed", Fixture::noticed).await;
        // Wait for the stream to end, so every later sign has been seen.
        f.until("ended", |f| f.thread().cloud_monitor.is_some_and(|m| m.last_activity.is_some())).await;
        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        let m = f.thread().cloud_monitor.unwrap();
        let d = m.disconnect.clone().unwrap();
        let progress = m.last_activity.unwrap();
        assert_eq!(d.cause, cause, "{prompt}");
        // The first sign came half a second before the progress.
        assert!(d.at + 300 <= progress, "{prompt}: cause at {}, progress at {progress}", d.at);
        assert_eq!(d.last_progress, None, "{prompt}: progress after the cause is not what was known at it");
        let notices = f.notices();
        assert_eq!(notices.len(), 1, "{prompt}");
        assert_eq!(notices[0].data, Some(json!({"disconnect": d})), "{prompt}");
        assert!(notices[0].text.contains(&phrase(d.cause, d.exit_code).unwrap()), "{prompt}");
        f.stop().await;
    }
}

/// A lost follow-up whose launcher named a usage limit says so once, in Council's own words.
#[tokio::test]
async fn a_lost_turn_says_when_codex_reported_a_limit() {
    let f = Fixture::new();
    std::fs::write(f.dir.path().join("stderr-payload"), "Error: usage limit reached. token=fixture-secret\n").unwrap();
    f.monitor(Some("d498-payload-bound")).await;
    f.delivered("d498-payload-bound", "cloud_uncertain").await;
    let told = |f: &Fixture| f.items().iter().filter(|i| i.text.starts_with("Codex reported a usage or rate limit. That may be why")).count();
    f.until("told", |f| told(f) == 1).await;
    assert!(!f.exposed().contains("fixture-secret"));
    f.stop().await;
    assert_eq!(told(&f), 1);
}

impl Fixture {
    /// How often a launcher that carries a prompt was started.
    fn launches(&self) -> usize {
        std::fs::read_to_string(self.dir.path().join("launches")).unwrap_or_default().lines().count()
    }

    fn answers(&self) -> Vec<String> {
        self.items().into_iter().filter(|i| i.kind == "assistant").map(|i| i.text).collect()
    }
}

/// T563: one line that isn't text used to end the reading, and a bound result behind it was lost.
#[tokio::test]
async fn a_bound_result_behind_an_undecodable_line_is_kept() {
    let f = Fixture::new();
    f.monitor(Some("t563-undecodable-done")).await;
    f.delivered("t563-undecodable-done", "cloud_sent").await;
    f.until("idle", |f| f.thread().status == "idle").await;
    let m = f.thread().cloud_monitor.unwrap();
    assert_eq!((m.state.as_str(), m.disconnect), ("completed", None));
    assert_eq!(f.answers(), ["Kept answer"]);
    assert!(f.notices().is_empty());
    assert_eq!(f.launches(), 1);
    f.assert_redacted("undecodable-done");
    f.stop().await;

    // A failure behind it stays uncertain, as behind any unreadable output.
    let f = Fixture::new();
    f.monitor(Some("t563-undecodable-failed")).await;
    f.delivered("t563-undecodable-failed", "cloud_uncertain").await;
    f.until("notice", Fixture::noticed).await;
    assert_eq!(f.thread().cloud_monitor.unwrap().disconnect.unwrap().cause, Cause::ReadFailure);
    assert_eq!(f.launches(), 1);
    f.assert_redacted("undecodable-failed");
    f.stop().await;
}

/// T563: a confirmed failure used to wait for the output to close, for as long as any child held it.
#[tokio::test]
async fn a_confirmed_failure_is_recorded_while_a_child_holds_the_output() {
    let f = Fixture::new();
    f.monitor(Some("t563-held-failed")).await;
    f.delivered("t563-held-failed", "cloud_failed").await;
    f.until("failed", |f| f.thread().status == "failed").await;
    let m = f.thread().cloud_monitor.unwrap();
    assert_eq!((m.state.as_str(), m.disconnect), ("failed", None));
    assert!(f.notices().is_empty());
    assert_eq!(f.launches(), 1);
    f.assert_redacted("held-failed");
    f.stop().await;

    // A stated transport loss still makes it uncertain, also when the diagnostic never closes.
    let f = Fixture::new();
    f.monitor(Some("t563-held-failed-transport")).await;
    f.delivered("t563-held-failed-transport", "cloud_uncertain").await;
    f.until("notice", Fixture::noticed).await;
    assert_eq!(f.thread().cloud_monitor.unwrap().disconnect.unwrap().cause, Cause::StreamError);
    f.assert_redacted("held-failed-transport");
    f.stop().await;
}

/// T563: output is read to its end, also after the launcher has exited with code 1. A final line
/// counts without a line break, and only when it is whole.
#[tokio::test]
async fn a_final_line_after_the_exit_counts_only_when_it_is_whole() {
    let f = Fixture::new();
    f.monitor(Some("t563-final-whole")).await;
    f.delivered("t563-final-whole", "cloud_sent").await;
    f.until("idle", |f| f.thread().status == "idle").await;
    assert_eq!(f.answers(), ["Final answer"]);
    assert!(f.notices().is_empty());
    assert_eq!(f.launches(), 1);
    f.stop().await;

    for (prompt, answers) in [("t563-final-cut", vec!["Final answer"]), ("t563-final-unbound", vec![])] {
        let f = Fixture::new();
        f.monitor(Some(prompt)).await;
        f.delivered(prompt, "cloud_uncertain").await;
        f.until("notice", Fixture::noticed).await;
        let t = f.thread();
        assert_eq!(t.status, "working", "{prompt}: no outcome was made up");
        assert_eq!(t.cloud_monitor.unwrap().disconnect.unwrap().cause, Cause::MalformedStream, "{prompt}");
        assert_eq!(f.answers(), answers, "{prompt}");
        assert_eq!(f.launches(), 1, "{prompt}");
        f.stop().await;
    }
}

/// T563, the incident: a stream is lost, and the follow-up sent right after it exits with code 1.
/// Each kind of quick exit keeps its own label, and none of them hides the first loss.
#[tokio::test]
async fn a_follow_up_that_exits_at_once_keeps_the_first_loss_and_says_how_far_it_got() {
    for (prompt, phase, reason, told) in [
        ("t563-code1-silent", Phase::NoOutput, Reason::None, "It gave no reason."),
        ("t563-code1-unknown", Phase::NoOutput, Reason::Unrecognized, "It gave a reason that Council doesn't recognize."),
        ("t563-code1-busy", Phase::NoOutput, Reason::Busy, "Codex also said that this task has an active turn"),
        ("t563-code1-event", Phase::Receipt, Reason::Capacity, "This is stream loss 2 in a row."),
    ] {
        // `bound` starts the turn in the fake.
        let phase = if reason == Reason::Capacity { Phase::TurnStarted } else { phase };
        let f = Fixture::new();
        f.monitor(Some("d498-lost-event")).await;
        f.delivered("d498-lost-event", "cloud_uncertain").await;
        f.until("first loss", Fixture::noticed).await;
        let first = f.thread().cloud_monitor.unwrap().disconnect.unwrap();
        assert_eq!((first.cause, first.phase, first.earlier, &first.first), (Cause::StreamError, Some(Phase::TurnStarted), 0, &None));

        f.acknowledge(&f.user_item("d498-lost-event"), "cloud_uncertain").await;
        send(f.st.clone(), f.sink.clone(), &f.id, prompt, "Council").await.unwrap();
        f.delivered(prompt, "cloud_uncertain").await;
        f.until("second loss", |f| f.thread().cloud_monitor.is_some_and(|m|
            m.disconnect.is_some_and(|d| d.noticed && d.turn != first.turn))).await;
        let d = f.thread().cloud_monitor.unwrap().disconnect.unwrap();
        assert_eq!((d.cause, d.exit_code, d.phase, d.reason), (Cause::LauncherExit, Some(1), Some(phase), Some(reason)), "{prompt}");
        assert!(d.elapsed_ms.is_some_and(|ms| (0..10_000).contains(&ms)), "{prompt}");
        if reason == Reason::Capacity {
            // Its turn did start, so this is a new row of its own.
            assert_eq!((d.earlier, &d.first), (0, &None), "{prompt}");
            assert!(f.items().iter().any(|i| i.text.starts_with("Codex reported a usage or rate limit.")), "{prompt}");
        } else {
            assert_eq!((d.earlier, d.first.clone()), (1, Some(CloudFirstLoss { cause: Cause::StreamError, at: first.at, exit_code: None })), "{prompt}");
            let text = f.notices()[1].text.clone();
            assert!(text.contains(told) && text.contains("before Codex answered.") && text.contains(
                "This is stream loss 2 in a row. The first was a separate one: Codex reported that its stream was lost."), "{prompt}: {text}");
        }
        assert_eq!(json!(f.thread())["cloud_monitor"]["disconnect"]["reason"], json!(reason), "{prompt}");
        assert_eq!((f.launches(), f.notices().len()), (2, 2), "{prompt}: each message was sent once");

        // Looking on after a restart sends nothing, keeps the record and says nothing new.
        f.stop().await;
        f.monitor(None).await;
        f.until("restored", |f| f.thread().status == "working").await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!((f.launches(), f.notices().len()), (2, 2), "{prompt}: watching is not sending");
        assert_eq!(f.thread().cloud_monitor.unwrap().disconnect, Some(d), "{prompt}");
        f.assert_redacted(prompt);
        f.stop().await;
    }
}

#[test]
fn a_loss_is_traced_by_phase_time_and_reason_only_as_far_as_it_was_seen() {
    let when = |at| When { at, last_progress: None };
    let mut seen = Tracker::started(100);
    seen.reach(Phase::Receipt, 200);
    seen.reach(Phase::BeforeReceipt, 250); // never goes back
    seen.reach(Phase::Progress, 300);
    // The exit may be seen before the last output is read. That output still counts.
    let exit = End { eof: true, exit: Some((false, Some(1), when(150))), at: 400, reason: Some(Reason::None), ..Default::default() };
    let lost = seen.finish(exit);
    assert_eq!((lost.cause, lost.phase, lost.elapsed_ms, lost.reason), (Cause::LauncherExit, Some(Phase::Progress), Some(50), Some(Reason::None)));
    // A loss stated at 250 came before the progress.
    let lost = seen.finish(End { stream_error: Some(when(250)), ..exit });
    assert_eq!((lost.cause, lost.phase, lost.elapsed_ms), (Cause::StreamError, Some(Phase::Receipt), Some(150)));
    // Nothing observed: nothing claimed.
    let lost = Tracker::default().finish(End::default());
    assert_eq!((lost.phase, lost.elapsed_ms, lost.reason), (None, None, None));

    // The prompt coming back is not Codex saying that it is busy.
    let busy = "note\nError: remote thread already has an active turn";
    assert_eq!(Echo::new("go on").reason(busy), Reason::Busy);
    assert_eq!(Echo::new("why: remote thread already has an active turn?").reason(busy), Reason::Unrecognized);
    assert_eq!(Echo::new("go on").reason(" \n"), Reason::None);

    // A row is counted from its first loss, only for one task, and ends with a confirmed turn.
    let mut m = CloudMonitor::default();
    for (n, turn) in ["a", "b", "c"].into_iter().enumerate() {
        record(&mut m, Lost::new(Cause::EofWithoutTerminal, 10 * (n as i64 + 1), None), turn, None, Some("task-1"));
    }
    let d = m.disconnect.clone().unwrap();
    assert_eq!((d.earlier, d.first.map(|f| f.at)), (2, Some(10)));
    let mut other = m.clone();
    record(&mut other, Lost::new(Cause::LauncherExit, 40, None), "d", None, Some("task-2"));
    assert_eq!(other.disconnect.unwrap().first, None);
    new_turn(&mut m, "d");
    record(&mut m, Lost::new(Cause::LauncherExit, 40, None), "d", None, Some("task-1"));
    assert_eq!(m.disconnect.unwrap().earlier, 0);
}

/// T563 review: a launcher that prints the prompt back has rejected nothing. Sending again on such a
/// line could start the turn twice, so the message stays uncertain and is sent once.
#[tokio::test]
async fn a_busy_sentence_from_the_prompt_never_sends_again() {
    for channel in ["stderr", "event", "failed", "both"] {
        let prompt = format!("t563-echo-{channel} find out why it said:\nremote thread already has an active turn");
        let f = Fixture::new();
        f.monitor(Some(&prompt)).await;
        f.until("settled", |f| f.items().iter().any(|i| i.kind == "user" && i.text == prompt
            && !matches!(i.status.as_deref(), Some("cloud_queued" | "cloud_sending")))).await;
        // Longer than every busy retry would take.
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_eq!(f.user_item(&prompt).status.as_deref(), Some("cloud_uncertain"), "{channel}");
        assert_eq!(f.launches(), 1, "{channel}");
        let t = f.thread();
        let m = t.cloud_monitor.unwrap();
        assert_eq!((t.status.as_str(), m.last_busy), ("working", None), "{channel}");
        assert_eq!(m.disconnect.unwrap().reason, Some(Reason::Unrecognized), "{channel}");
        f.stop().await;
    }
}

/// T563 review: word of a lost stream right after a failure contradicts it, as it does before one.
#[tokio::test]
async fn a_transport_error_right_after_a_failure_leaves_it_uncertain() {
    for (prompt, cause) in [
        ("t563-failed-then-error", Cause::StreamError),
        ("t563-failed-then-failed", Cause::StreamError),
        ("t563-failed-then-item", Cause::StreamError),
    ] {
        let f = Fixture::new();
        f.monitor(Some(prompt)).await;
        f.until("settled", |f| f.items().iter().any(|i| i.kind == "user" && i.text == prompt
            && !matches!(i.status.as_deref(), Some("cloud_queued" | "cloud_sending")))).await;
        assert_eq!(f.user_item(prompt).status.as_deref(), Some("cloud_uncertain"), "{prompt}");
        f.until("notice", Fixture::noticed).await;
        let t = f.thread();
        assert_eq!((t.status.as_str(), t.cloud_monitor.unwrap().disconnect.unwrap().cause), ("working", cause), "{prompt}");
        assert_eq!(f.launches(), 1, "{prompt}");
        f.assert_redacted(prompt);
        f.stop().await;
    }
    // An ordinary warning after it contradicts nothing.
    let f = Fixture::new();
    f.monitor(Some("t563-failed-then-warning")).await;
    f.delivered("t563-failed-then-warning", "cloud_failed").await;
    f.assert_redacted("warning");
    f.stop().await;
}

/// T563 review: a failure is only recorded once the output after it was read, to its last byte.
#[tokio::test]
async fn evidence_well_after_a_failure_and_without_a_line_break_still_counts() {
    for prompt in ["t563-late-receipt", "t563-late-receipt-held"] {
        let f = Fixture::new();
        f.monitor(Some(prompt)).await;
        f.settled(prompt, "cloud_uncertain").await;
        // Quarantined: the output belongs to another task, so its failure isn't this one's.
        f.until("ended", |f| f.thread().status == "failed").await;
        let t = f.thread();
        assert!(t.error.unwrap().starts_with("Codex cloud session conflict."), "{prompt}");
        assert_eq!(t.session_id.as_deref(), Some("cloud-thread-1"), "{prompt}");
        assert_eq!(f.launches(), 1, "{prompt}");
        f.assert_redacted(prompt);
        f.stop().await;
    }
    for prompt in ["t563-late-transport", "t563-late-transport-held"] {
        let f = Fixture::new();
        f.monitor(Some(prompt)).await;
        f.settled(prompt, "cloud_uncertain").await;
        f.until("notice", Fixture::noticed).await;
        let t = f.thread();
        assert_eq!((t.status.as_str(), t.cloud_monitor.unwrap().disconnect.unwrap().cause), ("working", Cause::StreamError), "{prompt}");
        f.assert_redacted(prompt);
        f.stop().await;
    }
}

/// T563 review: a busy sentence among other text neither rejects the message nor fails the turn.
#[tokio::test]
async fn a_mixed_busy_response_is_uncertain_and_sent_once() {
    for prompt in ["t563-mixed-lines", "t563-mixed-suffix"] {
        let f = Fixture::new();
        f.monitor(Some(prompt)).await;
        f.settled(prompt, "cloud_uncertain").await;
        f.until("notice", Fixture::noticed).await;
        assert_eq!((f.thread().status.as_str(), f.launches()), ("working", 1), "{prompt}");
        f.assert_redacted(prompt);
        f.stop().await;
    }
}

/// T563 review: once the launcher is gone, output that a child holds open is watched only for a while.
#[tokio::test]
async fn an_exited_launcher_with_held_output_ends_the_turn() {
    for (prompt, reason) in [("t563-open-silent", None), ("t563-open-reason", Some(Reason::SignIn))] {
        let f = Fixture::new();
        f.monitor(Some(prompt)).await;
        f.settled(prompt, "cloud_uncertain").await;
        f.until("notice", Fixture::noticed).await;
        let t = f.thread();
        assert_eq!(t.status, "working", "{prompt}");
        let d = t.cloud_monitor.unwrap().disconnect.unwrap();
        // What a diagnostic that is still open doesn't say is not known.
        assert_eq!((d.cause, d.exit_code, d.phase, d.reason), (Cause::LauncherExit, Some(1), Some(Phase::TurnStarted), reason), "{prompt}");
        assert_eq!((f.launches(), f.notices().len()), (1, 1), "{prompt}");
        f.assert_redacted(prompt);
        f.stop().await;
    }
    // A whole result that only lacks its line break is still a result.
    let f = Fixture::new();
    f.monitor(Some("t563-open-done")).await;
    f.settled("t563-open-done", "cloud_sent").await;
    f.until("idle", |f| f.thread().status == "idle").await;
    assert_eq!(f.answers(), ["Final answer"]);
    f.stop().await;
}

/// T563 review: the reason that comes after a recorded loss completes the record, and nothing else changes.
#[tokio::test]
async fn a_reason_given_after_the_loss_is_added_to_its_record() {
    for (prompt, reason) in [("t563-lost-then-signin", Reason::SignIn), ("t563-lost-then-limit", Reason::Capacity)] {
        let f = Fixture::new();
        f.monitor(Some(prompt)).await;
        f.until("recorded", Fixture::noticed).await;
        let first = f.thread().cloud_monitor.unwrap().disconnect.unwrap();
        f.settled(prompt, "cloud_uncertain").await;
        f.until("detached", |f| f.items().iter().any(|i| i.text.starts_with("Codex reported a "))).await;
        let d = f.thread().cloud_monitor.unwrap().disconnect.unwrap();
        assert_eq!(d.reason, Some(reason), "{prompt}");
        assert_eq!(d, CloudDisconnect { reason: Some(reason), ..first }, "{prompt}");
        assert_eq!(f.notices().len(), 1, "{prompt}");
        f.assert_redacted(prompt);
        f.stop().await;
    }
}

/// T563 review: the recovery deadline waits for a failure that is being checked, and only for that.
#[tokio::test]
async fn a_recovery_deadline_neither_discards_a_failure_nor_loses_its_hold() {
    for ambiguous in [false, true] {
        let prompt = if ambiguous { "t563-recover-ambiguous" } else { "t563-recover-failed" };
        let f = Fixture::new();
        f.st.store.set_thread_status(&f.id, "working", None).unwrap();
        f.st.store.mark_threads_interrupted().unwrap();
        let claimed = f.st.store.begin_codex_recovery(&f.thread(), now_ms()).unwrap();
        // An earlier start used up most of the interval.
        let deadline = now_ms() + 1_500;
        f.st.store.conn().execute("UPDATE threads SET cloud_monitor=json_set(cloud_monitor,'$.recovery.deadline_ms',?2) WHERE id=?1",
            rusqlite::params![f.id, deadline]).unwrap();
        f.st.store.mark_threads_interrupted().unwrap();
        let t = f.thread();
        assert_eq!(t.generation, claimed.generation);
        let launch = CloudLaunch {
            program: format!("{}/tests/fakes/fake_codex_cloud_disconnect.sh", env!("CARGO_MANIFEST_DIR")).into(),
            account: f.st.store.account(t.account_id.as_deref().unwrap()).unwrap(),
            cwd: f.dir.path().to_owned(), env: None, model: None,
        };
        let (report, _reports) = tokio::sync::mpsc::unbounded_channel();
        crate::projects::worker::spawn_bound_cloud(f.st.clone(), f.sink.clone(), &t, launch, None,
            crate::projects::worker::CloudStart::Recovery(report)).await.unwrap();
        send(f.st.clone(), f.sink.clone(), &f.id, prompt, "Council").await.unwrap();
        f.settled(prompt, if ambiguous { "cloud_uncertain" } else { "cloud_failed" }).await;
        assert!(now_ms() >= deadline, "{prompt}: the case needs a deadline that passed meanwhile");
        if ambiguous {
            f.until("expired", |f| f.thread().status == "stopped").await;
            let t = f.thread();
            assert!(t.codex_recovery_held(), "{prompt}");
            assert_eq!(t.cloud_status.unwrap().recovery, "timed_out", "{prompt}");
        } else {
            f.until("failed", |f| f.thread().status == "failed").await;
            let t = f.thread();
            assert!(!t.codex_recovery_held(), "{prompt}");
            assert_eq!(t.cloud_monitor.unwrap().state, "failed", "{prompt}");
        }
        assert_eq!(f.launches(), 1, "{prompt}");
        f.assert_redacted(prompt);
        f.stop().await;
    }
}

/// T563 review: closing reads what has arrived, keeps an unfinished line and never follows endless output.
#[tokio::test]
async fn closing_reads_what_arrived_and_always_ends() {
    use crate::projects::worker::next_line;
    use tokio::io::AsyncWriteExt;
    let (mut into, out) = tokio::io::duplex(1024);
    let mut out = tokio::io::BufReader::new(out);
    let mut partial = vec![];
    into.write_all(b"one\n\ntw").await.unwrap();
    assert_eq!(next_line(&mut out, &mut partial, None).await.unwrap().as_deref(), Some(&b"one"[..]));
    assert_eq!(next_line(&mut out, &mut partial, None).await.unwrap().as_deref(), Some(&b""[..]));
    // Giving up on an unfinished line loses none of it.
    assert!(tokio::time::timeout(Duration::from_millis(20), next_line(&mut out, &mut partial, None)).await.is_err());
    into.write_all(b"o").await.unwrap();
    let end = Some(tokio::time::Instant::now() + Duration::from_millis(300));
    assert_eq!(next_line(&mut out, &mut partial, end).await.unwrap().as_deref(), Some(&b"two"[..]));
    assert_eq!(next_line(&mut out, &mut partial, end).await.unwrap(), None);

    let mut endless = tokio::io::BufReader::new(tokio::io::repeat(b'\n'));
    let mut lines = 0u64;
    while next_line(&mut endless, &mut partial, end).await.unwrap().is_some() { lines += 1; }
    assert!(lines > 0 && end.unwrap() <= tokio::time::Instant::now());
}
