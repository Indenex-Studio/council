//! One long-running CLI process per worker.
//!
//! * Claude: `claude -p --input-format stream-json …`; messages are lines on stdin, approvals are
//!   `control_request`/`control_response`, Interrupt is a `control_request {subtype: interrupt}`.
//! * Codex: `codex app-server --listen stdio://` (JSON-RPC); `thread/start` or `thread/resume`, then
//!   `turn/start` (idle) or `turn/steer` (mid-turn); approvals are server requests we answer.
//!
//! Local CLI output is stored raw. Cloud transport diagnostics are excluded from history.

use super::cloud_failure::{self, CloudFailure};
use super::codex_progress::{CodexProgress, Observation};
use super::status;
use crate::orchestration::{events, review_host, review_outbox::Launch};
use crate::backends::{claude, codex, BackendEvent, BackendKind, LaunchSpec, Prompt};
use crate::backends::codex::{rejected_busy, stream_error};
use crate::chats::Sink;
use crate::state::AppState;
use crate::store::{now_ms, CloudDisconnectCause as Cause, CloudMonitor, Item, ReceiptBinding, Thread};
use disconnect::Lost;
pub(super) use disconnect::phrase as loss_phrase;
use super::codex_health;
use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

mod disconnect;

#[derive(Debug)]
pub enum Cmd {
    Send(Prompt),
    CloudWake,
    /// Take back Council's question to a lost review and send what it held up.
    CloudRelease,
    /// `remember`: also allow the same thing for the rest of this thread.
    Answer { item_id: String, allow: bool, remember: bool },
    AllowSite { item_id: String, generation: i64, site: String, result: tokio::sync::oneshot::Sender<Result<()>> },
    Interrupt,
    Stop,
}

pub struct Registration {
    generation: i64,
    tx: mpsc::UnboundedSender<Cmd>,
    // Per generation. A queued Stop can otherwise sit behind a wakeup
    // throughout help, launcher preparation and process creation.
    stopped: Arc<StdMutex<bool>>,
}

impl Registration {
    fn new(generation: i64, tx: mpsc::UnboundedSender<Cmd>) -> Self {
        Self { generation, tx, stopped: Default::default() }
    }

    #[cfg(test)]
    pub(crate) fn fixture(generation: i64, tx: mpsc::UnboundedSender<Cmd>) -> Self {
        Self::new(generation, tx)
    }

    pub(super) fn generation(&self) -> i64 {
        self.generation
    }

    pub(super) fn check_generation(&self, generation: i64) -> Result<()> {
        if self.generation != generation {
            bail!("The running seat changed. Refresh before trying again.");
        }
        Ok(())
    }

    pub(super) fn accepts_notes(&self, generation: i64) -> bool {
        self.generation == generation && !self.tx.is_closed()
            && !*self.stopped.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn expire_recovery(&self, st: &AppState, pin: &Thread, now: i64) -> Result<Option<(Thread, Vec<Item>)>> {
        if self.generation != pin.generation { return Ok(None); }
        let mut stopped = self.stopped.lock().unwrap_or_else(|e| e.into_inner());
        if *stopped { return Ok(None); }
        let result = st.store.expire_codex_recovery(pin, now)?;
        if result.is_some() { *stopped = true; }
        Ok(result)
    }

    pub(crate) fn send_for_generation(&self, generation: i64, cmd: Cmd) -> Result<()> {
        self.check_generation(generation)?;
        self.send(cmd)
    }

    pub(super) fn send(&self, cmd: Cmd) -> Result<()> {
        let sent = if matches!(cmd, Cmd::Stop) {
            let mut stopped = self.stopped.lock().unwrap_or_else(|e| e.into_inner());
            *stopped = true;
            self.tx.send(cmd)
        } else {
            self.tx.send(cmd)
        };
        sent.map_err(|_| anyhow::anyhow!("This seat has stopped"))
    }
}

pub type Workers = tokio::sync::Mutex<HashMap<String, Registration>>;

/// While held, no run of this thread can register. Dropping it allows relaunch again.
pub(super) struct Removal<'a> {
    st: &'a AppState,
    id: String,
}

impl Drop for Removal<'_> {
    fn drop(&mut self) {
        self.st.removing.lock().unwrap_or_else(|p| p.into_inner()).remove(&self.id);
    }
}

pub(super) async fn claim_removal<'a>(st: &'a AppState, id: &str) -> Result<Removal<'a>> {
    // A racing launch either registered before this, and must be stopped, or is refused.
    let _entries = st.workers.lock().await;
    if !st.removing.lock().unwrap_or_else(|p| p.into_inner()).insert(id.to_owned()) {
        bail!("This worker is already being removed");
    }
    Ok(Removal { st, id: id.to_owned() })
}

#[cfg(test)]
async fn register(st: &AppState, sink: &Sink, id: &str, account: &str, expected_generation: i64, tx: mpsc::UnboundedSender<Cmd>) -> Result<Thread> {
    register_prepared(st, sink, id, account, expected_generation, tx, None, Run::Local(None)).await
}

#[derive(Clone, Copy)]
enum Run<'a> {
    Local(Option<&'a Thread>),
    Queued,
    Review(&'a Launch),
    CreateCloud,
    /// The flag marks an automatic restore with a persisted deadline.
    Monitor(&'a Thread, bool),
}

struct Prepared<'a>{
    account:&'a crate::backends::Account,
    model:Option<&'a str>,
    effort:Option<&'a str>,
}

fn verify_route(st: &AppState, candidate: &Thread, spec: &Prepared<'_>, local: bool) -> Result<()> {
    if candidate.backend != spec.account.kind.as_str() || candidate.account_id.as_deref() != Some(spec.account.id.as_str()) {
        bail!("Adapter does not match assigned provider and account");
    }
    let route = crate::orchestration::launch(&st.store, &st.settings(), spec.account, Some(&candidate.project_id), Some(&candidate.id), candidate.model.as_deref(), None)?;
    let (model, effort) = if local { (route.model, route.effort) } else { (events::cloud_model(&st.store, candidate, route)?, None) };
    if spec.model != model.as_deref() || spec.effort != effort.as_deref() {
        bail!("Route changed before dispatch");
    }
    Ok(())
}

async fn register_prepared(st: &AppState, sink: &Sink, id: &str, account: &str, expected_generation: i64, tx: mpsc::UnboundedSender<Cmd>, prepared: Option<Prepared<'_>>, run: Run<'_>) -> Result<Thread> {
    let mut entries = st.workers.lock().await;
    if entries.contains_key(id) {
        bail!("This worker is already running");
    }
    if st.removing.lock().unwrap_or_else(|p| p.into_inner()).contains(id) {
        bail!("This worker is being removed");
    }
    let mut candidate = st.store.thread(id)?;
    if candidate.generation != expected_generation {
        bail!("The runner changed while preparing the launch. Retry with the current account.");
    }
    if review_host::assigned(&candidate) != matches!(run, Run::Review(_)) {
        bail!("Review requires its original intent");
    }
    if matches!(run, Run::Queued | Run::Review(_)) {
        if candidate.status != "queued" {
            bail!("Queued worker changed before registration");
        }
        if !super::queue::eligible(st, &candidate) {
            // Usually another start took the slot after the queue chose this worker. Nothing
            // launched, so it waits for the next pass.
            return Err(crate::orchestration::dispatch::Held("no longer eligible at registration".into()).into());
        }
    }
    if let Run::Local(Some(target)) = run {
        if target.generation!=candidate.generation || target.session_id.is_some() && target.session_id!=candidate.session_id {
            bail!("The session changed before dispatch");
        }
        candidate.account_id=target.account_id.clone();
        candidate.backend=target.backend.clone();
        candidate.model=target.model.clone();
    }
    if let Run::Monitor(expected, _) = run {
        // Repeat the original session check under the registration lock.
        // This claims a generation only. Even an immediate follow-up must
        // obtain a turn reservation when it reaches the front of the FIFO.
        st.store.require_cloud_session(expected)?;
        if expected.profile != candidate.profile {
            bail!("The cloud profile changed during restore");
        }
    } else {
        let planned = crate::orchestration::dispatch::snapshot(st, &candidate)?;
        if let Some(plan) = &planned {
            crate::orchestration::dispatch::check(plan, &candidate)?;
        }
        if let Some(spec) = prepared.as_ref() {
            verify_route(st, &candidate, spec, matches!(run, Run::Local(_) | Run::Queued | Run::Review(_)))?;
        }
        if planned.is_some() {
            st.store.conn().execute("INSERT OR IGNORE INTO orchestration_tasks(id,body) VALUES(?, '{}')", [id])?;
        }
    }
    // The claim below writes this turn's receipt to the timeline, unless startup already did.
    let receipt = candidate.cloud_monitor.as_ref().and_then(|m| m.receipt_turn.clone())
        .filter(|turn| matches!(st.store.item_by_ref(id, "system", turn), Ok(None)));
    // Reserve only after checking for a duplicate. Registry notifications
    // and persisted output must refer to the same generation.
    let thread = match run {
        Run::Local(switch) => st.store.begin_prepared_run(id, account, expected_generation, switch, false)?,
        Run::Queued => st.store.begin_prepared_run(id, account, expected_generation, None, true)?,
        Run::Review(launch) => {
            let spec = prepared.context("Missing prepared review")?;
            if spec.model != Some(launch.model.as_str()) || spec.effort != Some(launch.effort.as_str()) {
                bail!("Review model or effort changed");
            }
            review_host::verify(st, &candidate, launch)?;
            st.store.begin_local_registration(id, account, expected_generation, None, true,
                Some((launch, spec.account)))?
        }
        Run::CreateCloud => st.store.begin_codex_run(id, account, expected_generation, true)?,
        Run::Monitor(expected, true) => st.store.begin_codex_recovery(expected, now_ms())?,
        Run::Monitor(_, false) => st.store.begin_codex_run(id, account, expected_generation, false)?,
    };
    let generation = thread.generation;
    entries.insert(id.to_owned(), Registration::new(generation, tx));
    drop(entries);
    let mut event = json!({"generation": generation, "running": true});
    if thread.cloud && thread.backend == "codex" {
        event["cloud_status"] = json!(thread.cloud_status);
    }
    emit(sink, id, "process", event);
    if let Some(Ok(Some(item))) = receipt.map(|turn| st.store.item_by_ref(id, "system", &turn)) {
        emit_item(sink, &item);
    }
    Ok(thread)
}

async fn unregister(workers: &Workers, sink: &Sink, id: &str, generation: i64) {
    let mut entries = workers.lock().await;
    if entries.get(id).map(|entry| entry.generation) != Some(generation) {
        return;
    }
    entries.remove(id);
    drop(entries);
    // The final turn status may have been emitted before removal, or may
    // be unchanged (usage_limit). Always publish the registry transition.
    emit(sink, id, "process", json!({"generation": generation, "running": false}));
}

pub fn emit(sink: &Sink, thread_id: &str, kind: &str, extra: Value) {
    let mut v = json!({"thread_id": thread_id, "kind": kind});
    if let (Some(o), Value::Object(e)) = (v.as_object_mut(), extra) {
        o.extend(e);
    }
    sink("thread-event", v);
}

pub fn emit_item(sink: &Sink, item: &Item) {
    emit(sink, &item.thread_id, "item", json!({"item": item}));
}

// Capture identity at launch, never by looking up the current runner on delivery.
fn run_sink(sink: Sink, thread: &Thread) -> Sink {
    let (id, project, generation) = (thread.id.clone(), thread.project_id.clone(), thread.generation);
    let (account, kind) = (thread.account_id.clone(), thread.kind.clone());
    Arc::new(move |name, mut event| {
        if name == "thread-event" && event["thread_id"].as_str() == Some(id.as_str()) {
            event["generation"] = json!(generation);
            event["project_id"] = json!(project);
            event["account_id"] = json!(account);
            event["thread_kind"] = json!(kind);
        }
        sink(name, event);
    })
}

/// Start the worker's process. `first` is sent as the first message once the session is ready.
pub async fn spawn(st: Arc<AppState>, sink: Sink, thread_id: String, expected_generation: i64, spec: LaunchSpec, first: Option<Prompt>) -> Result<()> {
    spawn_prepared(st,sink,thread_id,expected_generation,spec,first,None).await
}

pub(super) async fn spawn_prepared(st: Arc<AppState>, sink: Sink, thread_id: String, expected_generation: i64, spec: LaunchSpec, first: Option<Prompt>,switch:Option<&Thread>) -> Result<()> {
    spawn_local(st, sink, thread_id, expected_generation, spec, first, Run::Local(switch)).await
}

pub(super) async fn spawn_queued(st: Arc<AppState>, sink: Sink, t: &Thread, spec: LaunchSpec, review: Option<&Launch>) -> Result<()> {
    let run = review.map_or(Run::Queued, Run::Review);
    spawn_local(st, sink, t.id.clone(), t.generation, spec, Some(t.task.clone().into()), run).await
}

async fn spawn_local(st: Arc<AppState>, sink: Sink, thread_id: String, expected_generation: i64, mut spec: LaunchSpec, first: Option<Prompt>, admission: Run<'_>) -> Result<()> {
    if st.store.thread(&thread_id)?.cloud { bail!("Cloud workers cannot run locally"); }
    let has_first = first.is_some();
    let (tx, rx) = mpsc::unbounded_channel();
    let thread = register_prepared(&st, &sink, &thread_id, &spec.account.id, expected_generation, tx.clone(), Some(Prepared { account: &spec.account, model: spec.model.as_deref(), effort: spec.effort.as_deref() }), admission).await?;
    #[cfg(test)]
    if matches!(admission, Run::Review(_)) {
        // The in-memory test transport ends at the real registry receipt.
        // Do not attach a grant, spawn a process or send the task to a CLI.
        let plan = crate::backends::plan(&spec);
        assert!(!plan.args_str().iter().any(|a| a == "--cloud"));
        return Ok(());
    }
    if !review_host::assigned(&thread) {
        super::attach_worker_tools(&st, &thread, &mut spec);
    }
    let generation = thread.generation;
    super::issue_claim::started(&st, &sink, &thread);
    let sink = run_sink(sink, &thread);
    if let Some(m) = first {
        let _ = tx.send(Cmd::Send(m));
    }

    emit(&sink, &thread_id, "status", json!({"status": "starting"}));
    if thread.status == "starting" {
        // A new thread is created as starting, so no status change reports its slot.
        super::throughput::observe(&st, &thread, "", "starting");
    }
    super::status_changed(&st, &thread_id, &thread.status, "starting");
    tokio::spawn(async move {
        let r = if wait_for_sign_in(&st, &sink, &thread, &spec.account).await {
            run(st.clone(), sink.clone(), thread, spec, rx, has_first).await
        } else {
            stopped_early(&st, &sink, &thread)
        };
        finish(&st, &sink, &thread_id, generation, r, true).await;
        // An instruction this process never read goes back for another attempt.
        super::instructions::after_exit(st.clone());
    });
    Ok(())
}

/// Waits while the user signs in to this worker's account. It is registered already, so a sign-in that
/// starts after this returns is refused. False when the worker was stopped, or Council closes, first.
async fn wait_for_sign_in(st: &AppState, sink: &Sink, t: &Thread, account: &crate::backends::Account) -> bool {
    if !st.gate.is_closed(&account.id) {
        return true;
    }
    super::note(st, sink, &t.id, &format!("Waiting for the sign-in to {} to end.", account.name));
    while st.gate.is_closed(&account.id) {
        let stopped = match st.workers.lock().await.get(&t.id) {
            Some(entry) => entry.generation != t.generation || *entry.stopped.lock().unwrap_or_else(|e| e.into_inner()),
            None => true,
        };
        if stopped || super::lifecycle::exiting() {
            return false;
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
    true
}

/// A worker that was stopped before its program started.
fn stopped_early(st: &AppState, sink: &Sink, t: &Thread) -> Result<()> {
    if super::lifecycle::exiting() {
        return Ok(());
    }
    let old = st.store.thread(&t.id)?.status;
    if st.store.set_run_status(&t.id, t.generation, "stopped", None)? {
        emit(sink, &t.id, "status", json!({"status": "stopped"}));
        super::status_changed(st, &t.id, &old, "stopped");
    }
    Ok(())
}

// Keep the registration reserved until all writes for this run are done.
// A replacement must never inherit a prior run's failure or grant cleanup.
async fn finish(st: &AppState, sink: &Sink, id: &str, generation: i64, result: Result<()>, local: bool) {
    if st.workers.lock().await.get(id).map(|entry| entry.generation) != Some(generation) {
        return;
    }
    if local {
        st.grants.revoke_thread(id);
    }
    if local && super::lifecycle::exiting() { return; }
    if let Err(e) = result {
        let msg = format!("{e:#}");
        let old = st.store.thread(id).map(|t| t.status).unwrap_or_default();
        // Nothing else ends this run's status before the next restart, so a write that failed (a busy
        // or full disk) is tried again rather than leaving a dead worker "working" in its slot.
        let mut saved = st.store.set_run_status(id, generation, "failed", Some(&msg));
        for wait in [1, 5, 25] {
            let Err(e) = &saved else { break };
            eprintln!("council: couldn't record that a worker failed, trying again: {e:#}");
            tokio::time::sleep(std::time::Duration::from_secs(wait)).await;
            saved = st.store.set_run_status(id, generation, "failed", Some(&msg));
        }
        if !saved.unwrap_or(false) {
            unregister(&st.workers, sink, id, generation).await;
            return;
        }
        super::status_changed(st, id, &old, "failed");
        if let Ok(it) = st.store.add_item(id, "error", "Council", &msg, None, None, None) {
            emit_item(sink, &it);
        }
        let mut event = json!({"status": "failed", "error": msg});
        if !local {
            event["local_status"] = json!("failed");
            event["cloud_status"] = json!(st.store.thread(id).ok().and_then(|t| t.cloud_status));
        }
        emit(sink, id, "status", event);
    }
    unregister(&st.workers, sink, id, generation).await;
}

struct Ctx {
    st: Arc<AppState>,
    sink: Sink,
    thread_id: String,
    generation: i64,
    kind: BackendKind,
    account_id: String,
    cloud: bool,
    cloud_env: Option<String>,
    label: String,
    status: String,
    // Local to the event stream. CLI session IDs span multiple turns.
    stream_turn: String,
    stream_message: Option<String>,
    interrupting: bool,
    stopping: bool,
    raw: Vec<String>,
    /// approval item id → (CLI request id, tool input)
    approvals: HashMap<String, (Value, Value)>,
    /// approval item id → why Council declined it itself (told to a Claude CLI instead of "the user denied").
    deny_notes: HashMap<String, String>,
    /// Codex protocol state
    rpc_next: u64,
    init_id: u64,
    thread_req_id: u64,
    resuming: bool,
    codex_thread: Option<String>,
    codex_turn: Option<String>,
    /// Turns Codex has ended. A tool call can outlive its turn and still report its result.
    codex_ended: std::collections::HashSet<String>,
    /// The open approval came from an ended turn: once answered, the chat goes back to this status.
    after_answer: Option<String>,
    /// Tool calls of the running turn without a result yet.
    open_tools: std::collections::HashSet<String>,
    coordinator: bool,
    queued: Vec<Prompt>,
    /// Codex turn/start and turn/steer request ids → the text they carried. Only an accepted
    /// response proves a durable instruction arrived (see `instructions`).
    codex_inputs: HashMap<u64, String>,
    /// Turns the CLI may still owe: those we asked for, less those it finished. A message sent mid-turn
    /// can start its own turn before we read the result of the one before.
    turns_due: u32,
    retired: bool,
    /// This process ended a turn normally.
    finished_turn: bool,
    /// The installed Codex, for the count of lost connections.
    codex_version: Option<String>,
    /// This cloud turn's launcher was started, so Codex may have got it.
    dispatched: bool,
    starts_pending: std::collections::HashSet<u64>,
    profile: SavedProfile,
    spec: LaunchSpec,
}

/// Which permission profile Codex has saved with this chat (see `codex::resting_profile`).
#[derive(Default)]
struct SavedProfile {
    /// The chat rests on the built-in profile, so the next turn must ask for Council's.
    resting: bool,
    /// Codex goes on by itself while a goal is active, with the saved profile: it must stay Council's.
    goal: bool,
    /// Whether this Codex can change the profile of a started chat, once known.
    supported: Option<bool>,
    /// Our `thread/settings/update` requests.
    requests: std::collections::HashSet<u64>,
}

fn starts_stream_turn(old: &str, new: &str) -> bool {
    !status::RUNNING.contains(&old) && status::RUNNING.contains(&new)
}

impl Ctx {
    fn unverified_device(&self) -> bool {
        self.spec.remote.as_ref().is_some_and(|r| !r.verified)
    }

    fn may_retire(&self) -> bool {
        self.spec.remote.is_none() && matches!(self.status.as_str(), "idle" | "failed" | "usage_limit")
            && self.starts_pending.is_empty() && self.codex_inputs.is_empty()
            && self.turns_due == 0 && !self.interrupting && !self.stopping
            && self.approvals.is_empty() && self.queued.is_empty() && self.codex_turn.is_none()
    }

    /// The coordinator counts as "working", but nothing is under way: no turn, no message on its way, no
    /// open tool call or request. Something that arrived after its turn's end can leave it like that, and
    /// then no news reaches it. A turn the CLI may still owe rules this out, however long it is silent.
    fn left_working(&self) -> bool {
        self.coordinator && self.status == "working" && self.codex_turn.is_none() && self.turns_due == 0
            && self.starts_pending.is_empty() && self.codex_inputs.is_empty() && self.queued.is_empty()
            && self.approvals.is_empty() && self.open_tools.is_empty() && !self.interrupting && !self.stopping
    }

    // Serialize with enqueue. A racing follow-up either already owns a
    // queue slot, or observes an absent registration and resumes normally.
    async fn retire_local(&mut self, rx: &mpsc::UnboundedReceiver<Cmd>) -> bool {
        let mut entries = self.st.workers.lock().await;
        let id = &self.thread_id;
        if !self.may_retire() || entries.get(id).map(|e| e.generation) != Some(self.generation) || !rx.is_empty() {
            return false;
        }
        let Ok(t) = self.st.store.thread(id) else { return false };
        if t.kind != "worker" || t.cloud || t.generation != self.generation || t.status != self.status
            || t.session_id.as_deref().unwrap_or("").is_empty() {
            return false;
        }
        let pending = self.st.store.conn().query_row(
            "SELECT EXISTS(SELECT 1 FROM thread_items WHERE thread_id=?1 AND kind='approval' AND status='open')",
            [id], |row| row.get::<_, bool>(0),
        );
        if !matches!(pending, Ok(false)) { return false; }
        self.st.grants.revoke_thread(id);
        entries.remove(id);
        self.retired = true;
        drop(entries);
        emit(&self.sink, id, "process", json!({"generation": self.generation, "running": false}));
        true
    }

    fn local(st: &Arc<AppState>, sink: &Sink, thread: &Thread, account: &crate::backends::Account, spec: &LaunchSpec) -> Self {
        Self {
            st: st.clone(),
            sink: sink.clone(),
            thread_id: thread.id.clone(),
            generation: thread.generation,
            kind: account.kind,
            account_id: account.id.clone(),
            cloud: false,
            cloud_env: None,
            label: account.name.clone(),
            status: "starting".into(),
            stream_turn: uuid::Uuid::new_v4().to_string(),
            stream_message: None,
            interrupting: false,
            stopping: false,
            raw: vec![],
            approvals: HashMap::new(),
            deny_notes: HashMap::new(),
            rpc_next: 0,
            init_id: 0,
            thread_req_id: 0,
            resuming: false,
            codex_thread: None,
            codex_turn: None,
            codex_ended: Default::default(),
            after_answer: None,
            open_tools: Default::default(),
            coordinator: thread.kind == "coordinator",
            queued: vec![],
            codex_inputs: HashMap::new(),
            starts_pending: Default::default(),
            profile: Default::default(),
            retired: false,
            finished_turn: false,
            turns_due: 0,
            codex_version: None,
            dispatched: false,
            spec: spec.clone(),
        }
    }

    fn set_status(&mut self, s: &str, error: Option<&str>) {
        self.transition(s, error, false);
    }

    fn transition(&mut self, s: &str, error: Option<&str>, completed: bool) {
        if self.status == s && error.is_none() {
            return;
        }
        let turn = (completed || matches!(s, "failed" | "usage_limit")).then_some(self.stream_turn.as_str());
        if !self.st.store.set_turn_status(&self.thread_id, self.generation, s, error, turn).unwrap_or(false) {
            return;
        }
        self.status_committed(s, error, completed);
    }

    // A cloud terminal has already committed its exact turn, FIFO row and
    // journal outcome. Publish the normal supervisor signal once, without
    // another status write.
    fn status_committed(&mut self, s: &str, error: Option<&str>, completed: bool) {
        let old = std::mem::replace(&mut self.status, s.to_string());
        // Cloud turns are counted where their stream is read.
        let counted = self.kind == BackendKind::Codex && !self.cloud;
        if counted && status::RUNNING.contains(&old.as_str()) && !status::RUNNING.contains(&s) {
            let (store, turn) = (&self.st.store, &self.stream_turn);
            match s {
                "failed" if error.is_some_and(crate::backends::connection_lost) => codex_health::lost_here(store, turn),
                "idle" if completed => codex_health::ended(store, &self.thread_id, turn, codex_health::End::Completed),
                // A session that only opened, without a turn.
                "idle" if !self.interrupting => codex_health::never_began(store, turn),
                "idle" | "stopped" => codex_health::ended(store, &self.thread_id, turn, codex_health::End::Stopped),
                _ => codex_health::ended(store, &self.thread_id, turn, codex_health::End::Failed),
            }
        }
        if starts_stream_turn(&old, s) {
            self.stream_turn = uuid::Uuid::new_v4().to_string();
            self.stream_message = None;
        }
        // Not at "starting": a process can start without a turn.
        if counted && s == "working" && matches!(old.as_str(), "starting" | "idle" | "failed" | "stopped" | "usage_limit" | "queued") {
            codex_health::began(&self.st.store, &self.thread_id, &self.stream_turn, false, self.codex_version.as_deref());
        }
        if s == "idle" && self.turns_due > 0 {
            // The temp folder may already hold the next turn's files. A later idle or the exit cleans it.
            super::report_status(&self.st, &self.thread_id, &old, s);
        } else {
            super::status_changed(&self.st, &self.thread_id, &old, s);
        }
        let mut event = json!({"status": s, "error": error, "turn_id": self.stream_turn});
        if self.cloud {
            let Ok(t) = self.st.store.thread(&self.thread_id) else { return };
            if t.generation != self.generation { return; }
            event["local_status"] = json!(s);
            event["cloud_status"] = json!(t.cloud_status);
        }
        emit(&self.sink, &self.thread_id, "status", event);
    }

    fn add(&self, kind: &str, label: &str, text: &str, data: Option<Value>, status: Option<&str>, ref_: Option<&str>) -> Option<Item> {
        let it = self.st.store.add_item(&self.thread_id, kind, label, text, data.as_ref(), status, ref_).ok()?;
        emit_item(&self.sink, &it);
        Some(it)
    }

    fn activity(&self, text: &str) {
        if self.cloud { return; } // CloudMonitor owns provider activity and its age.
        let line = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
        if !line.is_empty() {
            let text: String = line.chars().take(200).collect();
            if self.st.store.set_run_field(&self.thread_id, self.generation, "last_activity", &text).unwrap_or(false) {
                emit(&self.sink, &self.thread_id, "activity", json!({"text": text}));
            }
        }
    }

    fn flush_raw(&mut self) {
        if !self.raw.is_empty() {
            let _ = self.st.store.add_events("thread", &self.thread_id, &self.raw);
            self.raw.clear();
        }
    }

    fn apply(&mut self, e: BackendEvent) {
        self.apply_from(e, false);
    }

    /// `late`: it belongs to a turn that has ended. It is shown as usual but starts no work: no second
    /// end would follow, and the chat would stay "working".
    fn apply_from(&mut self, e: BackendEvent, late: bool) {
        if matches!(e, BackendEvent::TurnDone { .. }) {
            self.turns_due = self.turns_due.saturating_sub(1);
            // Before the status changes, so an idle worker has no card of the ended turn still open.
            // Always, so "open" means this turn even if an earlier update of a card failed.
            self.approvals.clear();
            self.deny_notes.clear();
            self.open_tools.clear();
            let _ = self.st.store.close_open_approvals(&self.thread_id);
        }
        // Before the status: whoever hears "failed" looks here for the reason (see `net::cut_off`).
        if let BackendEvent::TurnDone { ok: false, message, error, .. } = &e {
            if !self.interrupting {
                self.add("error", &self.label, message.as_deref().unwrap_or("The turn failed"), Some(json!({"error": error})), None, None);
            }
        }
        if matches!(e, BackendEvent::ApprovalNeeded { .. }) && self.status != "waiting_for_you" {
            self.after_answer = (late && !status::RUNNING.contains(&self.status.as_str())).then(|| self.status.clone());
        }
        if let Some(s) = status::after_event(&self.status, &e, self.interrupting) {
            // An approval answer, not a later event, moves us out of "waiting for you".
            if !(s == "working" && (late || self.status == "waiting_for_you")) {
                let completed = matches!(e, BackendEvent::TurnDone { ok: true, .. }) && !self.interrupting && !self.stopping;
                // The failure's own words go to the timeline and not with the status, so the loss is kept here.
                if let BackendEvent::TurnDone { ok: false, message: Some(m), .. } = &e {
                    if s == "failed" && self.kind == BackendKind::Codex && !self.cloud && crate::backends::connection_lost(m) {
                        codex_health::lost_here(&self.st.store, &self.stream_turn);
                    }
                }
                self.transition(s, None, completed);
            }
        }
        match e {
            BackendEvent::Started { session_id, .. } => {
                if self.kind == BackendKind::Claude && !session_id.is_empty() {
                    let _ = self.st.store.set_run_field(&self.thread_id, self.generation, "session_id", &session_id);
                }
            }
            BackendEvent::TextDelta { text } => {
                let id = self.stream_message.get_or_insert_with(|| uuid::Uuid::new_v4().to_string());
                emit(&self.sink, &self.thread_id, "delta", json!({"text": text, "turn_id": self.stream_turn, "message_id": id}));
            }
            BackendEvent::AssistantText { text, final_answer } => {
                let message = self.stream_message.take();
                if !text.trim().is_empty() {
                    self.activity(&text);
                    let id = message.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
                    let data = json!({"final": final_answer});
                    if let Ok(item) = self.st.store.add_item_with_id(&id, &self.thread_id, "assistant", &self.label, &text, Some(&data), None, None) {
                        emit_item(&self.sink, &item);
                    }
                }
            }
            BackendEvent::ToolCall { id, kind, title, input } => {
                if matches!(kind, crate::backends::ToolKind::Todo) {
                    return; // shown as the progress checklist instead
                }
                self.activity(&title);
                if !late {
                    self.open_tools.insert(id.clone());
                }
                let k = serde_json::to_value(&kind).unwrap_or(Value::Null);
                self.add("tool", k.as_str().unwrap_or("other"), &title, Some(json!({"input": input})), Some("running"), Some(&id));
            }
            BackendEvent::ToolResult { id, output, is_error } => {
                self.open_tools.remove(&id);
                if let Ok(Some(it)) = self.st.store.item_by_ref(&self.thread_id, "tool", &id) {
                    let mut data = it.data.clone().unwrap_or(json!({}));
                    let out: String = output.chars().take(20_000).collect();
                    data["output"] = json!(out);
                    if let Ok(it) = self.st.store.update_item(&it.id, None, Some(&data), Some(if is_error { "error" } else { "ok" })) {
                        emit(&self.sink, &self.thread_id, "item_updated", json!({"item": it}));
                    }
                }
            }
            BackendEvent::ApprovalCancelled { id } => {
                // The CLI request ID is distinct from Council's persisted item ID.
                // Revoke in memory first, even if SQLite cannot expire the card.
                let cancelled: Vec<_> = self.approvals.iter()
                    .filter(|(_, (req, _))| req.as_str() == Some(id.as_str()))
                    .map(|(item, _)| item.clone()).collect();
                if cancelled.is_empty() {
                    return;
                }
                for item in cancelled {
                    self.approvals.remove(&item);
                    self.deny_notes.remove(&item);
                    if let Ok(it) = self.st.store.update_item(&item, None, None, Some("expired")) {
                        emit(&self.sink, &self.thread_id, "item_updated", json!({"item": it}));
                    }
                }
                if self.approvals.is_empty() && self.status == "waiting_for_you" {
                    self.set_status("working", None);
                }
            }
            BackendEvent::ApprovalNeeded { id, tool, summary, input } => {
                let req_id: Value = match self.kind {
                    BackendKind::Claude => json!(id),
                    // Codex: the JSON-RPC id, kept in its original type.
                    BackendKind::Codex => serde_json::from_str(&id).unwrap_or(json!(id)),
                };
                // The CLI repeated a request that is still open: it already has a card and a note.
                if self.approvals.values().any(|(r, i)| *r == req_id && *i == input) {
                    return;
                }
                if let Some(it) = self.add("approval", &tool, &summary, Some(json!({"tool": tool, "input": input})), Some("open"), Some(&id)) {
                    self.approvals.insert(it.id.clone(), (req_id, input.clone()));
                    // Reviews stay read-only whatever `auto_approve` says (including Everything): reads run,
                    // builds and tests go to `verify`, changes are refused, and the user answers the rest.
                    if self.st.store.thread(&self.thread_id).is_ok_and(|t| is_review(&t)) {
                        let answer = |allow: bool| {
                            let (st, tid, iid) = (self.st.clone(), self.thread_id.clone(), it.id.clone());
                            tokio::spawn(async move {
                                let _ = super::answer(&st, &tid, &iid, allow, false).await;
                            });
                        };
                        match super::review_gate::decide(&tool, &input) {
                            super::review_gate::Gate::Allow(cmd) => {
                                answer(true);
                                let short: String = cmd.chars().take(120).collect();
                                self.activity(&format!("Council allowed a read-only command for this review: {short}"));
                            }
                            super::review_gate::Gate::Refuse(note) => {
                                self.deny_notes.insert(it.id.clone(), note);
                                answer(false);
                                let short: String = summary.chars().take(120).collect();
                                self.activity(&format!("Council declined this for the review (reviews stay read-only): {short}"));
                            }
                            super::review_gate::Gate::Ask => {
                                self.activity(&format!("Waiting for you: {summary}"));
                                super::request_opened(&self.st, super::coordinator::WaitingRequest {
                                    thread_id: self.thread_id.clone(), generation: self.generation, id: it.id.clone(), decision: false,
                                });
                            }
                        }
                        return;
                    }
                    // The coordinator plans and delegates; with "coordinator delegates" on (the default),
                    // its requests to change things are declined for it instead of waiting for the user.
                    let thread = self.st.store.thread(&self.thread_id).ok();
                    // A lead and the assistant only delegate, whatever the settings say.
                    let assistant = thread.as_ref().is_some_and(|t| crate::assistant::is(&t.project_id));
                    let lead = thread.as_ref().is_none_or(|t| crate::assistant::only_delegates(&self.st, t));
                    let coordinator = lead || thread.as_ref().is_some_and(|t| t.kind == "coordinator");
                    let folder = thread.as_ref().and_then(super::folder_of);
                    let s = self.st.settings();
                    let delegates = lead || s.coordinator_delegates;
                    let auto = super::routine::auto_decision(&s.auto_approve, coordinator, delegates, &tool, &summary, &input, folder.as_deref());
                    if let Some((what, cmd)) = auto {
                        let (st, tid, iid) = (self.st.clone(), self.thread_id.clone(), it.id.clone());
                        tokio::spawn(async move {
                            let _ = super::answer(&st, &tid, &iid, true, false).await;
                        });
                        let short: String = cmd.chars().take(120).collect();
                        self.activity(&format!("Council allowed {what}: {short}"));
                    } else if coordinator && delegates && tool != "mcpToolCall" {
                        let (st, tid, iid) = (self.st.clone(), self.thread_id.clone(), it.id.clone());
                        tokio::spawn(async move {
                            let _ = super::answer(&st, &tid, &iid, false, false).await;
                        });
                        self.activity(&format!("Asked to change something itself; Council declined it ({} delegates to workers)", if assistant { "the assistant" } else if lead { "a lead" } else { "the coordinator" }));
                    } else {
                        self.activity(&format!("Waiting for you: {summary}"));
                        super::request_opened(&self.st, super::coordinator::WaitingRequest {
                            thread_id: self.thread_id.clone(), generation: self.generation, id: it.id.clone(), decision: false,
                        });
                    }
                }
            }
            BackendEvent::Denied { tool, input } => {
                // Skip denials the user made themselves in an approval card.
                let mine = self.st.store.items_of(&self.thread_id, "approval").unwrap_or_default().iter().any(|i| {
                    i.status.as_deref() == Some("denied") && i.data.as_ref().map(|d| d["input"] == input).unwrap_or(false)
                });
                if !mine {
                    let what = input["command"].as_str().map(String::from).unwrap_or_else(|| tool.clone());
                    self.add("denied", &tool, &what, Some(json!({"tool": tool, "input": input})), Some("denied"), None);
                }
            }
            BackendEvent::Plan { items } => {
                let v = serde_json::to_value(&items).unwrap_or(json!([]));
                if self.st.store.set_run_field(&self.thread_id, self.generation, "plan", &v.to_string()).unwrap_or(false) {
                    emit(&self.sink, &self.thread_id, "plan", json!({"plan": v}));
                }
            }
            // A worker on another device runs that device's CLI login (devices.rs). Unless
            // check_account confirmed it is this account, its limits stay its own.
            BackendEvent::RateLimit { .. } if self.unverified_device() => {}
            BackendEvent::RateLimit { limited, resets_at, used_pct } => {
                if limited {
                    crate::chats::set_limit(&self.st, &self.sink, &self.account_id, true, resets_at);
                }
                if let Some(p) = used_pct {
                    crate::chats::set_usage(&self.st, &self.sink, &self.account_id, p, resets_at);
                }
            }
            BackendEvent::Activity { text } => self.activity(&text),
            BackendEvent::Error { message, .. } => {
                self.add("error", &self.label.clone(), &message, None, None, None);
            }
            BackendEvent::TurnDone { ok, .. } => {
                self.finished_turn |= ok;
                if !ok && !self.interrupting {
                    if self.status == "usage_limit" && !self.unverified_device() {
                        crate::chats::set_limit(&self.st, &self.sink, &self.account_id, true, None);
                    }
                } else if self.interrupting {
                    self.add("system", "Council", "Interrupted.", None, None, None);
                }
                self.interrupting = false;
                self.codex_turn = None;
                self.flush_raw();
            }
            BackendEvent::UserEcho { text } => {
                if !self.cloud { super::instructions::echoed(&self.st, &self.thread_id, &text); }
            }
        }
    }
}

/// A review thread: Council keeps it read-only whatever `auto_approve` says.
pub(crate) fn is_review(t: &crate::store::Thread) -> bool {
    review_host::assigned(t) || super::autopilot::is_reviewer(t)
}

async fn write_line(stdin: &mut (impl AsyncWrite + Unpin), line: &str) -> Result<()> {
    stdin.write_all(line.as_bytes()).await?;
    stdin.write_all(b"\n").await?;
    stdin.flush().await?;
    Ok(())
}

fn terminate(pid: Option<u32>) {
    if let Some(pid) = pid {
        // SAFETY: plain syscall on the process group we created for this child.
        unsafe {
            libc::killpg(pid as libc::pid_t, libc::SIGTERM);
        }
    }
}

async fn run(st: Arc<AppState>, sink: Sink, thread: Thread, spec: LaunchSpec, mut rx: mpsc::UnboundedReceiver<Cmd>, has_first: bool) -> Result<()> {
    let thread_id = thread.id.clone();
    let generation = thread.generation;
    let account = st.store.account(thread.account_id.as_deref().unwrap_or("")).context("This worker's account was removed in Settings")?;
    {
        let mut ctx = Ctx::local(&st, &sink, &thread, &account, &spec);
        if ctx.kind == BackendKind::Codex && spec.remote.is_none() {
            ctx.codex_version = codex_health::codex_version(&spec.program).await;
        }
        // Reservation and process creation run in different tasks. Recheck
        // policy and time-limited evidence before creating the process.
        let mut current = st.store.thread(&thread_id)?;
        if current.generation != generation { bail!("Stale launch"); }
        crate::github::reservation::verify(&st, &mut current).await?;
        verify_route(&st, &current, &Prepared { account: &spec.account, model: spec.model.as_deref(), effort: spec.effort.as_deref() }, true)?;
        if !review_host::assigned(&thread) {
            events::begin_spec(&st.store, &thread_id, Some(&thread.project_id), Some(generation), &spec)?;
        }
        let mut plan = crate::backends::plan(&spec);
        // Everything a local worker starts carries its run id, so stopping it can end what left
        // its process group too (lifecycle::signal_run).
        let run = spec.remote.is_none().then(super::lifecycle::new_run);
        if let Some(run) = &run {
            plan.env_set.push((super::lifecycle::RUN_VAR.to_string(), run.clone()));
        }
        // SSH itself starts in Council's runtime folder. The device pins its
        // own directory in council node. Locally hold the fd through spawn.
        let local = spec.checkout.as_deref().filter(|_| spec.remote.is_none());
        let pin = local.map(|checkout| checkout.pin_for_exec(&spec.cwd)).transpose()?;
        let plan = match &pin {
            Some((_, path)) => crate::backends::CommandPlan { cwd: path.clone(), ..plan },
            None => plan,
        };
        let mut child = plan.spawn_checked(|| {
            if super::lifecycle::exiting() { bail!("Council is exiting"); }
            if let Some(checkout) = local {
                checkout.recheck()?;
            }
            if let Some(target) = &spec.remote {
                if crate::devices::get(&target.device.name)? != target.device {
                    bail!("Device settings changed before launch");
                }
            }
            if let Some((_, tmp)) = spec.env_extra.iter().find(|(key, _)| key == "TMPDIR") {
                super::workspace::check_dir(std::path::Path::new(tmp))?;
            }
            let t = st.store.thread(&thread_id)?;
            if t.worktree_path != thread.worktree_path || t.branch != spec.branch {
                bail!("Worker worktree changed before launch");
            }
            if t.cloud || t.generation != generation { bail!("Local worker changed before launch"); }
            if review_host::assigned(&t) {
                review_host::receipt(&st, &t)?;
            }
            if t.kind == "worker" && t.branch.is_some() { st.store.check_worker_target(&current, None)?; }
            verify_route(&st,&t,&Prepared {account:&spec.account,model:spec.model.as_deref(),effort:spec.effort.as_deref()},true)
        }).await.with_context(|| format!("could not start {}", plan.program.display()))?;
        drop(pin);
        let group = super::lifecycle::LocalGroup::new(child.id(), run);
        let stdin = child.stdin.take().expect("piped");
        let stdout = child.stdout.take().expect("piped");
        let mut stderr = child.stderr.take().expect("piped");
        let err_buf = Arc::new(StdMutex::new(String::new()));
        let eb = err_buf.clone();
        let err_reader = tokio::spawn(async move {
            let mut buf = [0u8; 4096];
            while let Ok(n) = stderr.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                let mut s = eb.lock().unwrap_or_else(|p| p.into_inner());
                s.push_str(&String::from_utf8_lossy(&buf[..n]));
                if s.len() > 64_000 {
                    let cut = s.len() - 32_000;
                    s.drain(..cut);
                }
            }
        });

        let result = local_events(&mut ctx, stdin, stdout, &mut rx, has_first, || group.terminate()).await;
        // Keep the leader unreaped throughout escalation: its PID cannot
        // be reused by a different process group while the timer runs.
        group.terminate();
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        drop(group);
        if tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await.is_err() {
            let _ = child.kill().await;
        }
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), err_reader).await;
        if super::lifecycle::exiting() { return Ok(()); }
        let initialized = result?;
        if ctx.retired || super::lifecycle::exiting() {
            ctx.flush_raw();
            return Ok(()); // Preserve the terminal status and saved session ID.
        }
        let err_text = err_buf.lock().unwrap_or_else(|p| p.into_inner()).clone();

        if account.kind == BackendKind::Codex && !initialized && !ctx.stopping {
            if let Some(name) = codex::refused_mcp_override(&err_text) {
                // A rejected transport may name an unrelated server. Never
                // weaken the deny list in response to this diagnostic.
                bail!("Codex rejected MCP configuration for {name}; restrictions retained");
            }
        }

        let final_status = status::after_exit(&ctx.status, ctx.stopping, ctx.finished_turn);
        let why = if final_status == "failed" {
            let last = err_text.lines().rev().map(str::trim).find(|l| !l.is_empty() && !l.contains("codex_mcp") && !l.starts_with("WARNING")).unwrap_or("The program exited unexpectedly");
            Some(format!("The {} process ended: {last}", account.kind.as_str()))
        } else {
            None
        };
        if let Some(w) = &why {
            ctx.add("error", "Council", w, None, None, None);
        }
        ctx.set_status(final_status, why.as_deref());
        Ok(())
    }
}

/// A coordinator that is [`Ctx::left_working`] and whose CLI says nothing for this long is idle again.
/// That stops nothing: should the CLI go on after all, its next event makes the chat "working" again.
const LEFT_WORKING: std::time::Duration = if cfg!(test) { std::time::Duration::from_millis(300) } else { std::time::Duration::from_secs(5 * 60) };

// Keep every fallible write and event handler inside the same cleanup boundary.
async fn local_events(
    ctx: &mut Ctx, mut stdin: impl AsyncWrite + Unpin, stdout: impl AsyncRead + Unpin,
    rx: &mut mpsc::UnboundedReceiver<Cmd>, has_first: bool, terminate_group: impl FnOnce(),
) -> Result<bool> {
    let result = async {
        if ctx.kind == BackendKind::Codex {
            ctx.rpc_next = 1;
            ctx.init_id = 1;
            write_line(&mut stdin, &codex::rpc_request(1, "initialize", codex::session_initialize_params())).await?;
        }

        let mut lines = BufReader::new(stdout).lines();
        let mut initialized = ctx.kind == BackendKind::Claude;
        if ctx.kind == BackendKind::Claude && !has_first {
            // Claude prints nothing until it gets a message: it is ready and waiting.
            ctx.set_status("idle", None);
        }
        let mut idle = super::lifecycle::IdleClock::default();
        let mut heard = tokio::time::Instant::now();
        loop {
            let busy = !ctx.may_retire();
            let delay = idle.delay(std::time::Instant::now(), !busy);
            tokio::select! {
                // Consume already-readable cancellation frames before a queued answer.
                biased;
                line = lines.next_line() => match line {
                    Ok(Some(_)) if super::lifecycle::exiting() => break,
                    Ok(Some(l)) => {
                        heard = tokio::time::Instant::now();
                        ctx.raw.push(l.clone());
                        if ctx.raw.len() >= 200 { ctx.flush_raw(); }
                        match ctx.kind {
                            BackendKind::Claude => {
                                if let Ok(v) = serde_json::from_str::<Value>(&l) {
                                    events::observe(&ctx.st.store, &ctx.thread_id, ctx.generation, &v)?;
                                }
                                for e in claude::parse_line(&l) { ctx.apply(e); }
                            }
                            BackendKind::Codex => {
                                let Ok(v) = serde_json::from_str::<Value>(&l) else { continue };
                                if v.get("id") == Some(&json!(ctx.init_id)) && v.get("method").is_none() {
                                    initialized = true;
                                }
                                codex_line(ctx, &mut stdin, v).await?;
                            }
                        }
                    }
                    _ => break,
                },
                cmd = rx.recv() => match cmd {
                    Some(Cmd::Stop) | None => {
                        ctx.stopping = true;
                        break;
                    }
                    Some(Cmd::CloudWake | Cmd::CloudRelease) => {}
                    Some(Cmd::Send(text)) => send(ctx, &mut stdin, text).await?,
                    Some(Cmd::Answer { item_id, allow, remember }) => {
                        if ctx.approvals.contains_key(&item_id) {
                            answer(ctx, &mut stdin, &item_id, allow, remember).await?;
                        }
                    }
                    Some(Cmd::AllowSite { item_id, generation, site, result }) => {
                        let _ = result.send(allow_site(ctx, &mut stdin, &item_id, generation, &site).await);
                    }
                    Some(Cmd::Interrupt) => interrupt(ctx, &mut stdin).await?,
                },
                _ = tokio::time::sleep(delay), if !busy => {
                    if ctx.retire_local(rx).await { break; }
                    idle.reset();
                },
                _ = tokio::time::sleep_until(heard + LEFT_WORKING), if ctx.left_working() => {
                    ctx.add("system", "Council", "The coordinator still counted as working, although no turn was open and it had been silent for a while. Council gives it its news now.", None, None, None);
                    ctx.set_status("idle", None);
                },
            }
        }
        Ok(initialized)
    }.await;

    if ctx.stopping || result.is_err() {
        terminate_group();
    }
    drop(stdin);
    ctx.flush_raw();
    // A failed answer may already have removed the request from the live map.
    ctx.approvals.clear();
    ctx.deny_notes.clear();
    if !ctx.retired && !super::lifecycle::exiting() {
        let _ = ctx.st.store.close_open_approvals(&ctx.thread_id);
    }
    result
}

async fn send(ctx: &mut Ctx, stdin: &mut (impl AsyncWrite + Unpin), text: Prompt) -> Result<()> {
    let mut t = ctx.st.store.thread(&ctx.thread_id)?;
    if t.cloud || t.generation != ctx.generation { bail!("Local worker changed before send"); }
    crate::github::reservation::verify(&ctx.st, &mut t).await?;
    if t.owner_rename.is_some() && (t.account_id.as_ref() != Some(&ctx.account_id)
        || t.backend != ctx.kind.as_str() || (ctx.codex_thread.is_some() && t.session_id != ctx.codex_thread)) {
        bail!("Running worker changed during repository recovery");
    }
    if t.kind == "worker" && t.branch.is_some() { ctx.st.store.check_worker_target(&t, None)?; }
    match ctx.kind {
        BackendKind::Claude => {
            ctx.turns_due += 1;
            write_line(stdin, &claude::user_message_line(&text)?).await?
        }
        BackendKind::Codex => match (&ctx.codex_thread, &ctx.codex_turn) {
            (None, _) => {
                ctx.queued.push(text);
                return Ok(());
            }
            (Some(t), Some(turn)) => {
                ctx.rpc_next += 1;
                ctx.codex_inputs.insert(ctx.rpc_next, text.text.clone());
                write_line(stdin, &codex::rpc_request(ctx.rpc_next, "turn/steer", codex::turn_steer_params(t, turn, &text)?)).await?;
            }
            (Some(t), None) => {
                ctx.rpc_next += 1;
                ctx.codex_inputs.insert(ctx.rpc_next, text.text.clone());
                ctx.turns_due += 1;
                ctx.starts_pending.insert(ctx.rpc_next);
                let mut params = codex::turn_start_params(t, &text)?;
                // An unanswered update may still leave the chat resting: Codex can refuse the message that
                // asked for Council's profile, and this one mustn't run without it.
                if std::mem::take(&mut ctx.profile.resting)
                    || ctx.profile.supported == Some(true)
                    || !ctx.profile.requests.is_empty()
                {
                    params["permissions"] = json!(codex::COUNCIL_PROFILE);
                }
                write_line(stdin, &codex::rpc_request(ctx.rpc_next, "turn/start", params)).await?;
            }
        },
    }
    if ctx.status != "waiting_for_you" {
        ctx.set_status("working", None);
    }
    Ok(())
}

// Only the process loop owns the outstanding CLI requests. A stored "open"
// item alone is insufficient to authorize a persistent website permission.
fn validate_site(thread: &Thread, generation: i64, item: &Item, live: Option<&(Value, Value)>, site: &str) -> Result<()> {
    let (request, input) = live.context("The website request is no longer pending")?;
    if thread.generation != generation || thread.kind != "worker" || thread.backend != "claude" ||
        thread.status != "waiting_for_you" || item.thread_id != thread.id || item.kind != "approval" ||
        item.status.as_deref() != Some("open") || item.label != "WebFetch" || request.as_str().is_none() ||
        item.ref_.as_deref() != request.as_str() || item.data.as_ref().and_then(|d| d.get("input")) != Some(input) {
        bail!("The website request changed or is no longer open");
    }
    let url = tauri::Url::parse(input["url"].as_str().context("Missing website URL")?)?;
    let host = url.host_str().context("Missing website host")?;
    if !matches!(url.scheme(), "http" | "https") || !crate::settings::valid_site(site) ||
        site != host.strip_prefix("www.").unwrap_or(host) {
        bail!("The website does not match the live request");
    }
    Ok(())
}

async fn allow_site(ctx: &mut Ctx, stdin: &mut (impl AsyncWrite + Unpin), id: &str, generation: i64, site: &str) -> Result<()> {
    if ctx.generation != generation || ctx.interrupting || ctx.stopping || ctx.status != "waiting_for_you" {
        bail!("That request is no longer open");
    }
    let thread = ctx.st.store.thread(&ctx.thread_id)?;
    let item = ctx.st.store.item(id)?;
    validate_site(&thread, generation, &item, ctx.approvals.get(id), site)?;
    // Consume the matching live request and successfully send its answer first.
    answer(ctx, stdin, id, true, false).await?;
    if ctx.st.store.item(id)?.status.as_deref() != Some("approved") ||
        ctx.st.store.thread(&ctx.thread_id)?.generation != generation {
        bail!("The approval could not be confirmed");
    }
    let mut settings = ctx.st.settings.write().unwrap_or_else(|p| p.into_inner());
    if !settings.allowed_sites.iter().any(|s| s == site) {
        let mut next = settings.clone();
        next.allowed_sites.push(site.to_owned());
        next.validate()?;
        next.save(&ctx.st.paths.settings_file())?;
        *settings = next;
    }
    Ok(())
}

async fn answer(ctx: &mut Ctx, stdin: &mut (impl AsyncWrite + Unpin), item_id: &str, allow: bool, remember: bool) -> Result<()> {
    let Some((req, input)) = ctx.approvals.remove(item_id) else {
        bail!("That request isn't open any more");
    };
    let note = ctx.deny_notes.remove(item_id);
    match ctx.kind {
        BackendKind::Claude => {
            let id = req.as_str().unwrap_or_default();
            let why = note.as_deref().filter(|_| !allow).unwrap_or("The user denied this in Council");
            write_line(stdin, &claude::approval_line(id, allow, &input, why)).await?;
            // Remember exactly this command for this worker (applies from its next session start too).
            if allow && remember {
                if let Some(c) = input["command"].as_str().filter(|c| !c.contains([',', '\n', '(', ')'])) {
                    if let Ok(mut t) = ctx.st.store.thread(&ctx.thread_id) {
                        let rule = format!("Bash({c})");
                        if !t.extra_allow.contains(&rule) {
                            t.extra_allow.push(rule);
                            let _ = ctx.st.store.set_thread_extra_allow(&ctx.thread_id, &t.extra_allow);
                        }
                    }
                }
            }
        }
        BackendKind::Codex => {
            let decision = codex::approval_decision(&input, allow, remember);
            write_line(stdin, &codex::rpc_result(&req, decision)).await?
        }
    }
    if let Ok(it) = ctx.st.store.update_item(item_id, None, None, Some(match (allow, remember) { (true, true) => "approved_for_thread", (true, false) => "approved", _ => "denied" })) {
        emit(&ctx.sink, &ctx.thread_id, "item_updated", json!({"item": it}));
    }
    if ctx.approvals.is_empty() {
        // Unless a turn was started meanwhile.
        let back = ctx.after_answer.take().filter(|_| ctx.codex_turn.is_none() && ctx.turns_due == 0);
        ctx.set_status(back.as_deref().unwrap_or("working"), None);
    }
    Ok(())
}

async fn interrupt(ctx: &mut Ctx, stdin: &mut (impl AsyncWrite + Unpin)) -> Result<()> {
    ctx.interrupting = true;
    match ctx.kind {
        BackendKind::Claude => write_line(stdin, &claude::interrupt_line()).await?,
        BackendKind::Codex => {
            if let (Some(t), Some(turn)) = (&ctx.codex_thread, &ctx.codex_turn) {
                ctx.rpc_next += 1;
                write_line(stdin, &codex::rpc_request(ctx.rpc_next, "turn/interrupt", codex::turn_interrupt_params(t, turn))).await?;
            }
        }
    }
    Ok(())
}

/// Leave the chat with a profile other apps know, also while a turn runs: Council may be stopped, or the
/// chat opened in ChatGPT, at any time.
async fn rest_profile(ctx: &mut Ctx, stdin: &mut (impl AsyncWrite + Unpin)) -> Result<()> {
    let rest = !ctx.profile.goal;
    // A turn that is about to start brings Council's profile along; its `turn/started` leads back here.
    if ctx.profile.supported == Some(false) || ctx.profile.resting == rest || !ctx.starts_pending.is_empty() {
        return Ok(());
    }
    let Some(thread) = ctx.codex_thread.clone() else { return Ok(()) };
    let profile = if rest { codex::resting_profile(&ctx.spec) } else { codex::COUNCIL_PROFILE };
    ctx.rpc_next += 1;
    ctx.profile.requests.insert(ctx.rpc_next);
    ctx.profile.resting = rest;
    write_line(stdin, &codex::rpc_request(ctx.rpc_next, "thread/settings/update", codex::profile_update_params(&thread, profile))).await
}

/// One JSON-RPC message from `codex app-server`.
async fn codex_line(ctx: &mut Ctx, stdin: &mut (impl AsyncWrite + Unpin), v: Value) -> Result<()> {
    events::observe(&ctx.st.store, &ctx.thread_id, ctx.generation, &v)?;
    let method = v.get("method").and_then(Value::as_str).map(String::from);
    let has_id = v.get("id").is_some();
    match (method.as_deref(), has_id) {
        // A response to one of our requests.
        (None, true) => {
            let id = v["id"].as_u64().unwrap_or(0);
            if ctx.profile.requests.remove(&id) {
                if v.get("error").is_none() {
                    ctx.profile.supported = Some(true);
                } else if ctx.profile.supported.is_none() {
                    // An older Codex. The chat works as before, but other apps can't open it.
                    ctx.profile.supported = Some(false);
                    ctx.profile.resting = false;
                }
                return Ok(());
            }
            if let Some(input) = ctx.codex_inputs.remove(&id) {
                // Accepted into a turn (start or steer). A rejected request leaves it unread,
                // so it is retried once this process ends.
                if v.get("error").is_none() && !ctx.cloud {
                    super::instructions::echoed(&ctx.st, &ctx.thread_id, &input);
                }
            }
            let is_start = ctx.starts_pending.remove(&id);
            if id == ctx.init_id {
                write_line(stdin, &codex::rpc_notification("initialized", json!({}))).await?;
                ctx.rpc_next += 1;
                ctx.thread_req_id = ctx.rpc_next;
                let thread = ctx.st.store.thread(&ctx.thread_id)?;
                match &thread.session_id {
                    Some(sid) => {
                        ctx.resuming = true;
                        write_line(stdin, &codex::rpc_request(ctx.thread_req_id, "thread/resume", codex::thread_resume_params(&ctx.spec, sid))).await?;
                    }
                    None => write_line(stdin, &codex::rpc_request(ctx.thread_req_id, "thread/start", codex::thread_start_params(&ctx.spec))).await?,
                }
            } else if id == ctx.thread_req_id {
                if let Some(err) = v.get("error") {
                    if ctx.resuming {
                        // A rename can continue the reserved session, never
                        // authorize a fallback to a fresh local thread.
                        let t = ctx.st.store.thread(&ctx.thread_id)?;
                        if t.kind == "worker" && t.branch.is_some() {
                            ctx.st.store.check_worker_target(&t, None)?;
                        }
                        // The saved thread can't be resumed (e.g. deleted). Start a fresh one, and say so.
                        ctx.resuming = false;
                        ctx.add("system", "Council", &format!("Couldn't resume the earlier Codex session ({}). Started a new one; it won't remember earlier turns.", err["message"].as_str().unwrap_or("error")), None, None, None);
                        ctx.rpc_next += 1;
                        ctx.thread_req_id = ctx.rpc_next;
                        write_line(stdin, &codex::rpc_request(ctx.thread_req_id, "thread/start", codex::thread_start_params(&ctx.spec))).await?;
                        return Ok(());
                    }
                    bail!("Codex couldn't start a session: {}", err["message"].as_str().unwrap_or("error"));
                }
                let tid = v["result"]["thread"]["id"].as_str().unwrap_or("").to_string();
                ctx.st.store.set_run_field(&ctx.thread_id, ctx.generation, "session_id", &tid)?;
                ctx.codex_thread = Some(tid);
                ctx.set_status("working", None);
                if ctx.queued.is_empty() {
                    ctx.set_status("idle", None);
                }
                let queued: Vec<Prompt> = ctx.queued.drain(..).collect();
                for q in queued {
                    send(ctx, stdin, q).await?;
                }
                rest_profile(ctx, stdin).await?;
            } else if let Some(err) = v.get("error") {
                // A rejected turn/start will never receive a TurnDone.
                if is_start {
                    ctx.turns_due = ctx.turns_due.saturating_sub(1);
                    if ctx.turns_due == 0 && ctx.codex_turn.is_none() && ctx.status == "working" {
                        ctx.set_status("failed", Some("Codex rejected the turn"));
                    }
                }
                ctx.add("error", "Codex", err["message"].as_str().unwrap_or("request failed"), None, None, None);
            } else if let Some(turn) = v["result"]["turn"]["id"].as_str() {
                ctx.codex_turn = Some(turn.to_string());
            }
            if is_start {
                rest_profile(ctx, stdin).await?; // `turn/started` may have come first
            }
        }
        (Some(m), _) => {
            if m == "turn/started" {
                ctx.codex_turn = v["params"]["turn"]["id"].as_str().map(String::from);
            }
            let late = v["params"]["turnId"].as_str().is_some_and(|t| ctx.codex_ended.contains(t));
            if m == "turn/completed" {
                ctx.codex_ended.extend(v["params"]["turn"]["id"].as_str().map(String::from));
            }
            let events = codex::parse_appserver(&v);
            let handled_request = events.iter().any(|e| matches!(e, BackendEvent::ApprovalNeeded { .. }));
            if has_id && !handled_request {
                // A server request we don't support (e.g. asking for free-form input): refuse it.
                write_line(stdin, &json!({"jsonrpc": "2.0", "id": v["id"], "error": {"code": -32601, "message": "Council doesn't support this request"}}).to_string()).await?;
            }
            for e in events {
                // Codex's own thread/started duplicates what we learned from the response.
                if !matches!(e, BackendEvent::Started { .. }) {
                    ctx.apply_from(e, late);
                }
            }
            // Helpers that Codex starts have chats of their own.
            let ours = v["params"]["threadId"].as_str().is_none_or(|t| ctx.codex_thread.as_deref() == Some(t));
            if ours && matches!(m, "turn/started" | "turn/completed" | "thread/goal/updated" | "thread/goal/cleared") {
                match m {
                    "thread/goal/updated" => ctx.profile.goal = v["params"]["goal"]["status"] == "active",
                    "thread/goal/cleared" => ctx.profile.goal = false,
                    _ => {}
                }
                rest_profile(ctx, stdin).await?;
            }
        }
        _ => {}
    }
    Ok(())
}

// ---- Cloud workers (Codex cloud tasks) ---------------------------------------------------------

/// How a cloud worker is started: `codex exec --cloud` from the project's launcher clone.
#[derive(Clone)]
pub struct CloudLaunch {
    pub program: std::path::PathBuf,
    pub account: crate::backends::Account,
    pub cwd: std::path::PathBuf,
    pub env: Option<String>,
    pub model: Option<String>,
}

/// Retry delay only for an explicitly rejected follow-up.
fn cloud_retry() -> std::time::Duration {
    let ms = if cfg!(test) { 40 } else { 120_000 };
    std::time::Duration::from_millis(ms)
}

enum CloudTurn {
    Done,
    /// The task is still busy with an earlier turn: try again later.
    Busy,
    /// No terminal event. Remote progress and delivery are unknown. Carries
    /// what Council saw of the local stream, never why the provider did it.
    Dropped(Lost),
    /// The deadline passed inside the final synchronous pre-spawn checks.
    Expired,
    Stopped,
    Failed(CloudFailure),
    /// A new task's launcher exited without writing anything on stdout: Codex created nothing
    /// (it refused the task, typically at its concurrent-task limit). Safe to try again.
    /// Carries the limit the refusal stated, if it stated one as a plain number.
    Refused(disconnect::Refusal),
}

impl CloudLaunch {
    pub fn args(&self, remote: Option<&str>, msg: &str) -> Vec<String> {
        let mut a: Vec<String> = vec!["exec".into()];
        if let Some(id) = remote {
            // The task keeps the environment and model it started with. Codex refuses either flag here.
            a.extend(["resume".into(), "--cloud".into(), "--json".into(), id.into()]);
        } else {
            a.extend(["--cloud".into(), "--json".into()]);
            if let Some(e) = &self.env {
                a.extend(["--env".into(), e.clone()]);
            }
            if let Some(m) = &self.model {
                a.extend(["-m".into(), m.clone()]);
            }
        }
        a.push(msg.into());
        a
    }
}

pub(super) enum CloudStart {
    Create,
    Monitor,
    Recovery(mpsc::UnboundedSender<Thread>),
}

#[cfg(test)]
pub async fn spawn_cloud(st: Arc<AppState>, sink: Sink, thread_id: String, expected_generation: i64, launch: CloudLaunch, first: Option<String>, create: bool) -> Result<()> {
    let thread = st.store.thread(&thread_id)?;
    if thread.generation != expected_generation { bail!("Stale cloud launch"); }
    let start = if create { CloudStart::Create } else { CloudStart::Monitor };
    spawn_bound_cloud(st, sink, &thread, launch, first, start).await
}

/// Create a task once, restore a local observer, or queue an explicit follow-up.
pub(super) async fn spawn_bound_cloud(st: Arc<AppState>, sink: Sink, thread: &Thread, launch: CloudLaunch, first: Option<String>, start: CloudStart) -> Result<()> {
    let thread_id = thread.id.clone();
    let expected_generation = thread.generation;
    // Repository transfers: a monitor of an existing task runs against the verified repository.
    let mut verified = thread.clone();
    if !matches!(start, CloudStart::Create) {
        crate::github::reservation::verify(&st, &mut verified).await?;
    }
    let thread = &verified;
    super::cloud::check_profile(&thread.profile)?;
    if launch.account.kind != BackendKind::Codex || thread.backend != "codex" || launch.env != thread.cloud_env
        || thread.account_id.as_deref() != Some(launch.account.id.as_str()) {
        bail!("Expected the configured Codex cloud worker");
    }
    if matches!(start, CloudStart::Create) && first.as_deref().is_none_or(|m| m.trim().is_empty()) {
        bail!("A new Codex cloud task needs a brief");
    }
    let run = match &start {
        CloudStart::Create => Run::CreateCloud,
        CloudStart::Monitor => Run::Monitor(thread, false),
        CloudStart::Recovery(_) => {
            if first.is_some() { bail!("Automatic recovery cannot send a prompt"); }
            Run::Monitor(thread, true)
        }
    };
    let (tx, rx) = mpsc::unbounded_channel();
    let thread = register_prepared(&st, &sink, &thread_id, &launch.account.id, expected_generation, tx, Some(Prepared { account: &launch.account, model: launch.model.as_deref(), effort: None }), run).await?;
    let generation = thread.generation;
    let sink = run_sink(sink, &thread);
    tokio::spawn(async move {
        // When it was stopped meanwhile, run_cloud sees that before it asks Codex for anything.
        wait_for_sign_in(&st, &sink, &thread, &launch.account).await;
        let r = if let CloudStart::Recovery(report) = start {
            let running = run_cloud(st.clone(), sink.clone(), thread.clone(), launch, rx, first);
            tokio::pin!(running);
            // The timer and stream have one owner. Expiry cannot race a
            // later write from a separately spawned monitor or its teardown.
            tokio::select! {
                biased;
                stopped = super::recovery::watch(&st, &sink, &thread) => {
                    if let Some(stopped) = stopped {
                        let _ = report.send(stopped);
                        return;
                    }
                    drop(report);
                    running.await
                }
                result = &mut running => result,
            }
        } else {
            run_cloud(st.clone(), sink.clone(), thread, launch, rx, first).await
        };
        if r.as_ref().is_err_and(|e| e.is::<SupersededTerminal>()) {
            // A stale result must not fail, pause or signal the new owner.
            unregister(&st.workers, &sink, &thread_id, generation).await;
            return;
        }
        let paused = pause_cloud(&st, &sink, &thread_id, generation);
        finish(&st, &sink, &thread_id, generation, r.and(paused), false).await;
    });
    Ok(())
}

pub(super) fn pause_cloud(st: &AppState, sink: &Sink, id: &str, generation: i64) -> Result<()> {
    for item in st.store.pause_cloud(Some((id, generation)))? {
        emit(sink, id, "item_updated", json!({"item": item}));
    }
    Ok(())
}

fn delivery(ctx: &Ctx, item: &Item, from: &str, to: &str) -> Result<()> {
    let updated = ctx.st.store.cloud_transition(&ctx.thread_id, ctx.generation, &item.id, from, to)?;
    emit(&ctx.sink, &ctx.thread_id, "item_updated", json!({"item": updated}));
    Ok(())
}

async fn run_cloud(st: Arc<AppState>, sink: Sink, thread: Thread, launch: CloudLaunch, mut rx: mpsc::UnboundedReceiver<Cmd>, first: Option<String>) -> Result<()> {
    let thread_id = thread.id.clone();
    let mut ctx = Ctx {
        st: st.clone(),
        sink: sink.clone(),
        thread_id: thread_id.clone(),
        generation: thread.generation,
        kind: BackendKind::Codex,
        account_id: launch.account.id.clone(),
        cloud: true,
        cloud_env: launch.env.clone(),
        label: launch.account.name.clone(),
        status: thread.status.clone(),
        stream_turn: uuid::Uuid::new_v4().to_string(),
        stream_message: None,
        interrupting: false,
        stopping: false,
        raw: vec![],
        approvals: HashMap::new(),
        deny_notes: HashMap::new(),
        rpc_next: 0,
        init_id: 0,
        thread_req_id: 0,
        resuming: false,
        codex_thread: thread.session_id.clone(),
        codex_turn: None,
        codex_ended: Default::default(),
        after_answer: None,
        open_tools: Default::default(),
        coordinator: false,
        queued: vec![],
        codex_inputs: HashMap::new(),
        starts_pending: Default::default(),
        profile: Default::default(),
        retired: false,
            finished_turn: false,
        turns_due: 0,
        codex_version: None,
        dispatched: false,
        spec: crate::backends::LaunchSpec::chat_seat(launch.program.clone(), launch.account.clone(), launch.cwd.clone()),
    };
    let mut initial = first;
    let mut drain = false;
    if thread.session_id.is_some() {
        if let Some(msg) = initial.take() {
            let it = st.store.enqueue_codex_followup(&thread, "Council", &msg)?;
            emit_item(&sink, &it);
            drain = true;
        }
    }
    let mut monitor = thread.cloud_monitor.unwrap_or_default();
    monitor.restore_clock(thread.started_at, now_ms());
    let mut retries = 0;
    if initial.is_none() && !drain {
        // Restoring a monitor is local. Even a promptless exec resume reads stdin.
        // The registration transaction already detached the old generation.
        publish(&ctx, &monitor)?;
        // A loss that was recorded just before Council closed still gets its one notice.
        if !matches!(monitor.state.as_str(), "completed" | "failed") {
            announce(&ctx, &mut monitor)?;
        }
        if monitor.state == "completed" {
            ctx.set_status("idle", None);
        } else {
            ctx.set_status("working", None);
        }
    }
    loop {
        // A fresh monitor never drains persisted rows. Only an explicit
        // send/recovery wakes it. The database, not wake order, defines FIFO.
        let item = if drain {
            st.store.cloud_head(&thread_id)?.filter(|it| matches!(it.status.as_deref(), Some("cloud_queued" | "cloud_retry")))
        } else {
            None
        };
        if initial.is_none() && item.is_none() {
            drain = false;
            tokio::select! {
                _ = quiet_timer(&monitor), if ctx.status == "working" && !monitor.warned => {
                    warn_quiet(&ctx, &mut monitor).await?;
                }
                c = rx.recv() => match c {
                    Some(Cmd::CloudWake) => drain = true,
                    Some(Cmd::CloudRelease) => match super::autopilot::take_back(&st, &sink, &thread_id, ctx.generation, !monitor.passive) {
                        Ok(()) => drain = !monitor.passive,
                        Err(e) => eprintln!("thread {thread_id}: Council's question stays: {e:#}"),
                    },
                    Some(Cmd::Stop) | None => break,
                    Some(Cmd::Interrupt) => {
                        ctx.add("system", "Council", "Open the task in Codex to interrupt it.", None, None, None);
                    }
                    _ => {}
                }
            }
            continue;
        }
        let msg = match &item {
            Some(it) if it.label == "Coordinator" || it.label == super::leads::SENDER => format!("[{}]: {}", it.label, it.text),
            Some(it) => it.text.clone(),
            None => initial.take().expect("initial cloud prompt"),
        };
        // A passive monitor or a completed turn may have released its
        // planner slot. Reserve under the registration lock for each FIFO
        // head, including explicit recovery and busy retries.
        if item.is_some() {
            let workers = st.workers.lock().await;
            workers.get(&thread_id).context("Cloud monitor stopped")?.check_generation(ctx.generation)?;
            let current = st.store.thread(&thread_id)?;
            if current.generation != ctx.generation { bail!("Stale cloud launch"); }
            if let Some(plan) = crate::orchestration::dispatch::snapshot(&st, &current)? {
                if let Err(reason) = crate::orchestration::dispatch::check(&plan, &current) {
                    pause_cloud(&st, &sink, &thread_id, ctx.generation)?;
                    super::note(&st, &sink, &thread_id, &format!("Cloud queue paused: {reason}"));
                    drain = false;
                    retries = 0;
                    continue;
                }
                st.store.conn().execute("INSERT OR IGNORE INTO orchestration_tasks(id,body) VALUES(?, '{}')", [&thread_id])?;
            }
            // Idle -> working allocates a turn in status_committed. A drop
            // can leave us working, so rotate here for the next FIFO head.
            if retries == 0 && ctx.status == "working" {
                ctx.stream_turn = uuid::Uuid::new_v4().to_string();
                ctx.stream_message = None;
            }
            if monitor.passive {
                monitor.passive = false;
                monitor.state = "connecting".into();
                publish(&ctx, &monitor)?;
            }
            ctx.set_status("working", None);
        } else {
            ctx.set_status("working", None);
        }
        // A passive restore must not replace confirmed routing evidence.
        // Older monitored tasks have no run until an explicit follow-up.
        if !st.store.conn().query_row("SELECT EXISTS(SELECT 1 FROM orchestration_runs WHERE id=?)", [&thread_id], |r| r.get::<_, bool>(0))? {
            if item.is_some() {
                // Never repair a missing managed run with a guessed model.
                let current = st.store.thread(&thread_id)?;
                if events::cloud_request(&st.store, &current)? != launch.model {
                    bail!("Codex cloud model changed before dispatch");
                }
            }
            events::begin(&st.store, &thread_id, Some(&thread.project_id), &launch.account, Some(thread.generation), launch.model.as_deref(), None)?;
        }
        // A local attempt, help check or retry provides no provider evidence.
        monitor.clear_receipt();
        monitor.stream_generation = None;
        monitor.disconnected = true;
        monitor.state = "connecting".into();
        publish(&ctx, &monitor)?;
        let creating = ctx.codex_thread.is_none();
        let version = codex_health::codex_version(&launch.program).await;
        let turn = ctx.stream_turn.clone();
        codex_health::began(&st.store, &thread_id, &turn, true, version.as_deref());
        ctx.dispatched = false;
        let result = match cloud_turn(&mut ctx, &launch, &msg, &mut rx, &mut monitor, item.as_ref()).await {
            Ok(Some(result)) => result,
            // Stopped before anything was sent, or after its result was in, which `publish_terminal` kept.
            Ok(None) => {
                codex_health::never_began(&st.store, &turn);
                break;
            }
            Err(e) if !ctx.dispatched => {
                codex_health::never_began(&st.store, &turn);
                return Err(e);
            }
            Err(e) => {
                codex_health::ended(&st.store, &thread_id, &turn, codex_health::End::Failed);
                return Err(e);
            }
        };
        match &result {
            CloudTurn::Busy | CloudTurn::Expired | CloudTurn::Refused(_) => codex_health::never_began(&st.store, &turn),
            CloudTurn::Stopped => codex_health::ended(&st.store, &thread_id, &turn, codex_health::End::Stopped),
            // `publish_terminal` keeps an outcome, and `detached` a loss with its cause.
            CloudTurn::Done | CloudTurn::Failed(_) | CloudTurn::Dropped(_) => {}
        }
        if let CloudTurn::Refused(refusal) = result {
            // Nothing was created in Codex. The account cools down, and the queue's next pass puts
            // this worker back in the cloud queue (cloud_rescue) to launch again after it.
            let account = &launch.account.id;
            let others = super::cloud_capacity::running(&st, account).saturating_sub(1);
            let wait = super::cloud_capacity::refused(&st, account, others);
            // The log and the stored error quote nothing the launcher printed.
            eprintln!("{}", refusal.log(thread.number));
            super::queue::recheck_after(st.clone(), sink.clone(), wait as u64 + 50);
            // No "task status unknown" notice: Codex created nothing, so there is nothing to check.
            monitor.detach(now_ms());
            publish(&ctx, &monitor)?;
            let mins = (wait + 59_999) / 60_000;
            bail!(disconnect::refused(refusal, mins));
        }
        if creating && ctx.codex_thread.is_some() {
            super::cloud_capacity::accepted(&st, &launch.account.id);
        }
        if ctx.codex_thread.is_none() && !matches!(result, CloudTurn::Stopped) {
            let lost = match &result {
                CloudTurn::Dropped(lost) => *lost,
                _ => Lost::new(Cause::AmbiguousStream, now_ms(), monitor.last_activity),
            };
            detached(&ctx, &mut monitor, Some(lost), item.as_ref())?;
            // This error is stored and shown. It quotes nothing the launcher printed.
            bail!(disconnect::no_task_id(lost));
        }
        if let Some(it) = &item {
            let next = match &result {
                CloudTurn::Done | CloudTurn::Failed(_) => None, // committed with the outcome
                CloudTurn::Expired => Some("cloud_pending"),
                CloudTurn::Busy if retries < 3 => Some("cloud_retry"),
                CloudTurn::Busy => Some("cloud_rejected"),
                CloudTurn::Dropped(_) | CloudTurn::Stopped | CloudTurn::Refused(_) => Some("cloud_uncertain"),
            };
            if let Some(next) = next { delivery(&ctx, it, "cloud_sending", next)?; }
        }
        drain = matches!(result, CloudTurn::Done | CloudTurn::Busy);
        match result {
            CloudTurn::Done => {
                report_branch(&ctx).await;
            }
            CloudTurn::Busy => {
                // Only this explicit rejection establishes that the prompt was not accepted.
                monitor.clear_receipt();
                monitor.last_busy = Some(now_ms());
                monitor.stream_generation = None;
                monitor.state = "busy".into();
                publish(&ctx, &monitor)?;
                if item.is_some() && retries < 3 {
                    retries += 1;
                    if !wait_or_cmd(&mut rx).await {
                        break;
                    }
                    continue;
                }
                pause_cloud(&st, &sink, &thread_id, ctx.generation)?;
                drain = false;
                ctx.add("system", "Council", "Codex rejected the message as busy after three retries. The queue is paused. Retry the oldest message when ready.", None, None, None);
                detached(&ctx, &mut monitor, None, None)?;
            }
            CloudTurn::Dropped(lost) => {
                pause_cloud(&st, &sink, &thread_id, ctx.generation)?;
                detached(&ctx, &mut monitor, Some(lost), item.as_ref())?;
            }
            CloudTurn::Expired => {
                // No spawn. Pause here in case the timeout is waiting for
                // the registry lock, then yield to the owning timer.
                pause_cloud(&st, &sink, &thread_id, ctx.generation)?;
                tokio::task::yield_now().await;
            }
            CloudTurn::Stopped | CloudTurn::Refused(_) => break,
            CloudTurn::Failed(cause) => {
                pause_cloud(&st, &sink, &thread_id, ctx.generation)?;
                // The outcome and its status signal are already committed.
                ctx.add("error", &ctx.label, cause.message(), Some(json!(cause)), None, None);
            }
        }
        retries = 0;
    }
    if ctx.status != "failed" {
        if ctx.status == "working" {
            monitor.stop_recovery();
            monitor.detach(now_ms());
            publish(&ctx, &monitor)?;
        }
        ctx.set_status("stopped", None);
        ctx.add("system", "Council", "Council stopped monitoring. Any cloud turn may continue in Codex. Resume restores only the local monitor.", None, None, None);
    }
    Ok(())
}

fn publish(ctx: &Ctx, monitor: &CloudMonitor) -> Result<()> {
    ctx.st.store.save_codex_observation(&ctx.thread_id, ctx.generation, &ctx.account_id,
        ctx.codex_thread.as_deref(), ctx.cloud_env.as_deref(), monitor)?;
    emit_monitor(ctx, monitor);
    Ok(())
}

fn emit_monitor(ctx: &Ctx, monitor: &CloudMonitor) {
    let status = monitor.status(ctx.generation, now_ms());
    emit(&ctx.sink, &ctx.thread_id, "cloud_monitor", json!({"monitor": monitor,
        "cloud_status": status, "session_id": ctx.codex_thread}));
}

#[derive(Debug)]
struct SupersededTerminal;
impl std::fmt::Display for SupersededTerminal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Cloud turn changed before terminal commit")
    }
}

// Only called after the fresh receipt and stream checks in cloud_turn. The
// durable outcome joins the same transaction as the worker, monitor and FIFO
// row. Never add another status writer after this commit.
fn publish_terminal(ctx: &mut Ctx, monitor: &mut CloudMonitor, item: Option<&Item>, error: Option<&str>) -> Result<bool> {
    let session = ctx.codex_thread.as_deref().context(SupersededTerminal)?;
    // The outcome is known after all, so the stream loss explains nothing.
    monitor.disconnect = None;
    let handoffs = ctx.st.store.handoffs.load(std::sync::atomic::Ordering::Acquire);
    let result = ctx.st.store.commit_codex_terminal(
        &ctx.thread_id, ctx.generation, &ctx.account_id, session, ctx.cloud_env.as_deref(),
        &ctx.stream_turn, monitor, item, error, |tx, worker, turn| {
            // The store lock is held. Use this transaction only.
            if handoffs {
                crate::optimization::notices::capture(tx, worker, turn)?;
            } else if worker.status == "idle" {
                // The heartbeat is off, but a lead's workers are still looked after.
                super::leads::turn_ended(tx, worker)?;
            }
            Ok(())
        },
    );
    match result {
        Ok(updated) => {
            monitor.clear_receipt();
            emit_monitor(ctx, monitor);
            if let Some(row) = updated {
                emit(&ctx.sink, &ctx.thread_id, "item_updated", json!({"item":row}));
            }
            let end = if error.is_some() { codex_health::End::Failed } else { codex_health::End::Completed };
            codex_health::ended(&ctx.st.store, &ctx.thread_id, &ctx.stream_turn, end);
            ctx.status_committed(if error.is_some() { "failed" } else { "idle" }, error, error.is_none());
            Ok(true)
        }
        Err(e) => {
            // A rollback is not a provider failure. Preserve the last
            // committed observation and let normal uncertain delivery hold
            // the FIFO. Never touch a replacement or an already settled turn.
            let current = ctx.st.store.thread(&ctx.thread_id).context(SupersededTerminal)?;
            if current.generation != ctx.generation || current.status != "working"
                || current.session_id != ctx.codex_thread || current.cloud_env != ctx.cloud_env
                || current.account_id.as_deref() != Some(ctx.account_id.as_str())
                || current.cloud_monitor.as_ref().and_then(|m| m.receipt_turn.as_deref()) != Some(ctx.stream_turn.as_str())
            {
                return Err(e.context(SupersededTerminal));
            }
            *monitor = current.cloud_monitor.context(SupersededTerminal)?;
            ctx.add("system", "Council", "Result could not be recorded. Check Codex before resolving delivery.", None, None, None);
            Ok(false)
        }
    }
}

/// `lost` is a stream loss and its cause. None is a detach that is not one
/// (a busy rejection): it records no cause and leaves an earlier one alone.
fn detached(ctx: &Ctx, monitor: &mut CloudMonitor, lost: Option<Lost>, item: Option<&Item>) -> Result<()> {
    let now = now_ms();
    let was_connected = !monitor.disconnected;
    if let Some(lost) = lost {
        monitor.transport_error = Some(now);
        disconnect::record(monitor, lost, &ctx.stream_turn, item.map(|it| it.id.as_str()),
            ctx.codex_thread.as_deref());
    }
    monitor.detach(now);
    if let Some(d) = monitor.disconnect.as_ref().filter(|d| d.turn.as_deref() == Some(ctx.stream_turn.as_str())) {
        codex_health::lost(&ctx.st.store, &ctx.stream_turn, d);
    }
    publish(ctx, monitor)?;
    if let Some(lost) = lost {
        announce(ctx, monitor)?;
        // Without a task the launch error says it. Fixed words, never the launcher's text.
        if let Some(said) = lost.said.filter(|_| ctx.codex_thread.is_some()) {
            ctx.add("system", "Council", &format!("{said}. That may be why Council lost sight of this task. Check the account before sending more work."), None, None, None);
        }
    } else if was_connected {
        ctx.add("system", "Council", &disconnect::notice(None), None, None, None);
    }
    Ok(())
}

/// One notice per recorded stream loss, however often its turn detaches and
/// whether or not the monitor had ever counted as connected.
///
/// The notice and the record's `noticed` mark are two writes, and either can
/// fail. The notice carries a reference derived from the record, and it is
/// looked up before it is written: writing it twice is impossible, and it is
/// only marked once it is known to exist. A notice that could not be written
/// stays unmarked and is tried again at the next detach or restore. A mark
/// that could not be stored is found again through the notice itself.
fn announce(ctx: &Ctx, monitor: &mut CloudMonitor) -> Result<()> {
    let Some(record) = monitor.disconnect.as_ref().filter(|d| !d.noticed) else { return Ok(()) };
    let key = disconnect::notice_ref(record);
    let mut noticed = record.clone();
    noticed.noticed = true;
    let store = &ctx.st.store;
    match store.item_by_ref(&ctx.thread_id, "system", &key) {
        Ok(Some(_)) => {}
        Ok(None) => {
            let data = json!({"disconnect": noticed});
            match store.add_item(&ctx.thread_id, "system", "Council", &disconnect::notice(Some(&noticed)), Some(&data), None, Some(&key)) {
                Ok(item) => emit_item(&ctx.sink, &item),
                Err(_) => return Ok(()),
            }
        }
        // Unknown whether it exists. Neither write nor mark.
        Err(_) => return Ok(()),
    }
    let mut marked = monitor.clone();
    marked.disconnect = Some(noticed);
    // Only a stored mark is kept in memory. A failure here is not a reason
    // to stop monitoring: the next publish or restore settles it.
    if publish(ctx, &marked).is_ok() { *monitor = marked; }
    Ok(())
}

fn quiet_timer(monitor: &CloudMonitor) -> tokio::time::Sleep {
    let age = monitor.inactivity_ms(now_ms()).unwrap_or_default();
    let remaining = (CloudMonitor::QUIET_MS - age).max(0) as u64;
    tokio::time::sleep(std::time::Duration::from_millis(remaining))
}

async fn warn_quiet(ctx: &Ctx, monitor: &mut CloudMonitor) -> Result<()> {
    if monitor.warned || !monitor.quiet(now_ms()) { return Ok(()); }
    monitor.warned = true;
    monitor.state = "stale".into();
    publish(ctx, monitor)?;
    let now = now_ms();
    let text = super::heartbeat::cloud_silence(monitor, ctx.generation, now);
    let status = monitor.status(ctx.generation, now);
    ctx.add("system", "Council", &text, Some(json!({"quiet_minutes": status.inactivity_age_minutes,
        "provider_progress_age_minutes": status.provider_progress_age_minutes})), None, None);
    if monitor.recovery.is_some() { return Ok(()); }
    if let Ok(t) = ctx.st.store.thread(&ctx.thread_id) {
        if t.generation != ctx.generation { return Ok(()); }
        super::coordinator::note(&ctx.st, &ctx.sink, &t.project_id, format!("[Council] Cloud worker {}. {text}", t.number)).await;
    }
    Ok(())
}

/// Wait before checking back, still taking commands. false = stop.
async fn wait_or_cmd(rx: &mut mpsc::UnboundedReceiver<Cmd>) -> bool {
    let sleep = tokio::time::sleep(cloud_retry());
    tokio::pin!(sleep);
    loop {
        tokio::select! {
            _ = &mut sleep => return true,
            c = rx.recv() => match c {
                Some(Cmd::Send(_) | Cmd::CloudWake | Cmd::CloudRelease) => {},
                Some(Cmd::Stop) | None => return false,
                _ => {}
            }
        }
    }
}

/// After a finished turn: say whether the branch is on GitHub, and at which commit.
async fn report_branch(ctx: &Ctx) {
    let Ok(mut t) = ctx.st.store.thread(&ctx.thread_id) else { return };
    let Ok(p) = ctx.st.store.project(&t.project_id) else { return };
    if crate::github::reservation::verify(&ctx.st, &mut t).await.is_err() { return; }
    match super::cloud::remote_head(&ctx.st, &p, &t).await {
        Ok(Some(sha)) => {
            let note = format!("Branch `{}` is on GitHub at {}.", t.branch.clone().unwrap_or_default(), &sha[..sha.len().min(8)]);
            ctx.add("system", "Council", &note, Some(json!({"branch_head": sha})), None, None);
        }
        Ok(None) => {
            ctx.add("system", "Council", &format!("Branch `{}` isn't on GitHub yet.", t.branch.clone().unwrap_or_default()), None, None, None);
        }
        Err(_) => {}
    }
}

// Only use the documented prompt-bearing interface. A cloud flag alone
// never authorizes a passive probe, empty prompt or synthetic check-in.
async fn supports_cloud(launch: &CloudLaunch, resume: bool) -> bool {
    let mut command = tokio::process::Command::new(&launch.program);
    command.stdin(std::process::Stdio::null());
    command.arg("exec");
    if resume {
        command.arg("resume");
    }
    let output = command.arg("--help").kill_on_drop(true).output();
    let Ok(Ok(out)) = tokio::time::timeout(std::time::Duration::from_secs(5), output).await else { return false };
    let help = String::from_utf8_lossy(&out.stdout);
    out.status.success() && ["--cloud", "--json"].iter().all(|flag| help.split_whitespace().any(|word| word == *flag))
}

/// kill_on_drop covers only the launcher. This extends it to the launcher's
/// process group on every exit from a spawned turn until it is disarmed.
/// Declare it after the child, so it drops while the group is still owned.
struct CloudGroup(Option<u32>);

impl Drop for CloudGroup {
    fn drop(&mut self) {
        if let Some(pid) = self.0 {
            // SAFETY: plain syscall on the process group we created for this child.
            unsafe {
                libc::killpg(pid as libc::pid_t, libc::SIGKILL);
            }
        }
    }
}

/// One signed-in exec invocation. The CLI can reuse item IDs on a new
/// explicit turn. Within a stream only new item progress ends silence.
#[derive(Default)]
pub(super) struct CloudStream {
    matched: bool,
    started: bool,
    progress: CodexProgress,
}

impl CloudStream {
    // The caller verifies every receipt against the pinned session first.
    // The return value gates timeline delivery, including results that
    // must not refresh either the progress clock or connectivity.
    pub(super) fn observe(&mut self, m: &mut CloudMonitor, v: &Value, generation: i64, now: i64) -> bool {
        let kind = v["type"].as_str().unwrap_or_default();
        match kind {
            "thread.started" if !self.matched => {
                self.matched = true;
            }
            _ if !self.matched => return false,
            "turn.started" if !self.started => {
                self.started = true;
                m.disconnected = false;
                m.state = if m.quiet(now) { "stale" } else { "live" }.into();
            }
            "item.started" | "item.updated" | "item.completed" => {
                let label = match self.progress.observe(v) {
                    Observation::Ignore => return false,
                    Observation::TimelineOnly => {
                        // Even a failed tool result rules out a safe busy retry.
                        // It also shows that this turn is the one running, so it
                        // ends a recovery hold. It is not progress.
                        self.started = true;
                        m.provider_evidence(generation, now, false);
                        return true;
                    }
                    Observation::Progress(label) => label,
                };
                self.started = true;
                m.disconnected = false;
                m.state = "live".into();
                m.since = now;
                m.last_activity = Some(now);
                m.warned = false;
                m.activity = Some(label.into());
            }
            "turn.completed" => {
                m.state = "completed".into();
                m.disconnected = true;
                m.stream_generation = None;
            }
            _ => return false,
        }
        if kind != "thread.started" {
            m.provider_evidence(generation, now, kind == "turn.completed");
        }
        if !m.disconnected { m.stream_generation = Some(generation); }
        m.last_event = Some(now);
        true
    }
}

/// How long to keep checking a finished turn's output before recording it.
const COMPLETION_GRACE: std::time::Duration = std::time::Duration::from_millis(250);

/// After Stop, output is read until none has come for this long. What the launcher had already
/// written arrives well within it, also when Council was too busy to have read it yet.
const STOP_QUIET: std::time::Duration = std::time::Duration::from_millis(50);
/// A launcher that keeps writing can't hold off Stop for longer than this. With the two waits of
/// 2 seconds that can follow, a stop stays within the 5 seconds its callers give it.
const STOP_LIMIT: std::time::Duration = std::time::Duration::from_millis(500);

/// None means Stop won before spawn, or found a completion that is now
/// recorded, read or still waiting to be. Any other stop after spawn leaves delivery uncertain. The
/// caller pauses any remaining unsent FIFO rows.
async fn cloud_turn(ctx: &mut Ctx, launch: &CloudLaunch, msg: &str, rx: &mut mpsc::UnboundedReceiver<Cmd>, monitor: &mut CloudMonitor, item: Option<&Item>) -> Result<Option<CloudTurn>> {
    let stopped = {
        let workers = ctx.st.workers.lock().await;
        let entry = workers.get(&ctx.thread_id).context("Cloud monitor stopped")?;
        entry.check_generation(ctx.generation)?;
        entry.stopped.clone()
    };
    let stop_guard = || stopped.lock().unwrap_or_else(|e| e.into_inner());
    if *stop_guard() { return Ok(None); }
    let mut current = ctx.st.store.thread(&ctx.thread_id)?;
    if current.generation != ctx.generation { bail!("Stale cloud launch"); }
    let resume = ctx.codex_thread.is_some();
    if resume {
        crate::github::reservation::verify(&ctx.st, &mut current).await?;
        if *stop_guard() { return Ok(None); }
    }
    let spec = Prepared { account: &launch.account, model: launch.model.as_deref(), effort: None };
    // Reject withdrawn coverage before even starting a capability probe.
    // Recheck after any awaits and on every OS spawn attempt below.
    verify_route(&ctx.st, &current, &spec, false)?;
    let supported = supports_cloud(launch, resume).await;
    if *stop_guard() { return Ok(None); }
    monitor.last_check = Some(now_ms());
    if !supported {
        monitor.state = "unsupported".into();
        publish(ctx, monitor)?;
        bail!("Could not verify Codex exec --cloud --json support. No prompt sent.");
    }
    publish(ctx, monitor)?;
    let project = ctx.st.store.project(&current.project_id)?;
    let repo = project.github_repo.as_deref().context("Missing cloud repository")?;
    // A monitor registered before the rename still owns its original clone.
    // Require that exact directory AND origin. Never rewrite the live launcher.
    let base = project.base_branch.as_deref().unwrap_or("main");
    let launcher_repo = current.original_repo(repo).filter(|old|
        launch.cwd == super::cloud::launcher_dir(&ctx.st, &project.id, old, base)
    ).unwrap_or(repo);
    let check_target = || {
        // Recheck on every invocation, including queued messages, stream recovery,
        // busy retries and ETXTBSY retries. Bind to the actual argv session.
        let t = ctx.st.store.thread(&ctx.thread_id)?;
        super::cloud::check_profile(&t.profile)?;
        if t.generation != ctx.generation || t.backend != "codex" || t.account_id.as_ref() != Some(&launch.account.id)
            || t.profile != current.profile || t.status != "working"
            || t.cloud_env != launch.env || t.session_id != ctx.codex_thread {
            bail!("Codex cloud session or account changed before dispatch");
        }
        if resume {
            crate::orchestration::dispatch::require_ready(&ctx.st, &t)?;
        } else if super::pause::is(&ctx.st, &t.project_id) {
            // Like a refusal: nothing was created, so the same worker goes back in the queue.
            bail!("{}: {}", super::cloud_capacity::REFUSED, super::cloud_capacity::PAUSED);
        }
        verify_route(&ctx.st, &t, &spec, false)?;
        ctx.st.store.check_cloud_turn(&current, ctx.codex_thread.is_none())
    };
    // Older installations used a different clone path. Passive restore never
    // prepares a launcher. Only an explicit follow-up may need a new clone.
    if resume && !launch.cwd.join(".git").exists() {
        check_target()?;
        if launch.cwd != super::cloud::launcher_dir(&ctx.st, &project.id, repo, base) {
            bail!("Cloud launcher destination changed before dispatch");
        }
        let prepared = super::cloud::prepare_launcher(&ctx.st, &project).await;
        if *stop_guard() { return Ok(None); }
        prepared.map_err(|_| anyhow::anyhow!("Could not prepare the cloud launcher. No prompt sent."))?;
    }
    let (env_set, env_remove) = crate::backends::account_env(&launch.account);
    let plan = crate::backends::CommandPlan { program: launch.program.clone(), args: launch.args(ctx.codex_thread.as_deref(), msg).into_iter().map(Into::into).collect(), env_set, env_remove, cwd: launch.cwd.clone(), preamble: None, background: true };
    if let Some(it) = item {
        delivery(ctx, it, it.status.as_deref().unwrap_or_default(), "cloud_sending")?;
    }
    let mut child = match plan.spawn_checked(|| {
        // Keep the database guard adjacent to spawn, after the local git process.
        let origin = super::cloud::check_launcher(&launch.cwd, launcher_repo);
        check_target()?;
        if let Some(it) = item {
            let head = ctx.st.store.cloud_head(&ctx.thread_id)?.context("Missing cloud follow-up")?;
            if head.id != it.id || head.status.as_deref() != Some("cloud_sending") {
                bail!("Cloud follow-up claim changed before dispatch");
            }
        }
        origin?;
        // Keep only this registration's lock through the OS spawn. All
        // launcher, route and FIFO checks above can run while Stop arrives.
        let guard = stop_guard();
        if *guard { bail!("Stopped before cloud dispatch"); }
        if monitor.deadline().is_some_and(|deadline| now_ms() >= deadline) {
            bail!("Cloud recovery expired before dispatch");
        }
        Ok(guard)
    }).await {
        Ok(child) => child,
        Err(error) => {
            let cancelled = *stop_guard();
            if !cancelled && monitor.deadline().is_some_and(|deadline| now_ms() >= deadline) {
                return Ok(Some(CloudTurn::Expired));
            }
            if let Some(it) = item {
                let next = if cancelled && it.status.as_deref() == Some("cloud_retry") {
                    "cloud_rejected"
                } else {
                    "cloud_pending"
                };
                delivery(ctx, it, "cloud_sending", next)?;
            }
            if cancelled { return Ok(None); }
            monitor.state = "unavailable".into();
            publish(ctx, monitor)?;
            return Err(error);
        }
    };
    ctx.dispatched = true;
    drop(child.stdin.take()); // the message is an argument; closing stdin starts the turn
    let pid = child.id();
    let mut group = CloudGroup(pid);
    let stdout = child.stdout.take().expect("piped");
    let mut stderr = child.stderr.take().expect("piped");
    // The provider progress known right now, for the diagnostic reader: 0 is none.
    let progress = std::sync::Arc::new(std::sync::atomic::AtomicI64::new(monitor.last_activity.unwrap_or(0)));
    let known = progress.clone();
    // The diagnostic so far, with when each part arrived, so a statement in it is dated by its
    // arrival and can be weighed against the output while the turn still runs.
    let said = std::sync::Arc::new(std::sync::Mutex::new(disconnect::Stderr::default()));
    let saying = said.clone();
    let mut err_reader = tokio::spawn(async move {
        let mut buf = [0u8; 4096];
        loop {
            let n = stderr.read(&mut buf).await.ok()?;
            let mut said = saying.lock().ok()?;
            if n == 0 { return (!said.truncated).then_some(()); }
            if said.bytes.len() + n > 32_000 {
                said.truncated = true;
            } else if !said.truncated {
                said.bytes.extend_from_slice(&buf[..n]);
                let last_progress = Some(known.load(std::sync::atomic::Ordering::Relaxed)).filter(|&at| at != 0);
                let total = said.bytes.len();
                said.arrived.push((total, disconnect::When { at: now_ms(), last_progress }));
            }
        }
    });
    let mut lines = BufReader::new(stdout).lines();
    let mut done = false;
    let mut completion = None;
    let mut commit_at = tokio::time::Instant::now();
    let mut stopping = false;
    let mut stop_by = commit_at;
    let mut eof = false;
    let mut failure = None;
    let mut busy = false;
    // Any unexpected event rules out a busy retry. Only lost, unreadable or
    // unbound output also hides how the turn ended.
    let mut retry_unsafe = false;
    let mut outcome_unknown = false;
    let mut stream = CloudStream::default();
    // Anything at all on stdout, even unreadable, may mean Codex accepted the task.
    let mut any_output = false;
    let mut seen = disconnect::Tracker::default();
    let echo = disconnect::Echo::new(msg);
    // The launcher's exit, with the time it was seen. It can come before or after its output closes.
    let mut exit = None;
    loop {
        progress.store(monitor.last_activity.unwrap_or(0), std::sync::atomic::Ordering::Relaxed);
        tokio::select! {
            status = child.wait(), if exit.is_none() => {
                exit = Some((status.ok(), disconnect::When { at: now_ms(), last_progress: monitor.last_activity }));
            }
            _ = quiet_timer(monitor), if !monitor.warned && !done && failure.is_none() => warn_quiet(ctx, monitor).await?,
            line = async {
                if !stopping { return Some(lines.next_line().await); }
                // Looks for output before it looks at the time.
                tokio::time::timeout(STOP_QUIET, lines.next_line()).await.ok()
            } => match line {
                None => break,
                Some(Ok(Some(l))) => {
                    any_output = true;
                    let Ok(v) = serde_json::from_str::<Value>(&l) else {
                        seen.note(Cause::MalformedStream, now_ms(), monitor.last_activity);
                        outcome_unknown = true;
                        continue;
                    };
                    let kind = v["type"].as_str().unwrap_or("");
                    // Even a late conflicting ID quarantines the session.
                    // A saved argv ID cannot authenticate a new stream.
                    if kind == "thread.started" || (v.get("thread_id").is_some() && ctx.codex_thread.is_some()) {
                        let id = v["thread_id"].as_str().unwrap_or_default();
                        ctx.st.store.pin_codex_receipt(&ctx.thread_id, ctx.generation,
                            &ctx.account_id, ctx.cloud_env.as_deref(), id)?;
                        ctx.codex_thread.get_or_insert_with(|| id.to_owned());
                        // The store has just pinned this ID for this stream. A loss
                        // recorded earlier in the same turn now belongs to that task.
                        if let Some(task) = ctx.codex_thread.as_deref() {
                            if disconnect::bind_task(monitor, &ctx.stream_turn, task) {
                                publish(ctx, monitor)?;
                            }
                        }
                    }
                    if done || failure.is_some() { continue; }
                    if kind == "error" || kind == "turn.failed" {
                        let message = v["error"]["message"].as_str().or(v["message"].as_str()).unwrap_or_default();
                        if stream_error(message) {
                            outcome_unknown = true;
                            // The same text decides the cause only if it is not the prompt's.
                            let cause = if echo.diagnostic(message).stream_error() {
                                Cause::StreamError
                            } else {
                                Cause::AmbiguousStream
                            };
                            seen.note(cause, now_ms(), monitor.last_activity);
                            // A loss the launcher already stated in its diagnostic came first, and keeps its time.
                            let stated = said.lock().ok().and_then(|said| said.stream_error(&echo, false));
                            detached(ctx, monitor, Some(seen.finish(disconnect::End { stream_error: stated, ..Default::default() })), item)?;
                        } else if rejected_busy(message) && message.trim().lines().count() == 1 {
                            busy = true;
                        } else if stream.matched && kind == "turn.failed" && !busy {
                            // An unknown cause is still terminal. A retryable hint
                            // never authorizes resending a possibly accepted prompt.
                            failure = Some(cloud_failure::classify(&v).unwrap_or_default());
                        } else if stream.matched && kind == "error" {
                            // Codex reports a server error before its turn.failed.
                            // Wait for that terminal event.
                            retry_unsafe = true;
                        } else {
                            // Unbound, or a failure that contradicts a busy rejection.
                            seen.note(Cause::AmbiguousStream, now_ms(), monitor.last_activity);
                            outcome_unknown = true;
                        }
                        continue;
                    }
                    // Revalidate model evidence even on a repeated receipt.
                    // No unbound event may reach orchestration or the timeline.
                    if stream.matched || kind == "thread.started" {
                        events::observe(&ctx.st.store, &ctx.thread_id, ctx.generation, &v)?;
                    }
                    // Keep validating task IDs for a short fixed time, so a
                    // conflicting receipt cannot follow a committed success.
                    // Never wait for EOF: a child can hold stdout open.
                    if kind == "turn.completed" && stream.matched {
                        let mut terminal = monitor.clone();
                        if stream.observe(&mut terminal, &v, ctx.generation, now_ms()) {
                            // The outcome is known. Do not let the recovery
                            // cutoff win while the commit is pending.
                            if monitor.recovery != terminal.recovery {
                                monitor.recovery = terminal.recovery.clone();
                                let _ = publish(ctx, monitor);
                            }
                            completion = Some((terminal, l));
                            done = true;
                            commit_at = tokio::time::Instant::now() + COMPLETION_GRACE;
                        }
                        continue;
                    }
                    if !stream.observe(monitor, &v, ctx.generation, now_ms()) {
                        // Unbound or malformed output could indicate acceptance.
                        // Never let a subsequent diagnostic cause a replay. An
                        // ordinary warning item leaves the outcome readable.
                        let lost = v["item"]["type"] == "error"
                            && stream_error(v["item"]["message"].as_str().unwrap_or_default());
                        let cause = if lost {
                            let verified = echo.diagnostic(v["item"]["message"].as_str().unwrap_or_default());
                            Some(if verified.stream_error() { Cause::StreamError } else { Cause::AmbiguousStream })
                        } else if kind.is_empty() {
                            Some(Cause::MalformedStream)
                        } else {
                            (!stream.matched).then_some(Cause::AmbiguousStream)
                        };
                        if let Some(cause) = cause {
                            seen.note(cause, now_ms(), monitor.last_activity);
                        }
                        outcome_unknown |= !stream.matched || kind.is_empty() || lost;
                        retry_unsafe |= !stream.started && kind != "thread.started";
                        continue;
                    }
                    if kind == "thread.started" {
                        monitor.receipt_turn = Some(ctx.stream_turn.clone());
                        monitor.receipt_item = item.map(|it| it.id.clone());
                        monitor.receipt_binding = ctx.codex_thread.clone().map(|session| ReceiptBinding {
                            generation: ctx.generation, session, account: ctx.account_id.clone(), env: ctx.cloud_env.clone(),
                        });
                    }
                    if stream.started {
                        disconnect::new_turn(monitor, &ctx.stream_turn);
                    }
                    publish(ctx, monitor)?;
                    for e in codex::parse_exec_line(&l) {
                        ctx.apply(e);
                    }
                }
                Some(Ok(None)) => { eof = true; break; }
                // This cannot undo a completion that was already verified.
                Some(Err(_)) => {
                    seen.note(Cause::ReadFailure, now_ms(), monitor.last_activity);
                    any_output = true;
                    outcome_unknown = true;
                    break;
                }
            },
            _ = tokio::time::sleep_until(commit_at), if completion.is_some() => break,
            _ = tokio::time::sleep_until(stop_by), if stopping => break,
            c = rx.recv(), if !stopping => match c {
                Some(Cmd::Send(_) | Cmd::CloudWake | Cmd::CloudRelease) => {},
                Some(Cmd::Stop) | None => {
                    stopping = true;
                    // The result, or a task ID that contradicts it, may be written but not read yet.
                    // Read what is waiting before ending the launcher, whose output then says nothing more.
                    stop_by = tokio::time::Instant::now() + STOP_LIMIT;
                }
                Some(Cmd::Interrupt) => {
                    ctx.add("system", "Council", "A running cloud task can't be interrupted from Council; open it on chatgpt.com/codex to stop it.", None, None, None);
                }
                Some(Cmd::Answer { .. } | Cmd::AllowSite { .. }) => {}
            }
        }
    }
    if stopping {
        // Also when the launcher has just exited: it can leave processes behind.
        // One that ignores SIGTERM must not hold the seat. Dropping the group
        // then kills whatever is left.
        terminate(pid);
        if completion.is_none() {
            let _ = tokio::time::timeout(std::time::Duration::from_secs(2), child.wait()).await;
            ctx.flush_raw();
            return Ok(Some(CloudTurn::Stopped));
        }
    }
    // When reading stopped, before any wait on the local process.
    let mut end = disconnect::End { eof, at: now_ms(), last_progress: monitor.last_activity, ..Default::default() };
    // Record a verified completion before any wait on the local process.
    if let Some((terminal, line)) = completion.take() {
        *monitor = terminal;
        if publish_terminal(ctx, monitor, item, None)? {
            for e in codex::parse_exec_line(&line) { ctx.apply(e); }
        } else {
            done = false;
            outcome_unknown = true;
            end.unrecorded = true;
        }
    }
    // The launcher may outlive its result or its stdout. Bound local cleanup.
    let mut exited = false;
    progress.store(monitor.last_activity.unwrap_or(0), std::sync::atomic::Ordering::Relaxed);
    if exit.is_none() {
        if let Ok(status) = tokio::time::timeout(std::time::Duration::from_secs(2), child.wait()).await {
            exit = Some((status.ok(), disconnect::When { at: now_ms(), last_progress: monitor.last_activity }));
        }
    }
    if let Some((Some(status), when)) = exit {
        exited = true;
        end.exit = Some((status.success(), status.code(), when));
        // Without EOF a descendant may still hold stdout. Keep the group
        // armed, so it cannot outlive a recorded completion or Stop.
        if eof { group.0 = None; }
    } else {
        outcome_unknown = true;
        terminate(pid);
        let _ = child.start_kill();
    }
    // A partial diagnostic cannot establish that a busy retry is safe.
    let complete = matches!(tokio::time::timeout(std::time::Duration::from_secs(2), &mut err_reader).await, Ok(Ok(Some(()))));
    if !complete { err_reader.abort(); }
    let said = said.lock().map(|mut said| std::mem::take(&mut *said)).unwrap_or_default();
    // Nor can one that isn't readable text.
    let err = String::from_utf8(said.bytes.clone()).ok().filter(|_| complete);
    outcome_unknown |= err.is_none();
    let err = err.unwrap_or_default();
    ctx.flush_raw();
    // No word of the diagnostic leaves this function. It is classified after
    // every echo of the prompt is taken out, and only fixed descriptions and
    // one validated number come back.
    let diagnostic = echo.diagnostic(&err);
    // A loss the launcher stated is dated by when that statement arrived.
    end.stream_error = if complete && !err.is_empty() { said.stream_error(&echo, true) } else { None };
    end.said = diagnostic.said();
    if done {
        return Ok((!stopping).then_some(CloudTurn::Done));
    }
    // Its completion could not be recorded.
    if stopping {
        return Ok(Some(CloudTurn::Stopped));
    }
    // A new task whose launcher exited after closing an empty stdout (no thread.started, no event,
    // not even an unreadable line) and said on stderr that it hit a capacity or rate limit: Codex
    // refused it, so the brief can be sent again later. Any other empty exit (a crash, a sign-in
    // or usage error) stays an uncertain launch that may exist in Codex.
    if !resume && ctx.codex_thread.is_none() && !any_output && eof && exited
        && super::cloud_capacity::capacity_refusal(&err) {
        // That routing is the queue's. What is said about it comes from the verified diagnostic alone.
        return Ok(Some(CloudTurn::Refused(diagnostic.refusal())));
    }
    let explicit_rejection = if err.trim().is_empty() { busy } else {
        err.trim().lines().count() == 1 && rejected_busy(&err)
    };
    if resume && !stream.started && failure.is_none() && !retry_unsafe && !outcome_unknown && explicit_rejection {
        return Ok(Some(CloudTurn::Busy));
    }
    if let Some(cause) = failure.filter(|_| !outcome_unknown && !stream_error(&err)) {
        let now = now_ms();
        monitor.provider_evidence(ctx.generation, now, true);
        monitor.last_event = Some(now);
        monitor.state = "failed".into();
        monitor.disconnected = true;
        monitor.stream_generation = None;
        if !publish_terminal(ctx, monitor, item, Some(cause.message()))? {
            end.unrecorded = true;
            return Ok(Some(CloudTurn::Dropped(seen.finish(end))));
        }
        return Ok(Some(CloudTurn::Failed(cause)));
    }
    // EOF, transport errors and unrecognised diagnostics are ambiguous.
    // Never resubmit a possibly accepted prompt or echo raw stderr.
    Ok(Some(CloudTurn::Dropped(seen.finish(end))))
}

#[cfg(test)]
mod registry_tests {
    use super::*;

    #[test]
    fn cloud_stream_requires_receipt_and_only_new_items_end_silence() {
        let at = 1_000_000;
        let late = at + 65 * 60_000;
        let receipt = json!({"type":"thread.started","thread_id":"pinned"});
        let turn = json!({"type":"turn.started"});
        let item = json!({"type":"item.completed","item":{"id":"i1","type":"agent_message"}});
        let mut stream = CloudStream::default();
        let mut m = CloudMonitor { since: at, last_activity: Some(at), warned: true, ..Default::default() };
        m.detach(late);
        for unbound in [&turn, &item, &json!({"type":"turn.completed"})] {
            assert!(!stream.observe(&mut m, unbound, 3, late));
        }
        assert_eq!(m.last_event, None);
        assert!(stream.observe(&mut m, &receipt, 3, late));
        assert!(stream.observe(&mut m, &turn, 3, late));
        assert!(!stream.observe(&mut m, &receipt, 3, late + 1));
        assert!(!stream.observe(&mut m, &turn, 3, late + 1));
        assert!(!stream.observe(&mut m, &json!({"type":"item.completed","item":{}}), 3, late + 1));
        assert_eq!(m.last_event, Some(late));
        assert_eq!(m.status(3, late).provider_status, "stale");
        assert_eq!(m.progress_age_minutes(late), Some(65));
        assert!(m.warned);
        assert!(stream.observe(&mut m, &item, 3, late + 2));
        assert_eq!(m.status(3, late + 2).connectivity, "confirmed");
        assert!(!m.warned);
        assert!(!stream.observe(&mut m, &item, 3, late + 3));
        let reordered = json!({"type":"item.started","item":{"id":"i1","type":"agent_message"}});
        assert!(!stream.observe(&mut m, &reordered, 3, late + 4));
        assert_eq!((m.since, m.last_event, m.last_activity), (late + 2, Some(late + 2), Some(late + 2)));
        assert_eq!(m.status(3, late + 2 + 65 * 60_000).provider_progress_age_minutes, Some(65));
    }

    #[test]
    fn cloud_plan_changes_renew_progress_but_replays_and_errors_keep_the_old_age() {
        let at = 1_000_000;
        let late = at + 65 * 60_000;
        let receipt = json!({"type":"thread.started","thread_id":"pinned"});
        let plan = |phase: &str, completed: bool| json!({"type":phase,"item":{
            "id":"plan","type":"todo_list","items":[{"text":"Test","completed":completed}]}});
        let first = plan("item.started", false);
        let update = plan("item.updated", true);
        let mut stream = CloudStream::default();
        let mut m = CloudMonitor::default();
        assert!(!stream.observe(&mut m, &update, 3, at));
        assert!(stream.observe(&mut m, &receipt, 3, at));
        assert!(stream.observe(&mut m, &first, 3, at));
        m.warned = true;
        m.detach(late);
        let stale = m.clone();
        for ignored in [
            plan("item.updated", false),
            json!({"type":"item.updated","item":{"id":"plan","type":"todo_list","items":[]}}),
            json!({"type":"item.completed","item":{"id":"diag","type":"error","message":"reconnecting"}}),
            json!({"type":"item.started","item":{"id":"unknown","type":"diagnostic"}}),
        ] {
            assert!(!stream.observe(&mut m, &ignored, 3, late));
        }
        assert_eq!(m, stale);
        assert_eq!(m.status(3, late).provider_progress_age_minutes, Some(65));
        assert!(stream.observe(&mut m, &update, 3, late));
        assert_eq!(m.activity.as_deref(), Some("Plan"));
        assert_eq!(m.status(3, late).connectivity, "confirmed");
        assert_eq!(m.progress_age_minutes(late), Some(0));
        assert!(!m.warned);

        let later = late + 65 * 60_000;
        m.warned = true;
        let prior = m.clone();
        assert!(!stream.observe(&mut m, &update, 3, later));
        assert!(!stream.observe(&mut m, &plan("item.updated", false), 3, later));
        let final_plan = plan("item.completed", true);
        assert!(stream.observe(&mut m, &final_plan, 3, later));
        assert!(!stream.observe(&mut m, &final_plan, 3, later));
        assert_eq!(m, prior);
        assert_eq!(m.status(3, later).connectivity, "unknown");
        assert_eq!(m.progress_age_minutes(later), Some(65));
    }

    #[test]
    fn cloud_failed_tool_is_delivered_once_without_reconnecting_or_allowing_retry() {
        let mut stream = CloudStream::default();
        let mut m = CloudMonitor { last_activity: Some(1), warned: true, disconnected: true, ..Default::default() };
        let receipt = json!({"type":"thread.started","thread_id":"pinned"});
        let failed = json!({"type":"item.completed","item":{"id":"cmd","type":"command_execution","exit_code":1}});
        let late = 1 + 65 * 60_000;
        assert!(stream.observe(&mut m, &receipt, 3, 1));
        let prior = m.clone();
        assert!(stream.observe(&mut m, &failed, 3, late));
        assert!(stream.started);
        assert!(!stream.observe(&mut m, &failed, 3, late));
        assert_eq!(m, prior);
        assert_eq!(m.progress_age_minutes(late), Some(65));
    }

    #[test]
    fn stream_turn_changes_after_completion_but_not_on_approval_or_steering() {
        for old in ["idle", "failed", "usage_limit"] {
            assert!(starts_stream_turn(old, "working"));
        }
        for old in ["starting", "working", "waiting_for_you"] {
            assert!(!starts_stream_turn(old, "working"));
        }
        assert!(!starts_stream_turn("working", "waiting_for_you"));
    }

    #[tokio::test]
    async fn exit_is_published_after_removal_even_with_unchanged_status() {
        let (_tmp, st, _, _, project) = super::super::tests::setup(false);
        let id = st.store.create_thread(&project.id, "Example", "task", "claude", "a", None, "read_only", "user").unwrap().id;
        let events = Arc::new(StdMutex::new(Vec::new()));
        let sink: Sink = {
            let st = st.clone();
            let id = id.clone();
            let events = events.clone();
            Arc::new(move |name, event| {
                assert_eq!(name, "thread-event");
                let registered = st.workers.try_lock().unwrap().contains_key(&id);
                assert_eq!(event["running"], registered);
                events.lock().unwrap().push(event);
            })
        };
        let (tx, _rx) = mpsc::unbounded_channel();
        let first = register(&st, &sink, &id, "a", 0, tx.clone()).await.unwrap().generation;
        assert!(register(&st, &sink, &id, "a", first, tx).await.is_err());
        assert_eq!(st.store.thread(&id).unwrap().generation, first);
        assert_eq!(status::after_exit("usage_limit", false, false), "usage_limit");
        unregister(&st.workers, &sink, &id, first).await;
        let (tx, _rx) = mpsc::unbounded_channel();
        assert!(register(&st, &sink, &id, "a", 0, tx.clone()).await.is_err());
        let next = register(&st, &sink, &id, "a", first, tx).await.unwrap().generation;
        assert!(next > first);
        {
            let workers = st.workers.lock().await;
            assert!(workers[&id].send_for_generation(first, Cmd::Stop).is_err());
            workers[&id].send_for_generation(next, Cmd::Interrupt).unwrap();
        }
        let mut rx = _rx;
        assert!(matches!(rx.try_recv(), Ok(Cmd::Interrupt)));
        // A delayed cleanup for the previous generation must be a no-op.
        unregister(&st.workers, &sink, &id, first).await;
        assert_eq!(st.workers.lock().await[&id].generation, next);
        let events = events.lock().unwrap();
        assert_eq!(events.len(), 3);
        assert_eq!(events[1], json!({"thread_id": id, "kind": "process", "generation": first, "running": false}));
    }

    #[tokio::test]
    async fn removal_claim_refuses_relaunch_until_released() {
        let (_tmp, st, sink, _, project) = super::super::tests::setup(false);
        let id = st.store.create_thread(&project.id, "Example", "task", "claude", "a", None, "read_only", "user").unwrap().id;
        let (tx, _rx) = mpsc::unbounded_channel();
        let claim = claim_removal(&st, &id).await.unwrap();
        assert!(claim_removal(&st, &id).await.is_err());
        let err = register(&st, &sink, &id, "a", 0, tx.clone()).await.unwrap_err();
        assert!(err.to_string().contains("being removed"), "{err}");
        assert_eq!(st.store.thread(&id).unwrap().generation, 0);
        assert!(st.workers.lock().await.is_empty());
        drop(claim);
        register(&st, &sink, &id, "a", 0, tx).await.unwrap();
    }
}

#[cfg(test)]
mod worker_tests {
    use super::*;

    #[tokio::test]
    async fn idle_retirement_respects_approvals_queued_work_generation_and_resume() {
        let (state, thread, spec) = fixture();
        let st = Arc::new(state);
        let id = &thread.id;
        let gen = thread.generation;
        let mut ctx = Ctx::local(&st, &st.sink(), &thread, &spec.account, &spec);
        let (tx, mut rx) = mpsc::unbounded_channel();
        st.workers.lock().await.insert(id.clone(), Registration::fixture(gen, tx.clone()));
        ctx.status = "idle".into();
        assert!(st.store.set_run_status(id, gen, "idle", None).unwrap());
        assert!(!ctx.retire_local(&rx).await);
        assert!(st.store.set_run_field(id, gen, "session_id", "resume-me").unwrap());
        ctx.starts_pending.insert(88);
        assert!(!ctx.may_retire());
        ctx.starts_pending.clear();
        ctx.codex_inputs.insert(89, "steer".into());
        assert!(!ctx.may_retire());
        ctx.codex_inputs.clear();
        ctx.turns_due = 1;
        assert!(!ctx.retire_local(&rx).await);
        ctx.turns_due = 0;
        ctx.status = "working".into();
        assert!(!ctx.may_retire());
        ctx.status = "idle".into();
        ctx.codex_turn = Some("live".into());
        assert!(!ctx.may_retire());
        ctx.codex_turn = None;
        let _approval = st.store.add_item(id, "approval", "Tool", "pending", None, Some("open"), None).unwrap();
        assert!(!ctx.retire_local(&rx).await);
        st.store.close_open_approvals(id).unwrap();
        tx.send(Cmd::Send("next".into())).unwrap();
        assert!(!ctx.retire_local(&rx).await);
        assert!(matches!(rx.try_recv(), Ok(Cmd::Send(_))));
        ctx.generation += 1;
        assert!(!ctx.retire_local(&rx).await);
        ctx.generation = gen;
        assert!(ctx.retire_local(&rx).await);
        assert!(!st.workers.lock().await.contains_key(id));
        let t = st.store.thread(id).unwrap();
        assert_eq!(t.status, "idle");
        assert_eq!(t.session_id.as_deref(), Some("resume-me"));
    }

    /// ChatGPT refuses to open a chat that was saved with a profile only Council knows.
    #[tokio::test]
    async fn codex_chats_rest_on_a_built_in_profile() {
        async fn line(ctx: &mut Ctx, v: Value) -> Vec<Value> {
            let mut out = vec![];
            codex_line(ctx, &mut out, v).await.unwrap();
            sent(out)
        }
        async fn say(ctx: &mut Ctx) -> Value {
            let mut out = vec![];
            send(ctx, &mut out, "go".into()).await.unwrap();
            sent(out).remove(0)
        }
        fn sent(out: Vec<u8>) -> Vec<Value> {
            String::from_utf8(out).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
        }
        let ok = |id: &Value| json!({"id": id, "result": {}});
        let refused = |id: &Value| json!({"id": id, "error": {"message": "unknown method"}});
        let started = |id: &Value| json!({"id": id, "result": {"turn": {"id": "t"}}});
        let note = |m: &str| json!({"method": m, "params": {"threadId": "s", "turn": {"id": "t", "status": "completed", "items": []}}});
        let goal = |status: &str| json!({"method": "thread/goal/updated", "params": {"threadId": "s", "goal": {"status": status}}});
        let (state, thread, spec) = fixture();
        let st = Arc::new(state);
        let new = || {
            let mut ctx = Ctx::local(&st, &st.sink(), &thread, &spec.account, &spec);
            ctx.kind = BackendKind::Codex;
            ctx.rpc_next = 2;
            ctx.thread_req_id = 2;
            ctx
        };
        let session = json!({"id": 2, "result": {"thread": {"id": "s"}}});

        // From the start, and again during each turn, which itself runs with Council's profile.
        let mut ctx = new();
        let rest = line(&mut ctx, session.clone()).await;
        assert_eq!(rest.len(), 1);
        assert_eq!(rest[0]["method"], "thread/settings/update");
        assert_eq!(rest[0]["params"], json!({"threadId": "s", "permissions": ":read-only"}));
        assert!(line(&mut ctx, ok(&rest[0]["id"])).await.is_empty());
        let turn = say(&mut ctx).await;
        assert_eq!(turn["params"]["permissions"], "council");
        // Codex may announce the turn before it answers the request. A helper's turn changes nothing.
        assert!(line(&mut ctx, note("turn/started")).await.is_empty());
        let rest = line(&mut ctx, started(&turn["id"])).await;
        assert_eq!(rest[0]["params"]["permissions"], ":read-only");
        line(&mut ctx, ok(&rest[0]["id"])).await;

        // While a goal is active Codex starts turns itself, so the chat keeps Council's profile.
        let back = line(&mut ctx, goal("active")).await;
        assert_eq!(back[0]["params"]["permissions"], "council");
        assert!(line(&mut ctx, note("turn/completed")).await.is_empty());
        let mut helper = goal("complete");
        helper["params"]["threadId"] = json!("another");
        assert!(line(&mut ctx, helper).await.is_empty());
        assert_eq!(line(&mut ctx, goal("complete")).await[0]["params"]["permissions"], ":read-only");

        // Two messages before Codex answers anything: it may refuse the first, so the second asks too.
        let mut ctx = new();
        let rest = line(&mut ctx, session.clone()).await;
        let (first, second) = (say(&mut ctx).await, say(&mut ctx).await);
        for turn in [&first, &second] {
            assert_eq!(turn["method"], "turn/start");
            assert_eq!(turn["params"]["permissions"], "council");
        }
        line(&mut ctx, ok(&rest[0]["id"])).await;
        assert!(line(&mut ctx, refused(&first["id"])).await.is_empty());
        assert_eq!(line(&mut ctx, started(&second["id"])).await[0]["params"]["permissions"], ":read-only");

        // An older Codex: no message to the user, no second try, and turns as before.
        let mut ctx = new();
        let rest = line(&mut ctx, session).await;
        let before = st.store.items(&thread.id, None).unwrap().len();
        assert!(line(&mut ctx, refused(&rest[0]["id"])).await.is_empty());
        assert_eq!(st.store.items(&thread.id, None).unwrap().len(), before);
        let turn = say(&mut ctx).await;
        assert!(turn["params"].get("permissions").is_none());
        assert!(line(&mut ctx, started(&turn["id"])).await.is_empty());
        assert!(line(&mut ctx, note("turn/started")).await.is_empty());
    }

    /// A tool call can outlive its turn: Codex ends the turn and reports the call's result later.
    /// No other end follows, so a chat set back to "working" by it would stay there.
    #[tokio::test]
    async fn late_codex_events_do_not_restart_a_finished_turn() {
        let note = |method: &str, turn: &str, mut params: Value| {
            params["threadId"] = json!("s");
            params["turnId"] = json!(turn);
            json!({"method": method, "params": params})
        };
        let started = |turn: &str| json!({"method": "turn/started", "params": {"threadId": "s", "turn": {"id": turn}}});
        let ended = |turn: &str| json!({"method": "turn/completed", "params": {"threadId": "s", "turn": {"id": turn, "status": "completed", "items": []}}});
        let call = |id: &str| json!({"item": {"type": "mcpToolCall", "id": id, "server": "council", "tool": "wait", "status": "inProgress"}});
        let result = |id: &str| json!({"item": {"type": "mcpToolCall", "id": id, "server": "council", "tool": "wait", "status": "completed"}});
        let (state, thread, spec) = fixture();
        let st = Arc::new(state);
        let (tx, mut rx) = mpsc::unbounded_channel();
        *st.status_tx.lock().unwrap() = Some(tx);
        let mut ctx = Ctx::local(&st, &st.sink(), &thread, &spec.account, &spec);
        ctx.kind = BackendKind::Codex;
        ctx.codex_thread = Some("s".into());
        async fn line(ctx: &mut Ctx, v: Value) {
            codex_line(ctx, &mut tokio::io::sink(), v).await.unwrap();
        }
        let status = || st.store.thread(&thread.id).unwrap().status;
        let tool = |id: &str| st.store.item_by_ref(&thread.id, "tool", id).unwrap().unwrap().status;
        let turns = || st.store.conn().query_row("SELECT count(*), count(end) FROM codex_turns", [], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))).unwrap();

        line(&mut ctx, started("one")).await;
        line(&mut ctx, note("item/started", "one", call("slow"))).await;
        line(&mut ctx, note("item/started", "one", call("slower"))).await;
        assert_eq!(status(), "working");
        line(&mut ctx, ended("one")).await;
        assert_eq!((status().as_str(), tool("slow").as_deref()), ("idle", Some("running")));
        let stream = ctx.stream_turn.clone();
        while rx.try_recv().is_ok() {}

        line(&mut ctx, note("item/completed", "one", result("slow"))).await;
        assert_eq!(tool("slow").as_deref(), Some("ok"), "its row still shows the result");
        for late in [
            note("item/started", "one", call("new")),
            note("item/agentMessage/delta", "one", json!({"delta": "Late"})),
            note("item/completed", "one", json!({"item": {"type": "agentMessage", "id": "m", "text": "Late"}})),
            note("turn/plan/updated", "one", json!({"plan": [{"step": "Late", "status": "completed"}]})),
        ] {
            line(&mut ctx, late).await;
        }
        assert_eq!((ctx.status.as_str(), status().as_str()), ("idle", "idle"));
        assert_eq!(ctx.stream_turn, stream);
        assert_eq!(turns(), (1, 1), "no turn was counted that never ends");
        assert!(rx.try_recv().is_err(), "nobody is told of a change");
        assert!(ctx.may_retire());

        // Codex starts the next turn itself (a goal). Its own events count, the first turn's still don't.
        line(&mut ctx, started("two")).await;
        line(&mut ctx, note("item/completed", "one", result("slower"))).await;
        assert_eq!(status(), "idle");
        line(&mut ctx, note("item/started", "two", call("next"))).await;
        assert_eq!(status(), "working");
        line(&mut ctx, ended("two")).await;
        line(&mut ctx, note("item/completed", "one", result("new"))).await;
        line(&mut ctx, note("item/completed", "two", result("next"))).await;
        assert_eq!(status(), "idle");
        assert_eq!(turns(), (2, 2));
    }

    /// Nor does answering a request that such a call makes after its turn ended.
    #[tokio::test]
    async fn answering_a_late_codex_request_leads_back_to_the_ended_turn() {
        let turn = |method: &str, id: &str, status: &str| json!({"method": method, "params": {"threadId": "s", "turn": {"id": id, "status": status, "items": []}}});
        let ask = |id: u64, turn: &str| json!({"id": id, "method": "item/commandExecution/requestApproval", "params": {"threadId": "s", "turnId": turn, "command": "touch x"}});
        async fn line(ctx: &mut Ctx, v: Value) {
            codex_line(ctx, &mut tokio::io::sink(), v).await.unwrap();
        }
        async fn reply(ctx: &mut Ctx, allow: bool) {
            assert_eq!(ctx.status, "waiting_for_you");
            let id = ctx.approvals.keys().next().unwrap().clone();
            answer(ctx, &mut tokio::io::sink(), &id, allow, false).await.unwrap();
        }
        for (end, rest) in [("completed", "idle"), ("failed", "failed")] {
            let (state, thread, spec) = fixture();
            let st = Arc::new(state);
            let mut ctx = Ctx::local(&st, &st.sink(), &thread, &spec.account, &spec);
            ctx.kind = BackendKind::Codex;
            ctx.codex_thread = Some("s".into());
            line(&mut ctx, turn("turn/started", "one", "inProgress")).await;
            line(&mut ctx, ask(1, "one")).await;
            reply(&mut ctx, true).await;
            assert_eq!(ctx.status, "working", "the turn still runs");
            line(&mut ctx, turn("turn/completed", "one", end)).await;
            assert_eq!(ctx.status, rest);
            for (id, allow) in [(2, true), (3, false)] {
                line(&mut ctx, ask(id, "one")).await;
                reply(&mut ctx, allow).await;
                assert_eq!((ctx.status.as_str(), st.store.thread(&thread.id).unwrap().status.as_str()), (rest, rest));
            }

            // A message sent while the request is open starts a turn, which the answer doesn't end.
            line(&mut ctx, ask(4, "one")).await;
            send(&mut ctx, &mut tokio::io::sink(), "go".into()).await.unwrap();
            reply(&mut ctx, true).await;
            assert_eq!(ctx.status, "working");
            line(&mut ctx, turn("turn/started", "two", "inProgress")).await;
            line(&mut ctx, ask(5, "two")).await;
            reply(&mut ctx, true).await;
            assert_eq!(ctx.status, "working");
            line(&mut ctx, turn("turn/completed", "two", "completed")).await;
            assert_eq!(ctx.status, "idle");
        }
    }

    fn fixture() -> (AppState, Thread, LaunchSpec) {
        let dir = std::path::Path::new("/run/media/system/NVME2TB/WAR/council-test");
        let paths = crate::paths::Paths::under(dir);
        let store = crate::store::Store::in_memory().unwrap();
        let project = store.create_project(&crate::store::ProjectInput { name: "Test".into(), short: "ts".into(), ..Default::default() }).unwrap();
        let thread = store.create_thread(&project.id, "Web", "read", "claude", "a", None, "read_only", "user").unwrap();
        let account = crate::backends::Account { id: "a".into(), kind: BackendKind::Claude, name: "fixture".into(), folder: None };
        let spec = LaunchSpec::chat_seat(dir.join("unused"), account, dir.to_owned());
        (AppState::new(paths, store, Default::default()), thread, spec)
    }

    #[tokio::test]
    async fn local_events_preserve_model_errors_and_clean_up_once() {
        for (kind, frame) in [
            (BackendKind::Claude, json!({"type":"system","subtype":"init","model":"other"})),
            (BackendKind::Codex, json!({"method":"thread/started","params":{"thread":{"model":"other"}}})),
        ] {
            let (state, thread, mut spec) = fixture();
            let st = Arc::new(state);
            spec.account.kind = kind;
            spec.model = Some("requested".into());
            st.store.set_thread_runner(&thread.id, kind.as_str(), &spec.account.id, spec.model.as_deref()).unwrap();
            let thread = st.store.thread(&thread.id).unwrap();
            events::begin_spec(&st.store, &thread.id, Some(&thread.project_id), Some(thread.generation), &spec).unwrap();
            let mut ctx = Ctx::local(&st, &st.sink(), &thread, &spec.account, &spec);
            let item = st.store.add_item(&thread.id, "approval", "Tool", "pending", None, Some("open"), None).unwrap();
            let (_tx, mut rx) = mpsc::unbounded_channel();
            let mut signals = 0;
            let line = frame.to_string();
            let error = local_events(&mut ctx, tokio::io::sink(), line.as_bytes(), &mut rx, true, || signals += 1).await.unwrap_err();
            assert_eq!(error.to_string(), format!("{} reported a different model than requested", kind.as_str()));
            assert_eq!(signals, 1);
            assert!(ctx.raw.is_empty());
            assert_eq!(st.store.event_count(&thread.id), 1);
            assert_eq!(st.store.item(&item.id).unwrap().status.as_deref(), Some("expired"));
        }
    }

    #[tokio::test]
    async fn local_events_terminate_on_failed_writes_and_stop_but_not_eof() {
        let (state, thread, spec) = fixture();
        let st = Arc::new(state);
        for cmd in [None, Some(Cmd::Send("test".into())), Some(Cmd::Interrupt), Some(Cmd::Stop)] {
            let mut ctx = Ctx::local(&st, &st.sink(), &thread, &spec.account, &spec);
            let item = st.store.add_item(&thread.id, "approval", "Tool", "pending", None, Some("open"), None).unwrap();
            ctx.approvals.insert(item.id.clone(), (json!("req"), json!({})));
            let cmd = cmd.unwrap_or_else(|| Cmd::Answer { item_id: item.id.clone(), allow: false, remember: false });
            let (stdin, reader) = tokio::io::duplex(1);
            drop(reader);
            let (stdout, _writer) = tokio::io::duplex(1);
            let (tx, mut rx) = mpsc::unbounded_channel();
            let stop = matches!(cmd, Cmd::Stop);
            tx.send(cmd).unwrap();
            drop(tx);
            let mut signals = 0;
            let result = local_events(&mut ctx, stdin, stdout, &mut rx, true, || signals += 1).await;
            assert_eq!(signals, 1);
            assert_eq!(ctx.stopping, stop);
            assert!(ctx.approvals.is_empty());
            if stop {
                result.unwrap();
            } else {
                assert_eq!(result.unwrap_err().downcast_ref::<std::io::Error>().unwrap().kind(), std::io::ErrorKind::BrokenPipe);
            }
            assert_eq!(st.store.item(&item.id).unwrap().status.as_deref(), Some("expired"));
        }
        let mut ctx = Ctx::local(&st, &st.sink(), &thread, &spec.account, &spec);
        let (_tx, mut rx) = mpsc::unbounded_channel();
        local_events(&mut ctx, tokio::io::sink(), tokio::io::empty(), &mut rx, true, || panic!("signaled on EOF")).await.unwrap();
    }

    /// A result that comes after the turn's end sets the chat back to "working", and no second end
    /// follows. The coordinator is idle again after a while, but never while something is under way.
    #[tokio::test]
    async fn a_coordinator_left_working_is_freed_unless_something_is_under_way() {
        let text = |t: &str| json!({"type":"assistant","message":{"content":[{"type":"text","text":t}]}}).to_string();
        let tool = json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"sleep 900"}}]}}).to_string();
        let result = json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"ok"}]}}).to_string();
        let end = json!({"type":"result","subtype":"success","is_error":false,"result":"ok"}).to_string();
        for (case, kind, owed, frames, freed) in [
            ("late text", "coordinator", 1, vec![text("a"), end.clone(), text("late")], true),
            ("late result", "coordinator", 1, vec![tool.clone(), end.clone(), text("late"), result.clone()], true),
            ("a turn is owed", "coordinator", 1, vec![text("a")], false),
            ("a second turn is owed", "coordinator", 2, vec![text("a"), end.clone(), text("b")], false),
            ("a tool runs in a turn nobody asked for", "coordinator", 1, vec![text("a"), end.clone(), tool.clone()], false),
            ("a worker", "worker", 1, vec![text("a"), end.clone(), text("late")], false),
        ] {
            let (state, thread, spec) = fixture();
            let st = Arc::new(state);
            st.store.conn().execute("UPDATE threads SET kind=?2, status='working' WHERE id=?1", [&thread.id, kind]).unwrap();
            let thread = st.store.thread(&thread.id).unwrap();
            let mut ctx = Ctx::local(&st, &st.sink(), &thread, &spec.account, &spec);
            ctx.status = "working".into();
            ctx.turns_due = owed;
            let (mut cli, stdout) = tokio::io::duplex(1 << 16);
            for f in &frames { cli.write_all(format!("{f}\n").as_bytes()).await.unwrap(); }
            let (tx, mut rx) = mpsc::unbounded_channel();
            let (seen, id) = (st.clone(), thread.id.clone());
            let watch = tokio::spawn(async move {
                tokio::time::sleep(LEFT_WORKING / 2).await;
                let before = seen.store.thread(&id).unwrap().status;
                tokio::time::sleep(LEFT_WORKING * 2).await;
                let after = seen.store.thread(&id).unwrap().status;
                // It was only marked. Whatever the CLI still says is taken as usual.
                cli.write_all(format!("{}\n", json!({"type":"assistant","message":{"content":[{"type":"text","text":"more"}]}})).as_bytes()).await.unwrap();
                tokio::time::sleep(LEFT_WORKING / 3).await;
                let again = seen.store.thread(&id).unwrap().status;
                tx.send(Cmd::Stop).unwrap();
                (before, after, again)
            });
            local_events(&mut ctx, tokio::io::sink(), stdout, &mut rx, true, || {}).await.unwrap();
            let (before, after, again) = watch.await.unwrap();
            assert_eq!((before.as_str(), after.as_str(), again.as_str()), ("working", if freed { "idle" } else { "working" }, "working"), "{case}");
            let told = st.store.items(&thread.id, None).unwrap().iter().filter(|i| i.text.contains("Council gives it its news now")).count();
            assert_eq!(told, freed as usize, "{case}");
        }
    }

    /// A worker on another device runs that device's own sign-in: its limit (here another
    /// account's weekly limit) must not hold back this account or rewrite its balance.
    #[tokio::test]
    async fn device_worker_limits_are_not_counted_against_the_account() {
        let (state, _, mut spec) = fixture();
        let st = Arc::new(state);
        let account = st.store.add_account(BackendKind::Claude, "apple", None).unwrap();
        let project = st.store.projects().unwrap().remove(0);
        let thread = st.store.create_thread(&project.id, "probe", "test", "claude", &account.id, None, "read_only", "user").unwrap();
        st.store.set_thread_worktree(&thread.id, "@laptop:~/.council/device-worktrees/probe", None, None).unwrap();
        spec.account = account.clone();
        spec.remote = Some(crate::backends::RemoteTarget { device: crate::devices::DeviceConfig { name: "laptop".into(), ..Default::default() }, forwards: vec![], verified: false });
        let mut ctx = Ctx::local(&st, &st.sink(), &thread, &account, &spec);
        let g = events::begin_spec(&st.store, &thread.id, Some(&project.id), Some(thread.generation), &spec).unwrap();
        let now = crate::store::now_ms() / 1000;
        for v in [
            json!({"type":"rate_limit_event","rate_limit_info":{"status":"rejected","rateLimitType":"seven_day","resetsAt":now+86400,"unifiedWindows":{"seven_day":{"utilization":1.0,"resetsAt":now+86400}}}}),
            json!({"type":"result","subtype":"success","is_error":true,"result":"You've hit your weekly limit","api_error_status":429,"permission_denials":[]}),
        ] {
            events::observe(&st.store, &thread.id, g, &v).unwrap();
            for e in claude::parse_line(&v.to_string()) { ctx.apply(e); }
        }
        assert_eq!(ctx.status, "usage_limit", "the worker itself still stops at the limit");
        assert!(!crate::chats::limits(&st).iter().any(|l| l.account_id == account.id));
        assert!(!crate::chats::exhausted(&st, &account.id));
        let rows: i64 = st.store.conn().query_row("SELECT count(*) FROM orchestration_usage WHERE account=?1", [&account.id], |r| r.get(0)).unwrap();
        assert_eq!(rows, 0);
        // Readings older versions recorded from device workers are dropped when Council opens.
        let c = st.store.conn();
        let row = json!({"account_id":account.id,"provider":"claude","observed_at_ms":crate::store::now_ms(),"weekly_remaining_pct":0.0,"weekly_reset_at_ms":(now+86400)*1000,"thread_id":thread.id});
        c.execute("INSERT INTO orchestration_usage VALUES(?1,?2)", rusqlite::params![account.id, row.to_string()]).unwrap();
        drop(c);
        assert!(crate::chats::exhausted(&st, &account.id));
        assert_eq!(events::forget_device_usage(&st.store.conn()).unwrap(), 1);
        assert!(!crate::chats::exhausted(&st, &account.id));
        // Once the device was checked to be signed in as this account, its limit is the account's.
        if let Some(r) = spec.remote.as_mut() { r.verified = true; }
        let mut ctx = Ctx::local(&st, &st.sink(), &thread, &account, &spec);
        st.store.conn().execute("DELETE FROM orchestration_runs WHERE id=?1", [&thread.id]).unwrap();
        let g = events::begin_spec(&st.store, &thread.id, Some(&project.id), Some(thread.generation), &spec).unwrap();
        let v = json!({"type":"rate_limit_event","rate_limit_info":{"status":"rejected","rateLimitType":"seven_day","resetsAt":now+86400,"unifiedWindows":{"seven_day":{"utilization":1.0,"resetsAt":now+86400}}}});
        events::observe(&st.store, &thread.id, g, &v).unwrap();
        for e in claude::parse_line(&v.to_string()) { ctx.apply(e); }
        assert!(crate::chats::exhausted(&st, &account.id));
        // Its stored balance is kept across a restart, so the limit isn't forgotten.
        assert_eq!(events::forget_device_usage(&st.store.conn()).unwrap(), 0);
        crate::chats::set_limit(&st, &st.sink(), &account.id, false, None);
        assert!(crate::chats::exhausted(&st, &account.id));
    }

    #[tokio::test]
    async fn t197_followup_dated_limit_survives_failed_turn() {
        let (state, _, mut spec) = fixture();
        let st = Arc::new(state);
        let account = st.store.add_account(BackendKind::Claude, "offline", None).unwrap();
        let project = st.store.projects().unwrap().remove(0);
        let thread = st.store.create_thread(&project.id, "probe", "test", "claude", &account.id, None, "read_only", "user").unwrap();
        spec.account = account.clone();
        let mut ctx = Ctx::local(&st, &st.sink(), &thread, &account, &spec);
        let g = events::begin_spec(&st.store, &thread.id, Some(&project.id), Some(thread.generation), &spec).unwrap();
        let mut apply = |v: Value| {
            events::observe(&st.store, &thread.id, g, &v).unwrap();
            for e in claude::parse_line(&v.to_string()) { ctx.apply(e); }
        };
        let now = crate::store::now_ms()/1000;
        let limit = || crate::chats::limits(&st).into_iter().find(|l|l.account_id == account.id).unwrap();
        apply(json!({"type":"rate_limit_event","rate_limit_info":{"status":"rejected","rateLimitType":"five_hour","resetsAt":now-1,"unifiedWindows":{"five_hour":{"utilization":1.0,"resetsAt":now-1}}}}));
        apply(json!({"type":"result","subtype":"success","is_error":true,"result":"Claude AI usage limit reached","permission_denials":[]}));
        assert_eq!(limit().resets_at, Some(now-1));
        apply(json!({"type":"rate_limit_event","rate_limit_info":{"status":"allowed","resetsAt":now+900,"unifiedWindows":{"five_hour":{"utilization":0.1,"resetsAt":now+900}}}}));
        assert!(!limit().limited);
        apply(json!({"type":"rate_limit_event","rate_limit_info":{"status":"rejected","rateLimitType":"seven_day","resetsAt":now+3600,"unifiedWindows":{"seven_day":{"utilization":1.0,"resetsAt":now+3600}}}}));
        apply(json!({"type":"result","subtype":"success","is_error":true,"result":"Claude AI usage limit reached","permission_denials":[]}));
        apply(json!({"type":"rate_limit_event","rate_limit_info":{"status":"allowed","resetsAt":now+7200,"unifiedWindows":{"five_hour":{"utilization":0.1,"resetsAt":now+7200}}}}));
        assert!(limit().limited);
        assert_eq!(limit().resets_at, Some(now+3600));
    }

    #[tokio::test]
    async fn orchestration_cloud_resume_keeps_original_request() {
        let (state, mut thread, _) = fixture();
        let store = &state.store;
        let account = crate::backends::Account { id: "a".into(), kind: BackendKind::Codex, name: "fake".into(), folder: None };
        thread.cloud = true;
        thread.session_id = Some("remote".into());
        events::begin(store, &thread.id, Some(&thread.project_id), &account, Some(thread.generation), Some("initial"), None).unwrap();
        let choice = |m: Option<&str>| crate::orchestration::resolve(store, &state.settings(), account.kind, None, None, m, None).unwrap();
        assert!(events::cloud_model(store, &thread, choice(None)).is_err());
        assert_eq!(events::cloud_model(store, &thread, choice(Some("initial"))).unwrap().as_deref(), Some("initial"));
        assert!(events::cloud_model(store, &thread, choice(Some("different"))).is_err());
        let mut effort = choice(None);
        effort.effort = Some("medium".into());
        assert!(events::cloud_model(store, &thread, effort).is_err());
    }

    #[tokio::test]
    async fn orchestration_switch_preserves_only_same_account() {
        let (state, thread, spec) = fixture();
        let store = &state.store;
        store.set_thread_session(&thread.id, Some("old")).unwrap();
        store.set_thread_runner(&thread.id, "claude", &spec.account.id, Some("manual")).unwrap();
        let same = store.thread(&thread.id).unwrap();
        assert_eq!(same.session_id.as_deref(), Some("old"));
        let g = events::begin(store, &thread.id, Some(&thread.project_id), &spec.account, Some(same.generation), Some("manual"), None).unwrap();
        store.set_thread_runner(&thread.id, "codex", "other", None).unwrap();
        assert!(store.thread(&thread.id).unwrap().session_id.is_none());
        events::observe(store, &thread.id, g, &json!({"type":"system","subtype":"init","model":"late"})).unwrap();
        let view = crate::orchestration::get(store, &json!({"scope":"global"})).unwrap();
        assert_eq!(view["agents"], json!([]));
        assert_eq!(view["models"], json!([]));
        let handoff = super::super::handoff_summary(&state, &thread, "previous").unwrap();
        for section in ["Task", "Decisions", "Files", "Tests", "Issues"] { assert!(handoff.contains(section)); }
    }

    #[tokio::test]
    async fn startup_status_failure_publishes_no_sender_or_grants() {
        let (mut state, thread, spec) = fixture();
        state.mcp_helper = Some(spec.program.clone());
        let st = Arc::new(state);
        st.store.conn().execute_batch("CREATE TRIGGER fail_start BEFORE UPDATE OF status ON threads
            WHEN new.status='starting' BEGIN SELECT RAISE(ABORT,'forced status failure'); END;").unwrap();
        let result = spawn(st.clone(), st.sink(), thread.id.clone(), thread.generation, spec, None).await;
        assert!(result.unwrap_err().to_string().contains("forced status failure"));
        assert!(!st.workers.lock().await.contains_key(&thread.id));
        assert!(!st.grants.has_thread(&thread.id));
        assert_eq!(st.store.thread(&thread.id).unwrap().generation, thread.generation);
        st.store.conn().execute_batch("DROP TRIGGER fail_start").unwrap();
        st.store.begin_local_run(&thread.id, "a", thread.generation).unwrap();
    }

    #[test]
    fn claude_cancel_expires_only_the_matching_live_web_request() {
        let (state, thread, spec) = fixture();
        let st = Arc::new(state);
        let mut ctx = Ctx::local(&st, &st.sink(), &thread, &spec.account, &spec);
        ctx.set_status("waiting_for_you", None);
        let waiting = st.store.thread(&thread.id).unwrap();
        let input = json!({"url": "https://example.org/path"});
        let mut add = |id: &str| {
            let it = st.store.add_item(&thread.id, "approval", "WebFetch", "fetch",
                Some(&json!({"input": input})), Some("open"), Some(id)).unwrap();
            ctx.approvals.insert(it.id.clone(), (json!(id), input.clone()));
            it
        };
        let first = add("one");
        let second = add("two");
        let cancel = |ctx: &mut Ctx, id: &str| {
            let frame = json!({"type": "control_cancel_request", "request_id": id});
            for e in claude::parse_line(&frame.to_string()) { ctx.apply(e); }
        };
        cancel(&mut ctx, "one");
        cancel(&mut ctx, "one");
        assert_eq!(st.store.item(&first.id).unwrap().status.as_deref(), Some("expired"));
        // Even a stale open row and waiting status cannot restore the grant.
        assert!(validate_site(&waiting, thread.generation, &first, ctx.approvals.get(&first.id), "example.org").is_err());
        validate_site(&waiting, thread.generation, &second, ctx.approvals.get(&second.id), "example.org").unwrap();
        assert_eq!(ctx.status, "waiting_for_you");
        cancel(&mut ctx, "two");
        assert!(ctx.approvals.is_empty());
        assert_eq!(ctx.status, "working");
        assert!(st.settings().allowed_sites.is_empty());
    }

    #[tokio::test]
    async fn only_requests_left_for_the_user_are_reported_once_each() {
        let (state, thread, spec) = fixture();
        let st = Arc::new(state);
        let (tx, mut rx) = mpsc::unbounded_channel();
        *st.status_tx.lock().unwrap() = Some(tx);
        let mut reported = || {
            let mut ids = vec![];
            while let Ok(ch) = rx.try_recv() { ids.extend(ch.request.map(|r| r.id)); }
            ids
        };
        let mut ctx = Ctx::local(&st, &st.sink(), &thread, &spec.account, &spec);
        let ask = |ctx: &mut Ctx, id: &str, command: &str| ctx.apply(BackendEvent::ApprovalNeeded {
            id: id.into(), tool: "Bash".into(), summary: command.into(), input: json!({"command": command}),
        });
        let open = || st.store.open_approvals().unwrap().into_iter().map(|(_, id)| id).collect::<Vec<_>>();

        st.settings.write().unwrap().auto_approve = "all".into();
        ask(&mut ctx, "auto", "git push");
        assert_eq!(ctx.status, "waiting_for_you");
        assert!(reported().is_empty(), "Council answers this one itself");
        ctx.apply(BackendEvent::TurnDone { ok: true, text: None, error: None, message: None });
        assert!(open().is_empty());

        st.settings.write().unwrap().auto_approve = "off".into();
        ask(&mut ctx, "one", "git push");
        ask(&mut ctx, "one", "git push");
        assert_eq!(reported(), open(), "the saved request, once");
        assert_eq!(open().len(), 1);
        // Same command, new request, while already waiting.
        ask(&mut ctx, "two", "git push");
        assert_eq!(reported(), open()[1..]);
        assert_eq!(open().len(), 2);

        // A card that no longer has a live request still ends with its turn.
        ctx.approvals.clear();
        ctx.apply(BackendEvent::TurnDone { ok: true, text: None, error: None, message: None });
        assert!(open().is_empty());
    }

    #[tokio::test]
    async fn reviews_stay_read_only_under_everything_but_leave_other_requests_to_the_user() {
        let (state, thread, spec) = fixture();
        let st = Arc::new(state);
        st.store.conn().execute("UPDATE threads SET created_by=?1 WHERE id=?2", [super::super::autopilot::ORIGIN, thread.id.as_str()]).unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();
        *st.status_tx.lock().unwrap() = Some(tx);
        let mut reported = || {
            let mut ids = vec![];
            while let Ok(ch) = rx.try_recv() { ids.extend(ch.request.map(|r| r.id)); }
            ids
        };
        st.settings.write().unwrap().auto_approve = "all".into();
        let mut ctx = Ctx::local(&st, &st.sink(), &thread, &spec.account, &spec);
        let ask = |ctx: &mut Ctx, id: &str, command: &str| {
            ctx.apply(BackendEvent::ApprovalNeeded { id: id.into(), tool: "Bash".into(), summary: command.into(), input: json!({"command": command}) });
            ctx.approvals.iter().find(|(_, (r, _))| *r == json!(id)).map(|(item, _)| item.clone()).unwrap()
        };

        // Reads: allowed by Council, nothing for the user.
        let read = ask(&mut ctx, "r", "git -C /repo show abc");
        assert!(!ctx.deny_notes.contains_key(&read));
        assert!(reported().is_empty());
        // Tests: declined with the exact `verify` call, not "the user denied this".
        let test = ask(&mut ctx, "t", "python3 -m pytest tests -q");
        assert!(ctx.deny_notes[&test].contains("`verify` tool with command \"python3 -m pytest tests -q\""), "{}", ctx.deny_notes[&test]);
        assert!(reported().is_empty());
        // Changes to the checkout: declined, never approved by Everything.
        for (id, c) in [("d", "rm -rf src"), ("s", "sed -i s/a/b/ x"), ("c", "git commit -am x")] {
            let item = ask(&mut ctx, id, c);
            assert!(ctx.deny_notes[&item].contains("read-only"), "{c}");
        }
        assert!(reported().is_empty());
        // Anything else waits for the user's own answer: Everything doesn't approve it, the
        // coordinator can't answer it.
        let other = ask(&mut ctx, "o", "python3 -c 'print(1)'");
        assert!(!ctx.deny_notes.contains_key(&other));
        assert_eq!(reported(), vec![other.clone()]);
        let t = st.store.thread(&thread.id).unwrap();
        let item = st.store.item(&other).unwrap();
        assert!(super::super::coordinator::approval_routine(&t, &item).is_none());
        assert!(is_review(&t));
        assert_eq!(st.store.item(&other).unwrap().status.as_deref(), Some("open"));
    }

    #[test]
    fn website_permission_requires_the_matching_live_open_request() {
        let store = crate::store::Store::in_memory().unwrap();
        let project = store.create_project(&crate::store::ProjectInput { name: "Test".into(), short: "ts".into(), ..Default::default() }).unwrap();
        let mut t = store.create_thread(&project.id, "Web", "read", "claude", "a", None, "read_only", "user").unwrap();
        t.status = "waiting_for_you".into();
        let live = (json!("req"), json!({"url": "https://www.example.org/docs"}));
        let mut item = store.add_item(&t.id, "approval", "WebFetch", "fetch", Some(&json!({"input": live.1})), Some("open"), Some("req")).unwrap();
        validate_site(&t, 0, &item, Some(&live), "example.org").unwrap();
        assert!(validate_site(&t, 0, &item, None, "example.org").is_err());
        assert!(validate_site(&t, 1, &item, Some(&live), "example.org").is_err());
        assert!(validate_site(&t, 0, &item, Some(&live), "other.org").is_err());
        let replaced = (json!("next"), live.1.clone());
        assert!(validate_site(&t, 0, &item, Some(&replaced), "example.org").is_err());
        item.status = Some("expired".into());
        assert!(validate_site(&t, 0, &item, Some(&live), "example.org").is_err());
    }
}
