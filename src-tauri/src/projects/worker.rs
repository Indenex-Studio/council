//! One long-running CLI process per worker.
//!
//! * Claude: `claude -p --input-format stream-json …`; messages are lines on stdin, approvals are
//!   `control_request`/`control_response`, Interrupt is a `control_request {subtype: interrupt}`.
//! * Codex: `codex app-server --listen stdio://` (JSON-RPC); `thread/start` or `thread/resume`, then
//!   `turn/start` (idle) or `turn/steer` (mid-turn); approvals are server requests we answer.
//!
//! Everything the CLI prints is stored raw (events table) and turned into timeline items and a status.

use super::status;
use crate::orchestration::events;
use crate::backends::{claude, codex, BackendEvent, BackendKind, LaunchSpec};
use crate::chats::Sink;
use crate::state::AppState;
use crate::store::{Item, Thread};
use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

#[derive(Debug)]
pub enum Cmd {
    Send(String),
    /// `remember`: also allow the same thing for the rest of this thread.
    Answer { item_id: String, allow: bool, remember: bool },
    AllowSite { item_id: String, generation: i64, site: String, result: tokio::sync::oneshot::Sender<Result<()>> },
    Interrupt,
    Stop,
}

pub struct Registration {
    generation: i64,
    pub(super) tx: mpsc::UnboundedSender<Cmd>,
}

impl Registration {
    #[cfg(test)]
    pub(crate) fn fixture(generation: i64, tx: mpsc::UnboundedSender<Cmd>) -> Self {
        Self { generation, tx }
    }

    pub(crate) fn send_for_generation(&self, generation: i64, cmd: Cmd) -> Result<()> {
        if self.generation != generation {
            bail!("The running seat changed. Refresh before trying again.");
        }
        self.tx.send(cmd).map_err(|_| anyhow::anyhow!("This seat has stopped"))
    }
}

pub type Workers = tokio::sync::Mutex<HashMap<String, Registration>>;

#[cfg(test)]
async fn register(st: &AppState, sink: &Sink, id: &str, account: &str, expected_generation: i64, local: bool, tx: mpsc::UnboundedSender<Cmd>) -> Result<Thread> {
    register_prepared(st,sink,id,account,expected_generation,local,tx,None,None,false).await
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

async fn register_prepared(st: &AppState, sink: &Sink, id: &str, account: &str, expected_generation: i64, local: bool, tx: mpsc::UnboundedSender<Cmd>, prepared:Option<Prepared<'_>>,switch:Option<&Thread>,create:bool) -> Result<Thread> {
    let mut entries = st.workers.lock().await;
    if entries.contains_key(id) {
        bail!("This worker is already running");
    }
    let mut candidate = st.store.thread(id)?;
    if let Some(target)=switch {
        if target.generation!=candidate.generation || target.session_id.is_some() && target.session_id!=candidate.session_id {
            bail!("The session changed before dispatch");
        }
        candidate.account_id=target.account_id.clone();
        candidate.backend=target.backend.clone();
        candidate.model=target.model.clone();
    }
    let planned = crate::orchestration::dispatch::snapshot(st, &candidate)?;
    if let Some(plan) = &planned {
        crate::orchestration::dispatch::check(plan, &candidate)?;
    }
    if let Some(spec)=prepared {
        verify_route(st, &candidate, &spec, local)?;
    }
    if planned.is_some(){
        st.store.conn().execute("INSERT OR IGNORE INTO orchestration_tasks(id,body) VALUES(?, '{}')", [id])?;
    }
    // Reserve only after checking for a duplicate. Registry notifications
    // and persisted output must refer to the same generation.
    let thread = if local {
        st.store.begin_prepared_run(id, account, expected_generation,switch)?
    } else {
        st.store.begin_codex_run(id, account, expected_generation, create)?
    };
    let generation = thread.generation;
    entries.insert(id.to_owned(), Registration { generation, tx });
    drop(entries);
    emit(sink, id, "process", json!({"generation": generation, "running": true}));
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
pub async fn spawn(st: Arc<AppState>, sink: Sink, thread_id: String, expected_generation: i64, spec: LaunchSpec, first: Option<String>) -> Result<()> {
    spawn_prepared(st,sink,thread_id,expected_generation,spec,first,None).await
}

pub(super) async fn spawn_prepared(st: Arc<AppState>, sink: Sink, thread_id: String, expected_generation: i64, mut spec: LaunchSpec, first: Option<String>,switch:Option<&Thread>) -> Result<()> {
    let has_first = first.is_some();
    let (tx, rx) = mpsc::unbounded_channel();
    let thread = register_prepared(&st, &sink, &thread_id, &spec.account.id, expected_generation, true, tx.clone(),Some(Prepared{account:&spec.account,model:spec.model.as_deref(),effort:spec.effort.as_deref()}),switch,false).await?;
    super::attach_worker_tools(&st, &thread, &mut spec);
    let generation = thread.generation;
    let sink = run_sink(sink, &thread);
    if let Some(m) = first {
        let _ = tx.send(Cmd::Send(m));
    }

    emit(&sink, &thread_id, "status", json!({"status": "starting"}));
    super::status_changed(&st, &thread_id, &thread.status, "starting");
    tokio::spawn(async move {
        let r = run(st.clone(), sink.clone(), thread, spec, rx, has_first).await;
        finish(&st, &sink, &thread_id, generation, r, true).await;
    });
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
    if let Err(e) = result {
        let msg = format!("{e:#}");
        let old = st.store.thread(id).map(|t| t.status).unwrap_or_default();
        if !st.store.set_run_status(id, generation, "failed", Some(&msg)).unwrap_or(false) {
            unregister(&st.workers, sink, id, generation).await;
            return;
        }
        super::status_changed(st, id, &old, "failed");
        if let Ok(it) = st.store.add_item(id, "error", "Council", &msg, None, None, None) {
            emit_item(sink, &it);
        }
        emit(sink, id, "status", json!({"status": "failed", "error": msg}));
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
    /// Codex protocol state
    rpc_next: u64,
    init_id: u64,
    thread_req_id: u64,
    resuming: bool,
    codex_thread: Option<String>,
    codex_turn: Option<String>,
    queued: Vec<String>,
    spec: LaunchSpec,
}

fn starts_stream_turn(old: &str, new: &str) -> bool {
    !status::RUNNING.contains(&old) && status::RUNNING.contains(&new)
}

impl Ctx {
    fn local(st: &Arc<AppState>, sink: &Sink, thread: &Thread, account: &crate::backends::Account, spec: &LaunchSpec) -> Self {
        Self {
            st: st.clone(),
            sink: sink.clone(),
            thread_id: thread.id.clone(),
            generation: thread.generation,
            kind: account.kind,
            account_id: account.id.clone(),
            label: account.name.clone(),
            status: "starting".into(),
            stream_turn: uuid::Uuid::new_v4().to_string(),
            stream_message: None,
            interrupting: false,
            stopping: false,
            raw: vec![],
            approvals: HashMap::new(),
            rpc_next: 0,
            init_id: 0,
            thread_req_id: 0,
            resuming: false,
            codex_thread: None,
            codex_turn: None,
            queued: vec![],
            spec: spec.clone(),
        }
    }

    fn set_status(&mut self, s: &str, error: Option<&str>) {
        if self.status == s && error.is_none() {
            return;
        }
        let old = std::mem::replace(&mut self.status, s.to_string());
        if !self.st.store.set_run_status(&self.thread_id, self.generation, s, error).unwrap_or(false) {
            return;
        }
        if starts_stream_turn(&old, s) {
            self.stream_turn = uuid::Uuid::new_v4().to_string();
            self.stream_message = None;
        }
        super::status_changed(&self.st, &self.thread_id, &old, s);
        emit(&self.sink, &self.thread_id, "status", json!({"status": s, "error": error, "turn_id": self.stream_turn}));
    }

    fn add(&self, kind: &str, label: &str, text: &str, data: Option<Value>, status: Option<&str>, ref_: Option<&str>) -> Option<Item> {
        let it = self.st.store.add_item(&self.thread_id, kind, label, text, data.as_ref(), status, ref_).ok()?;
        emit_item(&self.sink, &it);
        Some(it)
    }

    fn activity(&self, text: &str) {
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
        if let Some(s) = status::after_event(&self.status, &e, self.interrupting) {
            // An approval answer, not a later event, moves us out of "waiting for you".
            if !(self.status == "waiting_for_you" && s == "working") {
                self.set_status(s, None);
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
                let k = serde_json::to_value(&kind).unwrap_or(Value::Null);
                self.add("tool", k.as_str().unwrap_or("other"), &title, Some(json!({"input": input})), Some("running"), Some(&id));
            }
            BackendEvent::ToolResult { id, output, is_error } => {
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
                if let Some(it) = self.add("approval", &tool, &summary, Some(json!({"tool": tool, "input": input})), Some("open"), Some(&id)) {
                    self.approvals.insert(it.id.clone(), (req_id, input.clone()));
                    // The coordinator plans and delegates; with "coordinator delegates" on (the default),
                    // its requests to change things are declined for it instead of waiting for the user.
                    let coordinator = self.st.store.thread(&self.thread_id).map(|t| t.kind == "coordinator").unwrap_or(false);
                    let mode = self.st.settings().auto_approve;
                    let auto = if coordinator {
                        None
                    } else if mode == "reads" || mode == "routine" {
                        super::routine::read_only(&tool, &input).map(|c| ("a read-only command", c)).or_else(|| super::routine::stdin_routine(&input).map(|c| ("input to a terminal it already started", c))).or_else(|| {
                            (mode == "routine").then(|| super::routine::routine(&tool, &input)).flatten().map(|c| ("a routine command", c))
                        })
                    } else {
                        None
                    };
                    if let Some((what, cmd)) = auto {
                        let (st, tid, iid) = (self.st.clone(), self.thread_id.clone(), it.id.clone());
                        tokio::spawn(async move {
                            let _ = super::answer(&st, &tid, &iid, true, false).await;
                        });
                        let short: String = cmd.chars().take(120).collect();
                        self.activity(&format!("Council allowed {what}: {short}"));
                    } else if coordinator && self.st.settings().coordinator_delegates {
                        let (st, tid, iid) = (self.st.clone(), self.thread_id.clone(), it.id.clone());
                        tokio::spawn(async move {
                            let _ = super::answer(&st, &tid, &iid, false, false).await;
                        });
                        self.activity("Asked to change something itself; Council declined it (the coordinator delegates to workers)");
                    } else {
                        self.activity(&format!("Waiting for you: {summary}"));
                    }
                }
            }
            BackendEvent::Denied { tool, input } => {
                // Skip denials the user made themselves in an approval card.
                let mine = self.st.store.items(&self.thread_id, None).unwrap_or_default().iter().any(|i| {
                    i.kind == "approval" && i.status.as_deref() == Some("denied") && i.data.as_ref().map(|d| d["input"] == input).unwrap_or(false)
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
            BackendEvent::TurnDone { ok, message, error, .. } => {
                if !self.approvals.is_empty() {
                    self.approvals.clear();
                    let _ = self.st.store.close_open_approvals(&self.thread_id);
                }
                if !ok && !self.interrupting {
                    let m = message.unwrap_or_else(|| "The turn failed".into());
                    self.add("error", &self.label.clone(), &m, Some(json!({"error": error})), None, None);
                    if self.status == "usage_limit" {
                        crate::chats::set_limit(&self.st, &self.sink, &self.account_id, true, None);
                    }
                } else if self.interrupting {
                    self.add("system", "Council", "Interrupted.", None, None, None);
                }
                self.interrupting = false;
                self.codex_turn = None;
                self.flush_raw();
            }
            BackendEvent::UserEcho { .. } => {}
        }
    }
}

async fn write_line(stdin: &mut tokio::process::ChildStdin, line: &str) -> Result<()> {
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

async fn run(st: Arc<AppState>, sink: Sink, thread: Thread, mut spec: LaunchSpec, mut rx: mpsc::UnboundedReceiver<Cmd>, has_first: bool) -> Result<()> {
    let thread_id = thread.id.clone();
    let generation = thread.generation;
    let account = st.store.account(thread.account_id.as_deref().unwrap_or("")).context("This worker's account was removed in Settings")?;
    // Codex may refuse an override for a plugin-provided MCP server; drop it and try again.
    for attempt in 0..8 {
        let mut ctx = Ctx::local(&st, &sink, &thread, &account, &spec);
        // Reservation and process creation run in different tasks. Recheck
        // policy and time-limited evidence for every attempt, including retries.
        let current = st.store.thread(&thread_id)?;
        if current.generation != generation { bail!("Stale launch"); }
        verify_route(&st, &current, &Prepared { account: &spec.account, model: spec.model.as_deref(), effort: spec.effort.as_deref() }, true)?;
        if attempt == 0 {
            events::begin_spec(&st.store, &thread_id, Some(&thread.project_id), Some(generation), &spec)?;
        }
        let plan = crate::backends::plan(&spec);
        let mut child = plan.spawn_checked(|| {
            let t = st.store.thread(&thread_id)?;
            if t.cloud || t.generation != generation { bail!("Local worker changed before launch"); }
            if t.kind == "worker" && t.branch.is_some() { st.store.check_worker_target(&t, None)?; }
            verify_route(&st,&t,&Prepared {account:&spec.account,model:spec.model.as_deref(),effort:spec.effort.as_deref()},true)
        }).await.with_context(|| format!("could not start {}", plan.program.display()))?;
        let pid = child.id();
        let mut stdin = child.stdin.take().expect("piped");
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

        if account.kind == BackendKind::Codex {
            ctx.rpc_next = 1;
            ctx.init_id = 1;
            write_line(&mut stdin, &codex::rpc_request(1, "initialize", codex::initialize_params())).await?;
        }

        let mut lines = BufReader::new(stdout).lines();
        let mut initialized = account.kind == BackendKind::Claude;
        if account.kind == BackendKind::Claude && !has_first {
            // Claude prints nothing until it gets a message: it is ready and waiting.
            ctx.set_status("idle", None);
        }
        loop {
            tokio::select! {
                // Consume already-readable cancellation frames before a queued answer.
                biased;
                line = lines.next_line() => match line {
                    Ok(Some(l)) => {
                        ctx.raw.push(l.clone());
                        if ctx.raw.len() >= 200 { ctx.flush_raw(); }
                        match account.kind {
                            BackendKind::Claude => {
                                if let Ok(v) = serde_json::from_str::<Value>(&l) {
                                    events::observe(&st.store, &thread_id, generation, &v)?;
                                }
                                for e in claude::parse_line(&l) { ctx.apply(e); }
                            }
                            BackendKind::Codex => {
                                let Ok(v) = serde_json::from_str::<Value>(&l) else { continue };
                                if v.get("id") == Some(&json!(ctx.init_id)) && v.get("method").is_none() {
                                    initialized = true;
                                }
                                codex_line(&mut ctx, &mut stdin, v).await?;
                            }
                        }
                    }
                    _ => break,
                },
                cmd = rx.recv() => match cmd {
                    Some(Cmd::Stop) | None => {
                        ctx.stopping = true;
                        terminate(pid);
                        break;
                    }
                    Some(Cmd::Send(text)) => send(&mut ctx, &mut stdin, text).await?,
                    Some(Cmd::Answer { item_id, allow, remember }) => {
                        if ctx.approvals.contains_key(&item_id) {
                            answer(&mut ctx, &mut stdin, &item_id, allow, remember).await?;
                        }
                    }
                    Some(Cmd::AllowSite { item_id, generation, site, result }) => {
                        let _ = result.send(allow_site(&mut ctx, &mut stdin, &item_id, generation, &site).await);
                    }
                    Some(Cmd::Interrupt) => interrupt(&mut ctx, &mut stdin).await?,
                },
            }
        }
        drop(stdin);
        if tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await.is_err() {
            let _ = child.kill().await;
        }
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), err_reader).await;
        let err_text = err_buf.lock().unwrap_or_else(|p| p.into_inner()).clone();
        ctx.flush_raw();

        if account.kind == BackendKind::Codex && !initialized && !ctx.stopping {
            if let Some(name) = codex::refused_mcp_override(&err_text) {
                spec.disable_mcp.retain(|n| *n != name);
                // Put back the messages that were waiting, then retry.
                while let Ok(c) = rx.try_recv() {
                    if let Cmd::Send(t) = c {
                        ctx.queued.push(t);
                    }
                }
                let (tx2, rx2) = mpsc::unbounded_channel();
                for q in ctx.queued.drain(..) {
                    let _ = tx2.send(Cmd::Send(q));
                }
                {
                    let mut workers = st.workers.lock().await;
                    let Some(entry) = workers.get_mut(&thread_id).filter(|entry| entry.generation == generation) else {
                        return Ok(());
                    };
                    entry.tx = tx2;
                }
                rx = rx2;
                continue;
            }
        }

        let _ = st.store.close_open_approvals(&thread_id);
        let final_status = status::after_exit(&ctx.status, ctx.stopping);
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
        return Ok(());
    }
    bail!("Codex refused to start with Council's settings (see the thread's raw events)")
}

async fn send(ctx: &mut Ctx, stdin: &mut tokio::process::ChildStdin, text: String) -> Result<()> {
    let t = ctx.st.store.thread(&ctx.thread_id)?;
    if t.cloud || t.generation != ctx.generation { bail!("Local worker changed before send"); }
    if t.kind == "worker" && t.branch.is_some() { ctx.st.store.check_worker_target(&t, None)?; }
    match ctx.kind {
        BackendKind::Claude => write_line(stdin, &claude::user_message_line(&text)).await?,
        BackendKind::Codex => match (&ctx.codex_thread, &ctx.codex_turn) {
            (None, _) => {
                ctx.queued.push(text);
                return Ok(());
            }
            (Some(t), Some(turn)) => {
                ctx.rpc_next += 1;
                write_line(stdin, &codex::rpc_request(ctx.rpc_next, "turn/steer", codex::turn_steer_params(t, turn, &text))).await?;
            }
            (Some(t), None) => {
                ctx.rpc_next += 1;
                write_line(stdin, &codex::rpc_request(ctx.rpc_next, "turn/start", codex::turn_start_params(t, &text))).await?;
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

async fn allow_site(ctx: &mut Ctx, stdin: &mut tokio::process::ChildStdin, id: &str, generation: i64, site: &str) -> Result<()> {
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

async fn answer(ctx: &mut Ctx, stdin: &mut tokio::process::ChildStdin, item_id: &str, allow: bool, remember: bool) -> Result<()> {
    let Some((req, input)) = ctx.approvals.remove(item_id) else {
        bail!("That request isn't open any more");
    };
    match ctx.kind {
        BackendKind::Claude => {
            let id = req.as_str().unwrap_or_default();
            write_line(stdin, &claude::approval_line(id, allow, &input, "The user denied this in Council")).await?;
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
        ctx.set_status("working", None);
    }
    Ok(())
}

async fn interrupt(ctx: &mut Ctx, stdin: &mut tokio::process::ChildStdin) -> Result<()> {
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

/// One JSON-RPC message from `codex app-server`.
async fn codex_line(ctx: &mut Ctx, stdin: &mut tokio::process::ChildStdin, v: Value) -> Result<()> {
    events::observe(&ctx.st.store, &ctx.thread_id, ctx.generation, &v)?;
    let method = v.get("method").and_then(Value::as_str).map(String::from);
    let has_id = v.get("id").is_some();
    match (method.as_deref(), has_id) {
        // A response to one of our requests.
        (None, true) => {
            let id = v["id"].as_u64().unwrap_or(0);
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
                let queued: Vec<String> = ctx.queued.drain(..).collect();
                for q in queued {
                    send(ctx, stdin, q).await?;
                }
            } else if let Some(err) = v.get("error") {
                ctx.add("error", "Codex", err["message"].as_str().unwrap_or("request failed"), None, None, None);
            } else if let Some(turn) = v["result"]["turn"]["id"].as_str() {
                ctx.codex_turn = Some(turn.to_string());
            }
        }
        (Some(m), _) => {
            if m == "turn/started" {
                ctx.codex_turn = v["params"]["turn"]["id"].as_str().map(String::from);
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
                    ctx.apply(e);
                }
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

/// Sent when Council checks back on a task whose live stream ended while it was still working.
pub const CLOUD_CHECK_IN: &str = "Council check-in: if you're still working, carry on. When you're done, reply with a short summary: what changed, how you checked it, the branch you pushed and its last commit.";
/// How long to wait before checking back on a busy or detached cloud task (tests shorten it).
fn cloud_retry() -> std::time::Duration {
    let ms = std::env::var("COUNCIL_CLOUD_RETRY_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(if cfg!(test) { 200 } else { 120_000 });
    std::time::Duration::from_millis(ms)
}

enum CloudTurn {
    Done,
    /// The task is still busy with an earlier turn: try again later.
    Busy,
    /// The live stream ended before the turn finished (the task keeps running in the cloud).
    Dropped,
    Stopped,
    Failed(String),
}

impl CloudLaunch {
    pub fn args(&self, remote: Option<&str>, msg: &str) -> Vec<String> {
        let mut a: Vec<String> = vec!["exec".into()];
        if let Some(id) = remote {
            a.extend(["resume".into(), "--cloud".into(), "--json".into()]);
            if let Some(e) = &self.env {
                a.extend(["--env".into(), e.clone()]);
            }
            a.push(id.into());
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

/// Start (or reconnect) a cloud worker. `first` is the first message (the brief and task), or a
/// follow-up when resuming.
pub async fn spawn_cloud(st: Arc<AppState>, sink: Sink, thread_id: String, expected_generation: i64, launch: CloudLaunch, first: Option<String>, create: bool) -> Result<()> {
    let thread = st.store.thread(&thread_id)?;
    super::cloud::check_profile(&thread.profile)?;
    if launch.account.kind != BackendKind::Codex || thread.backend != "codex" || launch.env != thread.cloud_env
        || thread.account_id.as_deref() != Some(launch.account.id.as_str()) {
        bail!("Expected the configured Codex cloud worker");
    }
    if !create { st.store.require_cloud_session(&thread)?; }
    let (tx, rx) = mpsc::unbounded_channel();
    let thread = register_prepared(&st, &sink, &thread_id, &launch.account.id, expected_generation, false, tx,Some(Prepared{account:&launch.account,model:launch.model.as_deref(),effort:None}),None,create).await?;
    let generation = thread.generation;
    let sink = run_sink(sink, &thread);
    tokio::spawn(async move {
        let r = run_cloud(st.clone(), sink.clone(), thread, launch, rx, first).await;
        finish(&st, &sink, &thread_id, generation, r, false).await;
    });
    Ok(())
}

async fn run_cloud(st: Arc<AppState>, sink: Sink, thread: Thread, launch: CloudLaunch, mut rx: mpsc::UnboundedReceiver<Cmd>, first: Option<String>) -> Result<()> {
    let thread_id = thread.id.clone();
    events::begin(&st.store, &thread_id, Some(&thread.project_id), &launch.account, Some(thread.generation), launch.model.as_deref(), None)?;
    let mut ctx = Ctx {
        st: st.clone(),
        sink: sink.clone(),
        thread_id: thread_id.clone(),
        generation: thread.generation,
        kind: BackendKind::Codex,
        account_id: launch.account.id.clone(),
        label: launch.account.name.clone(),
        status: thread.status.clone(),
        stream_turn: uuid::Uuid::new_v4().to_string(),
        stream_message: None,
        interrupting: false,
        stopping: false,
        raw: vec![],
        approvals: HashMap::new(),
        rpc_next: 0,
        init_id: 0,
        thread_req_id: 0,
        resuming: false,
        codex_thread: thread.session_id.clone(),
        codex_turn: None,
        queued: first.into_iter().collect(),
        spec: crate::backends::LaunchSpec::chat_seat(launch.program.clone(), launch.account.clone(), launch.cwd.clone()),
    };
    // When the live stream ended mid-turn: check back later.
    let mut detached = false;
    // Since when the task has answered only "busy" (or nothing): Council can't see inside a running cloud turn.
    let mut quiet_since: Option<std::time::Instant> = None;
    let mut warned = false;
    if ctx.queued.is_empty() {
        ctx.set_status("idle", None);
    }
    loop {
        let msg = if !ctx.queued.is_empty() {
            ctx.queued.remove(0)
        } else if detached {
            CLOUD_CHECK_IN.to_string()
        } else {
            match rx.recv().await {
                Some(Cmd::Send(m)) => {
                    ctx.queued.push(m);
                    continue;
                }
                Some(Cmd::Stop) | None => break,
                Some(Cmd::Interrupt) => {
                    ctx.add("system", "Council", "A cloud task can't be interrupted from Council; it's idle now anyway.", None, None, None);
                    continue;
                }
                Some(Cmd::Answer { .. } | Cmd::AllowSite { .. }) => continue,
            }
        };
        let is_check_in = msg == CLOUD_CHECK_IN;
        ctx.set_status("working", None);
        let turn = cloud_turn(&mut ctx, &launch, &msg, &mut rx).await?;
        if ctx.codex_thread.is_none() && !matches!(turn, CloudTurn::Stopped) {
            bail!("No Codex cloud session receipt. Check chatgpt.com/codex before creating another worker.");
        }
        match turn {
            CloudTurn::Done => {
                detached = false;
                quiet_since = None;
                warned = false;
                if ctx.status == "working" {
                    ctx.set_status("idle", None);
                }
                report_branch(&ctx).await;
            }
            CloudTurn::Busy => {
                if !is_check_in {
                    ctx.queued.insert(0, msg);
                }
                cloud_quiet(&ctx, &mut quiet_since, &mut warned, "Still working in the cloud").await;
                if !wait_or_cmd(&mut ctx, &mut rx).await {
                    break;
                }
            }
            CloudTurn::Dropped => {
                if ctx.codex_thread.is_none() {
                    bail!("The cloud task's stream ended before it started; try again");
                }
                if !detached {
                    ctx.add("system", "Council", "The live stream from the cloud ended, but the task keeps running there. Council checks back every couple of minutes and shows the result here.", None, None, None);
                }
                detached = true;
                cloud_quiet(&ctx, &mut quiet_since, &mut warned, "Working in the cloud (no live view)").await;
                if !wait_or_cmd(&mut ctx, &mut rx).await {
                    break;
                }
            }
            CloudTurn::Stopped => break,
            CloudTurn::Failed(m) => {
                ctx.add("error", &ctx.label.clone(), &m, None, None, None);
                ctx.set_status("failed", Some(&m));
                detached = false;
                quiet_since = None;
                warned = false;
            }
        }
    }
    ctx.flush_raw();
    if ctx.status != "failed" {
        ctx.set_status("stopped", None);
        ctx.add("system", "Council", "Council stopped following this cloud task. If a turn was still running, it may finish in the cloud (see chatgpt.com/codex); Resume reconnects.", None, None, None);
    }
    Ok(())
}

/// How long a cloud task may stay busy without news before Council says so (tests shorten it).
fn cloud_quiet_warn() -> std::time::Duration {
    let ms = std::env::var("COUNCIL_CLOUD_QUIET_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(45 * 60_000);
    std::time::Duration::from_millis(ms)
}

/// A busy or detached cloud task: show how long it's been quiet and when Council last checked; after a
/// long silence, tell the timeline and the coordinator once (Codex offers no way to ask a running cloud
/// turn how it's doing, only "busy" until it ends).
async fn cloud_quiet(ctx: &Ctx, since: &mut Option<std::time::Instant>, warned: &mut bool, what: &str) {
    let start = *since.get_or_insert_with(std::time::Instant::now);
    let mins = start.elapsed().as_secs() / 60;
    ctx.activity(&format!("{what}: busy for {mins} min with no news; Council checks again every couple of minutes."));
    if !*warned && start.elapsed() >= cloud_quiet_warn() {
        *warned = true;
        let task = ctx.codex_thread.clone().unwrap_or_default();
        let text = format!("The cloud task has been busy for {mins} minutes with no news. Council can't see inside a running cloud turn; it may still be building (see chatgpt.com/codex, task {task}). Messages sent now wait until that turn ends. Council keeps checking.");
        ctx.add("system", "Council", &text, Some(json!({"cloud_task": task, "quiet_minutes": mins})), None, None);
        if let Ok(t) = ctx.st.store.thread(&ctx.thread_id) {
            super::coordinator::note(&ctx.st, &ctx.sink, &t.project_id, format!("[Council] Cloud worker thread {} \"{}\" has been busy for {mins} min with no news (task {task}). It may still be running; don't restart it unless the user agrees (that would redo the work).", t.number, t.title)).await;
        }
    }
}

/// Wait before checking back, still taking commands. false = stop.
async fn wait_or_cmd(ctx: &mut Ctx, rx: &mut mpsc::UnboundedReceiver<Cmd>) -> bool {
    let sleep = tokio::time::sleep(cloud_retry());
    tokio::pin!(sleep);
    loop {
        tokio::select! {
            _ = &mut sleep => return true,
            c = rx.recv() => match c {
                Some(Cmd::Send(m)) => ctx.queued.push(m),
                Some(Cmd::Stop) | None => return false,
                _ => {}
            }
        }
    }
}

/// After a finished turn: say whether the branch is on GitHub, and at which commit.
async fn report_branch(ctx: &Ctx) {
    let Ok(t) = ctx.st.store.thread(&ctx.thread_id) else { return };
    let Ok(p) = ctx.st.store.project(&t.project_id) else { return };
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

async fn cloud_turn(ctx: &mut Ctx, launch: &CloudLaunch, msg: &str, rx: &mut mpsc::UnboundedReceiver<Cmd>) -> Result<CloudTurn> {
    let current = ctx.st.store.thread(&ctx.thread_id)?;
    if current.generation != ctx.generation { bail!("Stale cloud launch"); }

    let (env_set, env_remove) = crate::backends::account_env(&launch.account);
    let plan = crate::backends::CommandPlan { program: launch.program.clone(), args: launch.args(ctx.codex_thread.as_deref(), msg).into_iter().map(Into::into).collect(), env_set, env_remove, cwd: launch.cwd.clone(), preamble: None };
    let mut child = plan.spawn_checked(|| {
        // Recheck on every invocation, including queued messages, stream recovery,
        // busy retries and ETXTBSY retries. Bind to the actual argv session.
        let t = ctx.st.store.thread(&ctx.thread_id)?;
        super::cloud::check_profile(&t.profile)?;
        if t.generation != ctx.generation || t.backend != "codex" || t.account_id.as_ref() != Some(&launch.account.id)
            || t.cloud_env != launch.env || t.session_id != ctx.codex_thread {
            bail!("Codex cloud session or account changed before dispatch");
        }
        verify_route(&ctx.st,&t,&Prepared {account:&launch.account, model:launch.model.as_deref(),effort:None},false)?;
        ctx.st.store.check_cloud_turn(&t, ctx.codex_thread.is_none())
    }).await.with_context(|| format!("could not start {}", plan.program.display()))?;
    drop(child.stdin.take()); // the message is an argument; closing stdin starts the turn
    let pid = child.id();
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
            if s.len() > 32_000 {
                let cut = s.len() - 16_000;
                s.drain(..cut);
            }
        }
    });
    let mut lines = BufReader::new(stdout).lines();
    let mut done = false;
    let mut failed: Option<String> = None;
    loop {
        tokio::select! {
            line = lines.next_line() => match line {
                Ok(Some(l)) => {
                    ctx.raw.push(l.clone());
                    if let Ok(v) = serde_json::from_str::<Value>(&l) {
                        events::observe(&ctx.st.store, &ctx.thread_id, ctx.generation, &v)?;
                    }
                    for e in codex::parse_exec_line(&l) {
                        match &e {
                            BackendEvent::Started { session_id, .. } => {
                                if let Err(error) = ctx.st.store.pin_codex_session(&ctx.thread_id, ctx.generation, session_id) {
                                    ctx.flush_raw();
                                    terminate(pid);
                                    let _ = child.kill().await;
                                    err_reader.abort();
                                    return Err(error);
                                }
                                ctx.codex_thread.get_or_insert_with(|| session_id.clone());
                            }
                            BackendEvent::TurnDone { ok, message, .. } => {
                                if *ok { done = true } else { failed = Some(message.clone().unwrap_or_else(|| "The cloud task failed".into())) }
                            }
                            _ => {}
                        }
                        if !matches!(e, BackendEvent::TurnDone { ok: false, .. }) {
                            ctx.apply(e);
                        }
                    }
                }
                _ => break,
            },
            c = rx.recv() => match c {
                Some(Cmd::Send(m)) => ctx.queued.push(m),
                Some(Cmd::Stop) | None => {
                    terminate(pid);
                    let _ = child.wait().await;
                    ctx.flush_raw();
                    return Ok(CloudTurn::Stopped);
                }
                Some(Cmd::Interrupt) => {
                    ctx.add("system", "Council", "A running cloud task can't be interrupted from Council; open it on chatgpt.com/codex to stop it.", None, None, None);
                }
                Some(Cmd::Answer { .. } | Cmd::AllowSite { .. }) => {}
            }
        }
    }
    let _ = child.wait().await;
    // All of stderr, not just what arrived before the exit.
    let _ = tokio::time::timeout(std::time::Duration::from_secs(2), err_reader).await;
    ctx.flush_raw();
    let err = err_buf.lock().unwrap_or_else(|p| p.into_inner()).clone();
    if done {
        return Ok(CloudTurn::Done);
    }
    if let Some(m) = failed {
        return Ok(CloudTurn::Failed(m));
    }
    let lower = err.to_lowercase();
    if lower.contains("active turn") {
        return Ok(CloudTurn::Busy);
    }
    if lower.contains("stream ended") || lower.contains("stream disconnected") || lower.contains("reconnect") {
        return Ok(CloudTurn::Dropped);
    }
    let tail: String = err.lines().filter(|l| !l.trim().is_empty() && !l.contains("Reading additional input")).last().unwrap_or("The cloud task ended without an answer").chars().take(500).collect();
    Ok(CloudTurn::Failed(tail))
}

#[cfg(test)]
mod registry_tests {
    use super::*;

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
        let first = register(&st, &sink, &id, "a", 0, true, tx.clone()).await.unwrap().generation;
        assert!(register(&st, &sink, &id, "a", first, true, tx).await.is_err());
        assert_eq!(st.store.thread(&id).unwrap().generation, first);
        assert_eq!(status::after_exit("usage_limit", false), "usage_limit");
        unregister(&st.workers, &sink, &id, first).await;
        let (tx, _rx) = mpsc::unbounded_channel();
        assert!(register(&st, &sink, &id, "a", 0, true, tx.clone()).await.is_err());
        let next = register(&st, &sink, &id, "a", first, true, tx).await.unwrap().generation;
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
}

#[cfg(test)]
mod worker_tests {
    use super::*;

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
        assert_eq!(events::cloud_model(store, &thread, choice(None)).unwrap().as_deref(), Some("initial"));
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
