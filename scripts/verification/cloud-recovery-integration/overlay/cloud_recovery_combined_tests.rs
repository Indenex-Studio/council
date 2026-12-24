//! T503: the four cloud recovery branches (T498 to T501) working together in one tree.
//!
//! This file is not part of Council. `scripts/verification/cloud-recovery-integration/run.py`
//! copies it into a disposable checkout of the combined tree, as a test-only child module of
//! `autopilot_failure_tests`, so it can use that rig and the crate's real worker, recovery,
//! dispatch and autopilot code. The only stand-ins are the CLIs: shell scripts that play
//! `codex exec resume --cloud --json`, and the rig's fake Claude. Nothing contacts a provider.
//!
//! Two things are simulated and say so where they happen: a restart is a second `AppState` on a
//! copy of the database (a process cannot exit inside a test), and the 45 minute reporting bound
//! is crossed by back-dating the saved times of a record the real code wrote.
use super::*;
use crate::orchestration::dispatch;
use crate::projects::worker::{spawn_bound_cloud, spawn_cloud, CloudLaunch, CloudStart};
use crate::projects::{is_running, project_input, recover_cloud, send, stop, update_project};
use crate::store::{CloudDisconnectCause as Cause, Item, Store};
use tokio::sync::mpsc;

/// T498's own stand-in CLI, and this harness's. Both only print.
const DISCONNECT_FAKE: &str = "fake_codex_cloud_disconnect.sh";
const RECOVERY_FAKE: &str = "fake_codex_cloud_recovery.sh";

fn fake(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fakes").join(name)
}

fn launcher_folder(root: &Path, repo: &str) -> PathBuf {
    let dir = root.join("launcher");
    std::fs::create_dir_all(&dir).unwrap();
    git::git(&dir, &["init", "-q", "-b", "main"]).unwrap();
    git::git(&dir, &["remote", "add", "origin", &format!("https://github.com/{repo}.git")]).unwrap();
    dir
}

/// Invocations the harness's stand-in CLI recorded in its folder.
fn calls(dir: &Path) -> Vec<String> {
    std::fs::read_to_string(dir.join("calls")).unwrap_or_default().lines().map(str::to_owned).collect()
}

fn receipts(st: &AppState, id: &str) -> Vec<Item> {
    st.store.items(id, None).unwrap().into_iter()
        .filter(|i| i.kind == "system" && i.data.as_ref().is_some_and(|d| d.get("codex_receipt").is_some())).collect()
}

/// A queued worker with no session of its own, on files nobody else declares.
fn candidate(st: &AppState, project: &str, account: &str) -> Thread {
    let t = st.store.insert_thread(project, "Next", "Next task", "claude", account, None,
        "edit_in_worktree", "user", "worker", true).unwrap();
    dispatch::attach(&st.store, &t, &json!({"files":["next/only"]})).unwrap();
    st.store.conn().execute("UPDATE threads SET status='queued' WHERE id=?1", [&t.id]).unwrap();
    st.store.thread(&t.id).unwrap()
}

/// What the planner says about `next`: why it is held, and where the project's slots went.
fn capacity(st: &AppState, next: &Thread) -> (Option<String>, Value) {
    let next = st.store.thread(&next.id).unwrap();
    let plan = dispatch::snapshot(st, &next).unwrap().expect("a planned project");
    (dispatch::hold(st, &next).unwrap(), plan["capacity"].clone())
}

fn uncertain(st: &AppState, next: &Thread) -> Vec<i64> {
    capacity(st, next).1["uncertain_workers"].as_array().unwrap().iter().map(|n| n.as_i64().unwrap()).collect()
}

/// Move every saved time of this worker's monitor `minutes` into the past. The record itself is
/// the one the real stream reader wrote: only its clock is changed.
fn age(st: &AppState, id: &str, minutes: i64) {
    let by = minutes * MINUTE;
    let c = st.store.conn();
    let raw: String = c.query_row("SELECT cloud_monitor FROM threads WHERE id=?1", [id], |r| r.get(0)).unwrap();
    let mut m: Value = serde_json::from_str(&raw).unwrap();
    for key in ["since", "last_event", "last_activity", "last_check", "last_busy", "transport_error"] {
        if let Some(at) = m[key].as_i64() { m[key] = json!(at - by); }
    }
    for key in ["at", "last_progress"] {
        if let Some(at) = m["disconnect"][key].as_i64() { m["disconnect"][key] = json!(at - by); }
    }
    c.execute("UPDATE threads SET cloud_monitor=?2,updated_at=updated_at-?3 WHERE id=?1",
        rusqlite::params![id, m.to_string(), by]).unwrap();
}

/// Wait until the live monitor has announced the loss and stopped writing. The tests read and
/// back-date its saved record next, which must not race its last writes (the notice, and the
/// quiet warning of a task that was started long ago).
async fn settled(st: &AppState, id: &str) {
    let state = || {
        let monitor: Option<String> = st.store.conn().query_row("SELECT cloud_monitor FROM threads WHERE id=?1", [id], |r| r.get(0)).unwrap();
        let items = st.store.items(id, None).unwrap();
        (monitor, items.len(), items.iter().any(|i| i.text.starts_with("No live cloud stream")))
    };
    until("the loss notice", LIMIT, || state().2.then_some(())).await;
    let (mut last, mut quiet) = (state(), 0);
    while quiet < 8 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let now = state();
        quiet = if now == last { quiet + 1 } else { 0 };
        last = now;
    }
}

/// The old process is gone: end its monitor task, which a test cannot kill, and put the worker's
/// saved row back exactly as that process last wrote it.
async fn end_process(st: &AppState, id: &str) {
    let saved: (String, Option<String>, Option<String>, Option<i64>) = st.store.conn().query_row(
        "SELECT status,error,cloud_monitor,updated_at FROM threads WHERE id=?1", [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).unwrap();
    stop_monitor(st, id).await;
    st.store.conn().execute("UPDATE threads SET status=?2,error=?3,cloud_monitor=?4,updated_at=?5 WHERE id=?1",
        rusqlite::params![id, saved.0, saved.1, saved.2, saved.3]).unwrap();
    *st.status_tx.lock().unwrap() = None;
}

async fn stop_monitor(st: &AppState, id: &str) {
    let _ = stop(st, id).await;
    until("the monitor to stop", LIMIT, || None::<()>.or_else(|| {
        st.workers.try_lock().ok().filter(|w| !w.contains_key(id)).map(|_| ())
    })).await;
}

// ---- a Codex cloud worker that edits: T498, T499 and T500 ----

/// One Codex cloud worker whose task already exists, in a project limited to one slot, and a
/// queued worker waiting for that slot.
struct Cloud {
    dir: tempfile::TempDir,
    st: Arc<AppState>,
    id: String,
    next: Thread,
}

impl Cloud {
    fn new() -> Self {
        let (dir, st, _sink, _events, project) = super::super::tests::setup(true);
        let mut input = project_input(&project);
        input.github_repo = Some("org/demo".into());
        let project = update_project(&st, &project.id, input).unwrap();
        let accounts = st.store.accounts().unwrap();
        let codex = accounts.iter().find(|a| a.kind == BackendKind::Codex).unwrap();
        let claude = accounts.iter().find(|a| a.kind == BackendKind::Claude).unwrap();
        let t = st.store.insert_thread(&project.id, "Worker", "task", "codex", &codex.id, None,
            "edit_in_worktree", "user", "worker", true).unwrap();
        st.store.reserve_branch(&t.id, &project, "codex/work", "main").unwrap();
        st.store.set_thread_cloud(&t.id, None, "codex/work", "main").unwrap();
        st.store.set_thread_started(&t.id).unwrap();
        st.store.begin_cloud_dispatch(&t.id).unwrap();
        st.store.pin_codex_session(&t.id, t.generation, "cloud-thread-1").unwrap();
        launcher_folder(dir.path(), "org/demo");
        crate::orchestration::ipc::set_state(&st, json!({"scope":"project","project_id":project.id,
            "policy":{"max_parallel":1}})).unwrap();
        let next = candidate(&st, &project.id, &claude.id);
        Self { dir, st, id: t.id, next }
    }

    fn cwd(&self) -> PathBuf {
        self.dir.path().join("launcher")
    }

    fn launch(&self, st: &AppState, program: &str) -> CloudLaunch {
        let t = st.store.thread(&self.id).unwrap();
        CloudLaunch { program: fake(program), account: st.store.account(t.account_id.as_deref().unwrap()).unwrap(),
            cwd: self.cwd(), env: None, model: None }
    }

    async fn monitor(&self, program: &str, prompt: Option<&str>) {
        let t = self.thread();
        spawn_cloud(self.st.clone(), self.st.sink(), self.id.clone(), t.generation, self.launch(&self.st, program),
            prompt.map(Into::into), false).await.unwrap();
    }

    fn thread(&self) -> Thread {
        self.st.store.thread(&self.id).unwrap()
    }

    fn find(&self, text: &str) -> Option<Item> {
        self.st.store.items(&self.id, None).unwrap().into_iter().find(|i| i.kind == "user" && i.text == text)
    }

    fn row(&self, text: &str) -> Item {
        self.find(text).unwrap_or_else(|| panic!("no message {text}"))
    }

    async fn wait(&self, what: &str, done: impl Fn(&Self) -> bool) {
        until(what, LIMIT, || done(self).then_some(())).await;
    }

    /// Council is gone: a new process opens the database as the old one left it.
    fn restart(&self, n: usize) -> Arc<AppState> {
        let path = self.dir.path().join(format!("restart-{n}.sqlite"));
        self.st.store.snapshot_to(&path).unwrap();
        self.reopen(&path)
    }

    fn reopen(&self, path: &Path) -> Arc<AppState> {
        let settings = crate::settings::Settings { resume_after_restart: true, ..Default::default() };
        Arc::new(AppState::new(crate::paths::Paths::under(self.dir.path()), Store::open(path).unwrap(), settings))
    }
}

/// The incident, on a worker that edits: the stream is lost after Codex acknowledged the turn,
/// then Council restarts, twice. T498's cause, T499's receipt and T500's reservation all describe
/// the same turn, nothing is sent again, and the slot comes back only with a known outcome.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn t503_interrupted_turn_keeps_cause_receipt_and_reservation_across_restarts() {
    let f = Cloud::new();

    // Transport interruption after the receipt: T498's stand-in closes the stream with no result.
    f.monitor(DISCONNECT_FAKE, Some("d498-eof")).await;
    f.wait("the message to be uncertain", |f| f.find("d498-eof").is_some_and(|i| i.status.as_deref() == Some("cloud_uncertain"))).await;
    f.wait("the cause", |f| f.thread().cloud_monitor.is_some_and(|m| m.disconnect.is_some())).await;
    // The record is compared across restarts below, so read it only once its notice is written.
    settled(&f.st, &f.id).await;
    let row = f.row("d498-eof");
    let lost = f.thread();
    let m = lost.cloud_monitor.clone().unwrap();
    let cause = m.disconnect.clone().unwrap();
    assert_eq!(cause.cause, Cause::EofWithoutTerminal);
    assert_eq!((cause.turn.as_ref(), cause.item.as_ref()), (m.receipt_turn.as_ref(), Some(&row.id)));
    assert_eq!(cause.task.as_deref(), Some("cloud-thread-1"));
    assert_eq!((lost.status.as_str(), m.state.as_str(), m.disconnected), ("working", "unknown", true));

    // T500: the outcome is unknown, so the worker keeps its slot and is named as uncertain.
    let (hold, cap) = capacity(&f.st, &f.next);
    assert_eq!(hold.as_deref(), Some("parallel_limit"));
    assert_eq!((&cap["uncertain"], &cap["confirmed"], &cap["uncertain_workers"]), (&json!(1), &json!(0), &json!([lost.number])));

    // First restart. The saved cause is read back by a build that has all four changes.
    let st1 = f.restart(1);
    stop_monitor(&f.st, &f.id).await;
    assert!(st1.store.mark_threads_interrupted().unwrap().contains(&f.id));
    let t1 = st1.store.thread(&f.id).unwrap();
    assert!(t1.codex_interrupted() && t1.codex_recovery_held());
    assert_eq!(t1.cloud_monitor.as_ref().unwrap().disconnect, Some(cause.clone()), "T498's record survives the restart");
    assert_eq!(uncertain(&st1, &f.next), [lost.number], "interrupted, still reserved");

    // T499 keeps the receipt before the first claim erases it. It names T498's turn and row.
    let (report, results) = mpsc::unbounded_channel::<Thread>();
    let summary = recovery::notify(st1.clone(), st1.sink(), results);
    let kept = receipts(&st1, &f.id);
    assert_eq!(kept.len(), 1, "one receipt for the interrupted turn");
    let receipt = &kept[0].data.as_ref().unwrap()["codex_receipt"];
    assert_eq!(receipt["turn"], json!(cause.turn), "the receipt and the cause are the same turn");
    assert_eq!(receipt["item"], json!(row.id));
    assert_eq!((&receipt["session"], &receipt["generation"]), (&json!("cloud-thread-1"), &json!(lost.generation)));
    assert!(kept[0].text.contains("will not send the message again"), "{}", kept[0].text);
    assert!(kept[0].text.contains("d498-eof"), "{}", kept[0].text);
    // Characterization, see README "Observations": the stream was already detached when Council
    // closed, so the receipt does not say that the turn had started, although T498 saw it start.
    assert_eq!(receipt["started"], json!(false));
    // The first start claims the worker and dies before its recovery window ends.
    let claimed = st1.store.begin_codex_recovery(&t1, crate::store::now_ms() - 60_000).unwrap();
    let cm = claimed.cloud_monitor.as_ref().unwrap();
    assert!(cm.receipt_turn.is_none() && cm.receipt_item.is_none(), "the claim erases the monitor's receipt");
    assert_eq!(cm.disconnect, Some(cause.clone()), "and keeps the cause");
    assert_eq!(uncertain(&st1, &f.next), [lost.number], "a restored observer proves nothing");
    drop((report, summary));

    // Second restart: nothing is written twice, the expired hold is retired, and no CLI runs.
    let path = f.dir.path().join("restart-2.sqlite");
    st1.store.snapshot_to(&path).unwrap();
    let st2 = f.reopen(&path);
    st2.store.mark_threads_interrupted().unwrap();
    let (report, results) = mpsc::unbounded_channel();
    let summary = recovery::notify(st2.clone(), st2.sink(), results);
    assert_eq!(receipts(&st2, &f.id), kept);
    let target = st2.store.thread(&f.id).unwrap();
    spawn_bound_cloud(st2.clone(), st2.sink(), &target, f.launch(&st2, RECOVERY_FAKE), None, CloudStart::Recovery(report)).await.unwrap();
    tokio::time::timeout(Duration::from_secs(10), summary).await.expect("the restart summary");
    let stopped = st2.store.thread(&f.id).unwrap();
    assert_eq!(stopped.status, "stopped");
    assert_eq!(stopped.cloud_status.as_ref().unwrap().recovery, "timed_out");
    assert_eq!(stopped.cloud_monitor.as_ref().unwrap().disconnect, Some(cause.clone()));
    assert!(calls(&f.cwd()).is_empty(), "recovery ran the CLI: {:?}", calls(&f.cwd()));
    assert_eq!(receipts(&st2, &f.id), kept);
    assert_eq!(st2.store.item(&row.id).unwrap().status.as_deref(), Some("cloud_uncertain"), "never resent, never settled");
    assert_eq!(st2.store.items(&f.id, None).unwrap().iter().filter(|i| i.kind == "note").count(), 1, "one restart note");
    // Preservation of the unknown reservation: stopped and timed out is still not an outcome.
    let (hold, cap) = capacity(&st2, &f.next);
    assert_eq!(hold.as_deref(), Some("parallel_limit"));
    assert_eq!((&cap["uncertain"], &cap["uncertain_workers"], &cap["limit"]), (&json!(1), &json!([lost.number]), &Value::Null));
    let plan = dispatch::snapshot(&st2, &st2.store.thread(&f.next.id).unwrap()).unwrap().unwrap();
    let block = plan["blocked"].as_array().unwrap().iter().find(|b| b["id"] == f.next.id).unwrap();
    assert_eq!(block["capacity"]["limit"], "project_cap");
    assert!(block["capacity"]["action"].as_str().unwrap().contains("can't see whether the uncertain workers finished"));

    // Legitimate release: the user checks the task, acknowledges the message without resending,
    // restores the monitor and sends a follow-up. Its verified completion frees the slot.
    let manual = st2.store.thread(&f.id).unwrap();
    spawn_cloud(st2.clone(), st2.sink(), f.id.clone(), manual.generation, f.launch(&st2, RECOVERY_FAKE), None, false).await.unwrap();
    until("the restored monitor", LIMIT, || (st2.store.thread(&f.id).unwrap().status == "working").then_some(())).await;
    assert_eq!(uncertain(&st2, &f.next), [lost.number], "restoring a monitor releases nothing");
    assert!(calls(&f.cwd()).is_empty(), "restoring sent something");
    let generation = st2.store.thread(&f.id).unwrap().generation;
    recover_cloud(&st2, &st2.sink(), &f.id, generation, &row.id, "cloud_uncertain").await.unwrap();
    send(st2.clone(), st2.sink(), &f.id, "c503-finish", "Council").await.unwrap();
    until("the follow-up to complete", LIMIT, || {
        let t = st2.store.thread(&f.id).unwrap();
        (t.status == "idle" && t.cloud_monitor.is_some_and(|m| m.state == "completed")).then_some(())
    }).await;
    let done = st2.store.thread(&f.id).unwrap();
    assert_eq!(done.cloud_monitor.as_ref().unwrap().disconnect, None, "the new turn ends the old cause");
    assert_eq!(calls(&f.cwd()), ["cloud-thread-1 c503-finish"], "exactly the one message the user sent");
    let (hold, cap) = capacity(&st2, &f.next);
    assert_eq!((hold, &cap["uncertain"], &cap["confirmed"]), (None, &json!(0), &json!(0)), "released by a known outcome");
    assert_eq!(receipts(&st2, &f.id), kept, "the receipt stays in the timeline");
    stop_monitor(&st2, &f.id).await;
    assert!(!is_running(&st2, &f.id).await);
}

/// The loss is announced once, however Council comes back: T499's restart summary and recovery
/// monitor, then a monitor the user restores. The record itself remembers its notice (T498 from
/// 41e120c on), which the control at the end shows by clearing that mark in the saved record.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn t503_loss_notice_is_written_once_across_recovery_restarts() {
    let f = Cloud::new();
    let notices = |st: &AppState| st.store.items(&f.id, None).unwrap().into_iter()
        .filter(|i| i.text.starts_with("No live cloud stream")).collect::<Vec<_>>();
    f.monitor(DISCONNECT_FAKE, Some("d498-eof")).await;
    f.wait("the message to be uncertain", |f| f.find("d498-eof").is_some_and(|i| i.status.as_deref() == Some("cloud_uncertain"))).await;
    settled(&f.st, &f.id).await;
    let cause = f.thread().cloud_monitor.unwrap().disconnect.unwrap();
    let first = notices(&f.st);
    assert_eq!(first.len(), 1, "one notice for the loss");
    assert_eq!(first[0].data, Some(json!({"disconnect": cause})), "it carries the record");
    assert_eq!(serde_json::to_value(&cause).unwrap()["noticed"], json!(true), "the record remembers its notice");
    assert!(!first[0].text.contains("d498-eof") && !first[0].text.contains("cloud-thread-1"), "{}", first[0].text);

    // Restart one: T499 keeps the receipt and claims the worker, then that process dies too.
    let st1 = f.restart(1);
    stop_monitor(&f.st, &f.id).await;
    st1.store.mark_threads_interrupted().unwrap();
    let (report, results) = mpsc::unbounded_channel::<Thread>();
    let summary = recovery::notify(st1.clone(), st1.sink(), results);
    let t1 = st1.store.thread(&f.id).unwrap();
    st1.store.begin_codex_recovery(&t1, crate::store::now_ms() - 60_000).unwrap();
    drop((report, summary));
    assert_eq!(notices(&st1), first);

    // Restart two: the recovery monitor runs on the saved record and retires the expired hold.
    let path = f.dir.path().join("restart-2.sqlite");
    st1.store.snapshot_to(&path).unwrap();
    let st2 = f.reopen(&path);
    st2.store.mark_threads_interrupted().unwrap();
    let (report, results) = mpsc::unbounded_channel();
    let summary = recovery::notify(st2.clone(), st2.sink(), results);
    let target = st2.store.thread(&f.id).unwrap();
    spawn_bound_cloud(st2.clone(), st2.sink(), &target, f.launch(&st2, RECOVERY_FAKE), None, CloudStart::Recovery(report)).await.unwrap();
    tokio::time::timeout(Duration::from_secs(10), summary).await.expect("the restart summary");
    assert_eq!(st2.store.thread(&f.id).unwrap().status, "stopped");
    assert_eq!(notices(&st2), first, "the recovery monitor repeats nothing");

    // The user restores the monitor, twice. The loss is the same one.
    let restore = || async {
        let t = st2.store.thread(&f.id).unwrap();
        spawn_cloud(st2.clone(), st2.sink(), f.id.clone(), t.generation, f.launch(&st2, RECOVERY_FAKE), None, false).await.unwrap();
        until("the restored monitor", LIMIT, || (st2.store.thread(&f.id).unwrap().status == "working").then_some(())).await;
        settled(&st2, &f.id).await;
        stop_monitor(&st2, &f.id).await;
    };
    for _ in 0..2 {
        restore().await;
        assert_eq!(notices(&st2), first, "a restored monitor repeats nothing");
    }
    assert_eq!(st2.store.thread(&f.id).unwrap().cloud_monitor.unwrap().disconnect, Some(cause.clone()));
    assert!(calls(&f.cwd()).is_empty(), "something was sent: {:?}", calls(&f.cwd()));

    // Control: it is the mark in the record that holds the notice back. Without it, as when
    // Council closed between storing the record and writing the notice, a restore writes it, once.
    let raw: String = st2.store.conn().query_row("SELECT cloud_monitor FROM threads WHERE id=?1", [&f.id], |r| r.get(0)).unwrap();
    let mut m: Value = serde_json::from_str(&raw).unwrap();
    m["disconnect"].as_object_mut().unwrap().remove("noticed");
    st2.store.conn().execute("UPDATE threads SET cloud_monitor=?2 WHERE id=?1", rusqlite::params![f.id, m.to_string()]).unwrap();
    for _ in 0..2 {
        st2.store.conn().execute("UPDATE threads SET status='stopped' WHERE id=?1", [&f.id]).unwrap();
        let t = st2.store.thread(&f.id).unwrap();
        spawn_cloud(st2.clone(), st2.sink(), f.id.clone(), t.generation, f.launch(&st2, RECOVERY_FAKE), None, false).await.unwrap();
        until("the late notice", LIMIT, || (notices(&st2).len() == 2).then_some(())).await;
        settled(&st2, &f.id).await;
        stop_monitor(&st2, &f.id).await;
    }
    let all = notices(&st2);
    assert_eq!(all.len(), 2, "the late notice is written once");
    assert_eq!(all[1].data, Some(json!({"disconnect": cause})));
}

/// The other ending: the stream is reported lost, and the same turn completes on it after all.
/// The slot is held while the outcome is unknown and released by the verified result alone.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn t503_same_turn_completion_after_a_lost_stream_releases_the_slot() {
    let f = Cloud::new();
    f.monitor(RECOVERY_FAKE, Some("c503-late")).await;
    f.wait("the cause", |f| f.thread().cloud_monitor.is_some_and(|m| m.disconnect.is_some())).await;
    let lost = f.thread();
    let m = lost.cloud_monitor.clone().unwrap();
    let cause = m.disconnect.clone().unwrap();
    assert_eq!(cause.cause, Cause::StreamError);
    assert_eq!(cause.turn, m.receipt_turn);
    let (hold, cap) = capacity(&f.st, &f.next);
    assert_eq!((hold.as_deref(), &cap["uncertain_workers"]), (Some("parallel_limit"), &json!([lost.number])));

    std::fs::write(f.cwd().join("answer.json"), json!("Late answer").to_string()).unwrap();
    std::fs::write(f.cwd().join("gate"), "").unwrap();
    f.wait("the late result", |f| f.thread().status == "idle").await;
    let t = f.thread();
    let m = t.cloud_monitor.unwrap();
    assert_eq!((m.state.as_str(), m.disconnect, m.transport_error), ("completed", None, Some(cause.at)));
    assert_eq!(f.row("c503-late").status.as_deref(), Some("cloud_sent"));
    let (hold, cap) = capacity(&f.st, &f.next);
    assert_eq!((hold, &cap["uncertain"], &cap["confirmed"]), (None, &json!(0), &json!(0)));
    assert_eq!(calls(&f.cwd()), ["cloud-thread-1 c503-late"]);
    stop_monitor(&f.st, &f.id).await;
}

// ---- a Codex cloud reviewer: T498, T500 and T501 ----

/// T501's rig, with the reviewer's stream really lost by the stand-in CLI.
struct Lost {
    f: CloudReview,
    cwd: PathBuf,
    next: Thread,
}

impl Lost {
    async fn new() -> Self {
        let f = CloudReview::new().await;
        let cwd = launcher_folder(f.r._root.path(), "example/failures");
        let next = candidate(f.r.st(), &f.r.project.id, &f.r.author.id);
        Self { f, cwd, next }
    }

    fn st(&self) -> &Arc<AppState> {
        self.f.r.st()
    }

    /// Start one follow-up turn of the reviewer through the real monitor. Returns once the
    /// launcher has run.
    async fn launch(&self, reviewer: &str, prompt: &str) {
        let st = self.st();
        let t = st.store.thread(reviewer).unwrap();
        let launch = CloudLaunch { program: fake(RECOVERY_FAKE), account: st.store.account(t.account_id.as_deref().unwrap()).unwrap(),
            cwd: self.cwd.clone(), env: None, model: None };
        // Model routing is not part of this incident and the rig has no model registry, so the
        // review task's routing facts are set aside until the launcher has been started.
        let facts: String = st.store.conn().query_row("SELECT body FROM orchestration_tasks WHERE id=?1", [reviewer], |r| r.get(0)).unwrap();
        st.store.conn().execute("UPDATE orchestration_tasks SET body='{}' WHERE id=?1", [reviewer]).unwrap();
        let before = calls(&self.cwd).len();
        let started = spawn_cloud(st.clone(), st.sink(), reviewer.into(), t.generation, launch, Some(prompt.into()), false).await;
        let launched = tokio::time::timeout(Duration::from_secs(20), async {
            while started.is_ok() && calls(&self.cwd).len() == before { tokio::time::sleep(Duration::from_millis(5)).await; }
        }).await;
        st.store.conn().execute("UPDATE orchestration_tasks SET body=?2 WHERE id=?1", [reviewer, facts.as_str()]).unwrap();
        started.unwrap();
        launched.unwrap_or_else(|_| panic!("the launcher never ran: {:?}", st.store.thread(reviewer).unwrap().error));
    }

    /// Send the reviewer one follow-up turn whose stream the stand-in CLI loses.
    async fn turn(&self, reviewer: &str, prompt: &str) {
        let st = self.st();
        // The rig's reviewer is a stored record that claims a lost stream. Clear that claim, so
        // every loss below is one the stream reader itself recorded.
        st.store.conn().execute("UPDATE threads SET status='idle',cloud_monitor=NULL WHERE id=?1", [reviewer]).unwrap();
        self.launch(reviewer, prompt).await;
        until("the reviewer's stream to be lost", LIMIT, || {
            st.store.thread(reviewer).unwrap().cloud_monitor.and_then(|m| m.disconnect).map(|_| ())
        }).await;
        settled(st, reviewer).await;
    }

    /// What the worker's own timeline says about lost reviews.
    fn said(&self) -> usize {
        self.st().store.items(&self.f.worker, None).unwrap().iter().filter(|i| i.text.contains("Its outcome is unknown")).count()
    }

    fn reviewer(&self) -> Thread {
        self.st().store.thread(&self.f.reviewer).unwrap()
    }

    /// The lost review left everything as it was: nothing sent, retired, replaced or passed.
    fn assert_untouched(&self, sent: &[String], items: usize) {
        let store = &self.st().store;
        assert_eq!(calls(&self.cwd), sent, "the reviewer was contacted");
        assert_eq!(store.items(&self.f.reviewer, None).unwrap().len(), items, "the reviewer's timeline changed");
        assert_eq!(self.f.r.reviewers_of(&self.f.worker).len(), 1, "no second reviewer");
        assert!(self.f.r.actions(&self.f.reviewer).is_empty(), "{:?}", self.f.r.actions(&self.f.reviewer));
        assert_ne!(self.f.r.status(&self.f.reviewer), "done");
        let worker = store.thread(&self.f.worker).unwrap();
        assert_eq!(worker.status, "idle", "unknown is not a pass");
        assert!(worker.branch.is_some() && Path::new(worker.worktree_path.as_deref().unwrap()).exists());
        let actions = self.f.r.actions(&self.f.worker);
        assert!(!actions.iter().any(|a| matches!(a.as_str(), "escalate" | "done" | "correct")), "{actions:?}");
        self.f.r.assert_everything_kept();
    }
}

/// A reviewer's stream is lost after the receipt. It is reported once, keeps its reservation, is
/// never contacted, and when the same turn completes after all its pass counts and frees it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn t503_lost_reviewer_is_reported_once_then_its_same_turn_pass_counts() {
    let l = Lost::new().await;
    let f = &l.f;
    l.turn(&f.reviewer, "c503-late").await;
    let r = l.reviewer();
    let m = r.cloud_monitor.clone().unwrap();
    let cause = m.disconnect.clone().unwrap();
    assert_eq!((cause.cause, cause.task.as_deref(), &cause.turn), (Cause::StreamError, Some("cloud-review-1"), &m.receipt_turn));
    assert_eq!((r.status.as_str(), m.disconnected), ("working", true));
    let sent = calls(&l.cwd);
    assert_eq!(sent, ["cloud-review-1 c503-late"]);
    let items = l.st().store.items(&f.reviewer, None).unwrap().len();

    // Within its time nothing is reported, and it holds its reservation as uncertain (T500).
    f.tick().await;
    assert!(f.told().is_empty(), "{:?}", f.told());
    assert!(uncertain(l.st(), &l.next).contains(&r.number));

    // 46 minutes without a sign (the saved times are back-dated; see the module comment).
    age(l.st(), &f.reviewer, 46);
    tokio::join!(f.tick(), f.tick());
    f.tick().await;
    let told = f.told();
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].contains(&f.head[..8]) && told[0].contains("cloud-review-1") && told[0].contains("neither a pass nor a fail"), "{told:?}");
    assert_eq!(f.lost_actions(), [(f.head.clone(), format!("lost-review:{}:{}", f.reviewer, r.generation))]);
    l.assert_untouched(&sent, items);
    assert!(uncertain(l.st(), &l.next).contains(&r.number), "a report releases nothing");
    assert_eq!(l.reviewer().cloud_monitor.unwrap().disconnect.map(|d| d.cause), Some(Cause::StreamError));

    // The same turn completes on the same stream with a verdict for the same head.
    let answer = format!("Checked it.\nCOUNCIL_VERDICT: PASS {}", f.head);
    std::fs::write(l.cwd.join("answer.json"), json!(answer).to_string()).unwrap();
    std::fs::write(l.cwd.join("gate"), "").unwrap();
    until("the worker to be done", LIMIT, || (f.r.status(&f.worker) == "done").then_some(())).await;
    until("the reviewer to be done", LIMIT, || (f.r.status(&f.reviewer) == "done").then_some(())).await;
    let m = l.reviewer().cloud_monitor.unwrap();
    assert_eq!((m.state.as_str(), m.disconnect), ("completed", None));
    assert_eq!(f.told().len(), 1, "a late pass adds no report");
    assert_eq!(f.r.reviewers_of(&f.worker).len(), 1);
    assert_eq!(calls(&l.cwd), sent, "nothing was sent to get the verdict");
    assert!(uncertain(l.st(), &l.next).is_empty(), "{:?}", capacity(l.st(), &l.next));
    f.r.assert_everything_kept();
}

/// The lost review is reported once across a restart and a restored monitor. When the worker
/// then moves to a new head, the old review is neither reported again nor counted, and the new
/// head is reviewed on its own.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn t503_restart_does_not_repeat_the_report_and_a_new_head_is_reviewed_on_its_own() {
    let l = Lost::new().await;
    let f = &l.f;
    l.turn(&f.reviewer, "c503-lost-eof").await;
    let r = l.reviewer();
    let sent = calls(&l.cwd);
    age(l.st(), &f.reviewer, 46);
    let cause = l.reviewer().cloud_monitor.unwrap().disconnect.unwrap();
    assert_eq!((cause.cause, cause.task.as_deref()), (Cause::EofWithoutTerminal, Some("cloud-review-1")));
    f.tick().await;
    assert_eq!(f.told().len(), 1, "{:?} {:?}", l.reviewer().cloud_monitor, cause);
    assert_eq!(f.lost_actions(), [(f.head.clone(), format!("lost-review:{}:{}", f.reviewer, r.generation))]);
    // Council exits. Ending the old monitor must not look like someone stopping it just now,
    // which would give the review another 45 minutes and make the checks below prove nothing.
    let saved = l.reviewer();
    end_process(l.st(), &f.reviewer).await;
    assert_eq!((l.reviewer().updated_at, l.reviewer().cloud_monitor), (saved.updated_at, saved.cloud_monitor.clone()));
    let items = l.st().store.items(&f.reviewer, None).unwrap().len();

    // A fresh process opens the same database.
    let root = f.r._root.path();
    let h2 = host(root, &root.join("council.db"), &root.join("claude"));
    h2.st.settings.write().unwrap().cloud_first = false;
    assert!(h2.st.store.mark_threads_interrupted().unwrap().contains(&f.reviewer));
    let stopped = h2.st.store.thread(&f.reviewer).unwrap();
    assert_eq!(stopped.status, "stopped");
    assert_eq!(stopped.cloud_monitor.as_ref().unwrap().disconnect, Some(cause.clone()));
    let (report, results) = mpsc::unbounded_channel::<Thread>();
    let summary = recovery::notify(h2.st.clone(), h2.st.sink(), results);
    drop(report);
    tokio::time::timeout(Duration::from_secs(10), summary).await.expect("the restart summary");
    for _ in 0..2 {
        heartbeat::tick(&h2.st, &h2.st.sink(), crate::store::now_ms(), false).await;
    }
    assert_eq!(f.told().len(), 1, "a restart is not a new loss");
    // Characterization, see README "Observations": a read-only reviewer gets no interruption
    // marker at startup, so T499 keeps no receipt for it and T500 stops counting it.
    assert!(!stopped.codex_interrupted() && !stopped.codex_recovery_held());
    assert!(receipts(&h2.st, &f.reviewer).is_empty());
    assert!(!uncertain(&h2.st, &l.next).contains(&r.number));

    // Its monitor is restored under a new generation: still the same lost turn.
    let restored = h2.st.store.begin_codex_run(&f.reviewer, stopped.account_id.as_deref().unwrap(), stopped.generation, false).unwrap();
    assert_eq!(restored.generation, stopped.generation + 1);
    assert_eq!(restored.cloud_monitor.as_ref().unwrap().disconnect, Some(cause.clone()));
    heartbeat::tick(&h2.st, &h2.st.sink(), crate::store::now_ms(), false).await;
    assert_eq!(f.told().len(), 1, "the same lost turn under a new monitor");
    assert_eq!(f.lost_actions().len(), 1);
    l.assert_untouched(&sent, items);
    // Every sign of the task is still more than 45 minutes old after the restart and the restore.
    let overdue = crate::store::now_ms() - 45 * MINUTE;
    let now = h2.st.store.thread(&f.reviewer).unwrap();
    let m = now.cloud_monitor.as_ref().unwrap();
    let signs = [Some(m.since), m.last_event, m.last_activity, m.last_check, m.last_busy, m.transport_error];
    assert!(signs.iter().flatten().all(|at| *at <= overdue), "{m:?}");
    assert!(now.status != "stopped" || now.updated_at.is_none_or(|at| at <= overdue), "{:?}", now.updated_at);
    // Control: the review is still due, and only the record of the report holds a second one
    // back. With that record taken away, the very next pass reports it again.
    h2.st.store.conn().execute("DELETE FROM autopilot_actions WHERE action LIKE 'lost-review:%'", []).unwrap();
    heartbeat::tick(&h2.st, &h2.st.sink(), crate::store::now_ms(), false).await;
    assert_eq!(f.told().len(), 2, "control: without its record the report is made again");
    heartbeat::tick(&h2.st, &h2.st.sink(), crate::store::now_ms(), false).await;
    assert_eq!(f.told().len(), 2);

    // The worker commits again. The first process is the one whose fake CLIs are running, so it
    // drives the new head: its own reviewer passes it, whatever became of the old review.
    let h1 = f.r.st();
    crate::projects::start_supervisor(h1.clone());
    let wt = h1.store.thread(&f.worker).unwrap().worktree_path.unwrap();
    git::git(Path::new(&wt), &["-c", "user.name=F", "-c", "user.email=f@example.invalid", "commit", "--allow-empty", "-qm", "more"]).unwrap();
    let log = Mutex::new(vec![]);
    f.r.drive("the new head to pass", true, &mut pass, &log, |r| r.status(&f.worker) == "done").await;
    let log = log.lock().unwrap();
    assert_eq!(log.len(), 1);
    assert_ne!(log[0].sha, f.head);
    assert_eq!(f.told().len(), 2, "the superseded head is not reported again");
    assert!(f.lost_actions().iter().all(|(sha, _)| *sha == f.head), "{:?}", f.lost_actions());
    assert_eq!(calls(&l.cwd), sent, "the old reviewer was never contacted");
    f.r.assert_everything_kept();
}

/// Two workers each wait for a reviewer whose stream was lost: one report for each, naming its
/// own task, however many passes run.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn t503_each_lost_reviewer_is_reported_exactly_once() {
    let mut l = Lost::new().await;
    // A second finished worker with its own acknowledged cloud reviewer, as the rig builds the first.
    let st = l.st().clone();
    st.settings.write().unwrap().autonomous_handoffs = false;
    let second = l.f.r.spawn("Lexer", "Implement the lexer.", &[]).await;
    until("the second worker to finish", LIMIT, || (l.f.r.status(&second) == "idle").then_some(())).await;
    let head2 = current_head(&st, &st.store.thread(&second).unwrap()).await.unwrap();
    let first = l.reviewer();
    let review2 = st.store.insert_thread(&l.f.r.project.id, "Review: Lexer", "Review it.", "codex", first.account_id.as_deref().unwrap(),
        None, "read_only", autopilot::ORIGIN, "worker", true).unwrap();
    st.store.reserve_branch(&review2.id, &l.f.r.project, "codex/review-2", "main").unwrap();
    st.store.set_thread_cloud(&review2.id, None, "codex/review-2", "main").unwrap();
    st.store.set_thread_started(&review2.id).unwrap();
    st.store.begin_cloud_dispatch(&review2.id).unwrap();
    st.store.pin_codex_session(&review2.id, 0, "cloud-review-2").unwrap();
    st.settings.write().unwrap().autonomous_handoffs = true;
    autopilot::sync_enabled(&st);
    autopilot::history(&st, &second).unwrap();
    let old = crate::store::now_ms() - 200 * MINUTE;
    {
        let c = st.store.conn();
        c.execute("UPDATE autopilot_actions SET created_at=?1 WHERE action='enabled_since'", [old]).unwrap();
        c.execute("INSERT INTO autopilot_actions(thread_id,sha,action,detail,created_at,completed) VALUES(?1,?2,'review:1',?3,?4,1)",
            rusqlite::params![second, head2, review2.id, old]).unwrap();
        c.execute("UPDATE threads SET generation=1,started_at=?2,updated_at=?2 WHERE id=?1", rusqlite::params![review2.id, old]).unwrap();
        c.execute("INSERT OR REPLACE INTO orchestration_tasks(id,body) VALUES(?1,?2)",
            rusqlite::params![review2.id, json!({"task_kind":"review","review_of":second}).to_string()]).unwrap();
    }

    l.turn(&l.f.reviewer, "c503-lost-eof").await;
    l.turn(&review2.id, "c503-lost-eof").await;
    let sent = calls(&l.cwd);
    assert_eq!(sent, ["cloud-review-1 c503-lost-eof", "cloud-review-2 c503-lost-eof"]);
    l.f.tick().await;
    assert!(l.f.told().is_empty(), "both within their time: {:?}", l.f.told());
    let numbers = [st.store.thread(&l.f.reviewer).unwrap().number, st.store.thread(&review2.id).unwrap().number];
    let held = uncertain(&st, &l.next);
    assert!(numbers.iter().all(|n| held.contains(n)), "{held:?}");

    // Only the first is overdue.
    age(&st, &l.f.reviewer, 46);
    l.f.tick().await;
    l.f.tick().await;
    let told = l.f.told();
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].contains("cloud-review-1") && !told[0].contains("cloud-review-2"));

    // Then the second. Concurrent and repeated passes add nothing.
    age(&st, &review2.id, 46);
    tokio::join!(l.f.tick(), l.f.tick());
    l.f.tick().await;
    let told = l.f.told();
    assert_eq!(told.len(), 2, "{told:?}");
    assert_eq!(told.iter().filter(|t| t.contains("cloud-review-1")).count(), 1);
    assert_eq!(told.iter().filter(|t| t.contains("cloud-review-2") && t.contains(&head2[..8])).count(), 1);
    let lost2: Vec<_> = autopilot::history(&st, &second).unwrap().into_iter().filter(|c| c.action.starts_with("lost-review:")).collect();
    assert_eq!((l.f.lost_actions().len(), lost2.len()), (1, 1));
    assert!(lost2[0].action.starts_with(&format!("lost-review:{}:", review2.id)));
    assert_eq!(calls(&l.cwd), sent, "neither reviewer was contacted");
    let held = uncertain(&st, &l.next);
    assert!(numbers.iter().all(|n| held.contains(n)), "both keep their reservations: {held:?}");
    assert_eq!(l.f.r.reviewers_of(&l.f.worker).len() + l.f.r.reviewers_of(&second).len(), 2, "no replacement reviewers");
    l.f.r.assert_everything_kept();
}

fn waiting_notes(st: &AppState, project: &str) -> usize {
    st.pending_notes.lock().unwrap().get(project).map_or(0, |n| n.iter().filter(|n| n.text().contains("Its outcome is unknown")).count())
}

/// Council exits while it reports a really lost review, at each write of the report in turn. The
/// process that starts next reports it exactly once, with the coordinator's note waiting, and
/// later restarts add nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn t503_report_cut_off_at_the_claim_or_note_is_made_once_by_the_next_start() {
    let l = Lost::new().await;
    let f = &l.f;
    l.turn(&f.reviewer, "c503-lost-eof").await;
    let sent = calls(&l.cwd);
    age(l.st(), &f.reviewer, 46);
    let store = &l.st().store;
    // The exit: the write fails, and this process reports nothing more.
    for table in ["thread_items", "coordinator_notes"] {
        store.conn().execute_batch(&format!("CREATE TRIGGER cut AFTER INSERT ON {table} WHEN NEW.text LIKE '%outcome is unknown%' BEGIN SELECT RAISE(ABORT,'exit'); END")).unwrap();
        f.tick().await;
        assert_eq!((f.told().len(), l.said(), f.lost_actions().len()), (0, 0, 0), "cut at {table}: nothing half-written");
        store.conn().execute_batch("DROP TRIGGER cut").unwrap();
    }
    end_process(l.st(), &f.reviewer).await;
    let items = store.items(&f.reviewer, None).unwrap().len();

    // The next start makes the whole report, once.
    let root = f.r._root.path();
    let start = || {
        let h = host(root, &root.join("council.db"), &root.join("claude"));
        h.st.settings.write().unwrap().cloud_first = false;
        h.st.store.mark_threads_interrupted().unwrap();
        h
    };
    let h2 = start();
    for _ in 0..3 {
        heartbeat::tick(&h2.st, &h2.st.sink(), crate::store::now_ms(), false).await;
    }
    assert_eq!((f.told().len(), l.said(), f.lost_actions().len()), (1, 1, 1));
    assert_eq!(waiting_notes(&h2.st, &f.r.project.id), 1, "the coordinator's note waits for it");
    assert!(f.told()[0].contains("cloud-review-1") && f.told()[0].contains(&f.head[..8]));
    l.assert_untouched(&sent, items);

    // Another start right after the report, and a restored monitor: nothing is said again.
    let h3 = start();
    let stopped = h3.st.store.thread(&f.reviewer).unwrap();
    h3.st.store.begin_codex_run(&f.reviewer, stopped.account_id.as_deref().unwrap(), stopped.generation, false).unwrap();
    for _ in 0..3 {
        heartbeat::tick(&h3.st, &h3.st.sink(), crate::store::now_ms(), false).await;
    }
    assert_eq!((f.told().len(), l.said(), f.lost_actions().len()), (1, 1, 1));
    assert_eq!(waiting_notes(&h3.st, &f.r.project.id), 1, "restored once, not doubled");
    l.assert_untouched(&sent, items);
}

/// After the stream is lost, the reviewer's local monitor fails as well (its next start is refused
/// before any launcher runs). The remote turn may still be running, so no second reviewer starts,
/// before or after the report. (A replacement once the provider reports a failure is covered by
/// T501's own test on a stored record, not here.)
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn t503_failed_local_monitor_with_unknown_outcome_is_not_replaced() {
    let l = Lost::new().await;
    let f = &l.f;
    l.turn(&f.reviewer, "c503-lost-eof").await;
    let sent = calls(&l.cwd);
    assert_eq!(sent, ["cloud-review-1 c503-lost-eof"]);
    stop_monitor(l.st(), &f.reviewer).await;

    // The user restores the monitor and acknowledges the lost message without resending it.
    // Then a local failure: their next message is refused by routing (the rig has no model
    // registry), so the monitor fails before any launcher runs.
    let st = l.st();
    let t = l.reviewer();
    let launch = CloudLaunch { program: fake(RECOVERY_FAKE), account: st.store.account(t.account_id.as_deref().unwrap()).unwrap(),
        cwd: l.cwd.clone(), env: None, model: None };
    spawn_cloud(st.clone(), st.sink(), f.reviewer.clone(), t.generation, launch, None, false).await.unwrap();
    until("the restored monitor", LIMIT, || st.workers.try_lock().ok().filter(|w| w.contains_key(&f.reviewer)).map(|_| ())).await;
    settled(st, &f.reviewer).await;
    let lost_row = st.store.items(&f.reviewer, None).unwrap().into_iter().find(|i| i.kind == "user" && i.text == "c503-lost-eof").unwrap();
    assert_eq!(lost_row.status.as_deref(), Some("cloud_uncertain"));
    let generation = l.reviewer().generation;
    recover_cloud(st, &st.sink(), &f.reviewer, generation, &lost_row.id, "cloud_uncertain").await.unwrap();
    let _ = send(st.clone(), st.sink(), &f.reviewer, "c503-again", "Council").await;
    until("the local failure", LIMIT, || (f.r.status(&f.reviewer) == "failed").then_some(())).await;
    until("the monitor to end", LIMIT, || st.workers.try_lock().ok().filter(|w| !w.contains_key(&f.reviewer)).map(|_| ())).await;
    let failed = l.reviewer();
    let m = failed.cloud_monitor.clone().unwrap();
    assert_eq!(failed.status, "failed");
    assert!(m.disconnected && !matches!(m.state.as_str(), "completed" | "failed"), "the remote outcome is still unknown: {m:?}");
    assert_eq!(calls(&l.cwd), sent, "the failure was local");
    let items = st.store.items(&f.reviewer, None).unwrap().len();

    f.tick().await;
    f.tick().await;
    assert!(f.told().is_empty(), "within its time: {:?}", f.told());
    l.assert_untouched(&sent, items);
    age(st, &f.reviewer, 46);
    tokio::join!(f.tick(), f.tick());
    f.tick().await;
    assert_eq!((f.told().len(), l.said()), (1, 1));
    l.assert_untouched(&sent, items);

    assert_eq!(f.r.reviewers_of(&f.worker).len(), 1, "no replacement while the outcome is unknown");
    f.r.assert_everything_kept();
}

/// The worker moves to a new head while the lost review is still out. Its verdict for the old head
/// then arrives on the same stream: it counts for nothing, the reviewer is finished without a
/// reminder or any other prompt, and only the new head is reviewed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn t503_stale_verdict_after_a_head_change_gets_no_reminder() {
    for verdict in ["PASS", "FAIL"] {
        let l = Lost::new().await;
        let f = &l.f;
        l.turn(&f.reviewer, "c503-late").await;
        let sent = calls(&l.cwd);
        age(l.st(), &f.reviewer, 46);
        f.tick().await;
        assert_eq!(f.told().len(), 1, "{verdict}");
        let before: Vec<String> = l.st().store.items(&f.reviewer, None).unwrap().into_iter().map(|i| i.id).collect();

        let wt = l.st().store.thread(&f.worker).unwrap().worktree_path.unwrap();
        git::git(Path::new(&wt), &["-c", "user.name=F", "-c", "user.email=f@example.invalid", "commit", "--allow-empty", "-qm", "more"]).unwrap();
        let answer = format!("Checked it.\nCOUNCIL_VERDICT: {verdict} {}", f.head);
        std::fs::write(l.cwd.join("answer.json"), json!(answer).to_string()).unwrap();
        std::fs::write(l.cwd.join("gate"), "").unwrap();
        until("the stale verdict to arrive", LIMIT, || l.reviewer().cloud_monitor.filter(|m| m.state == "completed").map(|_| ())).await;
        f.tick().await;
        until("the obsolete reviewer to be finished", LIMIT, || (f.r.status(&f.reviewer) == "done").then_some(())).await;

        let log = Mutex::new(vec![]);
        f.r.drive("the new head to pass", true, &mut pass, &log, |r| r.status(&f.worker) == "done").await;
        let log = log.lock().unwrap();
        assert_eq!(log.len(), 1, "{verdict}: only the new head is reviewed");
        assert_ne!(log[0].sha, f.head, "{verdict}");
        // Nothing was said to the old reviewer: its own answer is the only new entry of its timeline.
        let added: Vec<_> = l.st().store.items(&f.reviewer, None).unwrap().into_iter()
            .filter(|i| !before.contains(&i.id) && i.kind != "assistant").map(|i| (i.kind, i.text)).collect();
        assert!(added.iter().all(|(kind, _)| kind != "user"), "{verdict}: {added:?}");
        assert_eq!(calls(&l.cwd), sent, "{verdict}: the old reviewer was contacted");
        assert!(!f.r.actions(&f.reviewer).iter().any(|a| matches!(a.as_str(), "remind" | "resume")), "{verdict}: {:?}", f.r.actions(&f.reviewer));
        assert!(!f.r.actions(&f.worker).contains(&"correct".to_string()), "{verdict}: an old finding was sent back");
        assert_eq!(f.told().len(), 1, "{verdict}: no report for the superseded head");
        f.r.assert_everything_kept();
    }
}
