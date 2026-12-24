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
        ("d498-stream-error", Cause::StreamError, None, "Codex reported that its stream was lost"),
        ("d498-stderr-stream", Cause::StreamError, None, "Codex reported that its stream was lost"),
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
        assert_eq!(notices[0].text, format!("No live cloud stream: {phrase}. Task status unknown. Council cannot \
            passively reconnect or replay missed messages and logs. Check chatgpt.com/codex. Sending a message \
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
    assert_eq!(m.transport_error, Some(lost.at));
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
    assert_eq!((m.last_activity, m.transport_error), (progress, Some(first.at)));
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
fn first_sign_wins_and_an_unexplained_end_is_never_given_a_reason() {
    let exit = |ok, code| End { eof: true, exit: Some((ok, code)), ..Default::default() };
    let clean = Tracker::default();
    assert_eq!(clean.finish(exit(true, Some(0))), Cause::EofWithoutTerminal.into());
    assert_eq!(clean.finish(End { eof: true, ..Default::default() }), Cause::EofWithoutTerminal.into());
    assert_eq!(clean.finish(exit(false, Some(2))), Lost { cause: Cause::LauncherExit, exit_code: Some(2), said: None });
    assert_eq!(clean.finish(exit(false, None)), Lost { cause: Cause::LauncherExit, exit_code: None, said: None });
    assert_eq!(clean.finish(End { stream_error: true, ..exit(false, Some(1)) }), Cause::StreamError.into());
    assert_eq!(clean.finish(End { unrecorded: true, stream_error: true, ..exit(false, Some(1)) }), Cause::OutcomeNotRecorded.into());
    assert_eq!(clean.finish(End::default()), Cause::AmbiguousStream.into());
    let mut seen = Tracker::default();
    seen.note(Cause::MalformedStream);
    seen.note(Cause::ReadFailure);
    assert_eq!(seen.finish(End { unrecorded: true, ..exit(false, Some(1)) }), Cause::MalformedStream.into());

    // One turn keeps its first record. Another turn replaces it. Progress is only copied.
    let mut m = CloudMonitor { last_activity: Some(40), activity: Some("Writing".into()), ..Default::default() };
    record(&mut m, Cause::StreamError.into(), "turn-1", Some("item-1"), Some("task-1"), 50);
    record(&mut m, Lost { cause: Cause::LauncherExit, exit_code: Some(1), said: None }, "turn-1", None, None, 60);
    let kept = m.disconnect.clone().unwrap();
    assert_eq!((kept.cause, kept.at, kept.last_progress, kept.exit_code), (Cause::StreamError, 50, Some(40), None));
    new_turn(&mut m, "turn-1");
    assert_eq!(m.disconnect, Some(kept));
    record(&mut m, Lost { cause: Cause::LauncherExit, exit_code: Some(1), said: None }, "turn-2", None, Some("task-1"), 70);
    assert_eq!(m.disconnect.as_ref().map(|d| (d.cause, d.at, d.exit_code)), Some((Cause::LauncherExit, 70, Some(1))));
    new_turn(&mut m, "turn-3");
    assert_eq!(m.disconnect, None);
    assert_eq!((m.last_activity, m.activity.as_deref()), (Some(40), Some("Writing")));

    // Notices are fixed wording. An unknown cause from a newer build adds none.
    let unknown = CloudDisconnect::new(Cause::Unknown, 1, None, None, None, None, None);
    assert!(notice(Some(&unknown)).starts_with("No live cloud stream. Task status unknown."));
    assert_eq!(notice(Some(&unknown)), notice(None));
}

#[tokio::test]
async fn a_launch_without_a_task_id_stores_no_path_or_prompt_text() {
    // T505: the launcher's diagnostic named a private path and echoed the brief.
    let brief = "d498-nolaunch SENTINEL-BRIEF-FIRST private plan\nSENTINEL-BRIEF-SECOND line of the brief";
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
    for leak in ["SENTINEL", "/home/fixture", "notes.txt", "fixture-home", "fixture\\\\dir", "private plan", "failed to read"] {
        assert!(!exposed.contains(leak), "{leak} was recorded");
    }

    // A refused launch still quotes the stated limit, and nothing private around it.
    let brief = "d498-refused SENTINEL-BRIEF-FIRST private plan\nSENTINEL-BRIEF-SECOND line of the brief";
    let f = Fixture::with_task(false);
    f.start(Some(brief), true).await;
    f.until("failed", |f| f.thread().status == "failed").await;
    f.until("unregistered", |f| f.st.workers.try_lock().is_ok_and(|w| !w.contains_key(&f.id))).await;
    let t = f.thread();
    let error = t.error.clone().unwrap();
    assert!(error.starts_with(crate::projects::cloud_capacity::REFUSED), "{error}");
    assert!(error.contains("too many concurrent cloud tasks for this account (limit 30) in [path] while sending '[prompt]"), "{error}");
    // Nothing was created, so there is no stream to have lost.
    assert_eq!(t.cloud_monitor.and_then(|m| m.disconnect), None);
    assert!(f.notices().is_empty());
    let exposed = f.exposed();
    for leak in ["SENTINEL", "/home/fixture", "private plan"] {
        assert!(!exposed.contains(leak), "{leak} was recorded");
    }
}

#[test]
fn launcher_text_is_reduced_to_fixed_words_or_masked() {
    for (stderr, fixed) in [
        ("error: unauthorized for /home/fixture/x", Some("Codex reported a sign-in or permission problem")),
        ("Please log in again SENTINEL", Some("Codex reported a sign-in or permission problem")),
        ("Usage limit reached token=fixture-secret", Some("Codex reported a usage or rate limit")),
        ("error: failed to read /home/fixture/x for 'SENTINEL'", None),
        ("", None),
    ] {
        assert_eq!(said(stderr), fixed, "{stderr}");
    }
    let lost = Lost { cause: Cause::LauncherExit, exit_code: Some(1), said: said("unauthorized SENTINEL /home/fixture") };
    assert_eq!(no_task_id(lost), "No cloud task ID received (the Codex launcher exited with code 1 before a result; \
        Codex reported a sign-in or permission problem). Verify the task in Codex before creating another worker.");
    assert_eq!(no_task_id(Cause::Unknown.into()), "No cloud task ID received. Verify the task in Codex before creating another worker.");

    let prompt = "Fix the SENTINEL login flow in the private repository\n\nSecond SENTINEL paragraph, long enough to be cut\nok";
    // A whole echo, an echo cut mid-line by the excerpt's length limit, and several kinds of path.
    let excerpt = "error: bad argument 'Fix the SENTINEL login flow in the private repository' / error: at /home/fixture/a.rs \
        and ~/fixture and (C:\\fixture\\b) / error: limit 30 reached for Second SENTINEL paragraph, lon";
    let masked = mask(excerpt, prompt);
    assert_eq!(masked, "error: bad argument '[prompt]' / error: at [path] and [path] and [path] / error: limit 30 reached for [prompt]");
    assert_eq!(mask("Error: too many concurrent cloud tasks (limit 30)", prompt), "Error: too many concurrent cloud tasks (limit 30)");
    assert_eq!(mask("ok then", "ok"), "ok then", "a very short prompt line is not a sentinel");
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

    // Council closed after storing the record and before writing its notice: the restart writes it, once.
    let mut m = f.thread().cloud_monitor.unwrap();
    m.disconnect.as_mut().unwrap().noticed = false;
    f.st.store.save_cloud_monitor(&f.id, f.thread().generation, &m).unwrap();
    for _ in 0..2 {
        f.monitor(None).await;
        f.until("late notice", |f| f.thread().status == "working" && f.noticed()).await;
        f.stop().await;
    }
    assert_eq!(causes(&f), ["stream_error", "ambiguous_stream", "ambiguous_stream"]);
    assert_eq!(f.notices()[2].data, Some(json!({"disconnect": second})));
    assert_eq!(f.thread().cloud_monitor.unwrap().disconnect, Some(second));
    f.assert_redacted("notices");
}
