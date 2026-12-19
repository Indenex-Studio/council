//! One long-running CLI process per worker.
//!
//! * Claude: `claude -p --input-format stream-json …`; messages are lines on stdin, approvals are
//!   `control_request`/`control_response`, Interrupt is a `control_request {subtype: interrupt}`.
//! * Codex: `codex app-server --listen stdio://` (JSON-RPC); `thread/start` or `thread/resume`, then
//!   `turn/start` (idle) or `turn/steer` (mid-turn); approvals are server requests we answer.
//!
//! Everything the CLI prints is stored raw (events table) and turned into timeline items and a status.

use super::{owned_group::{output_closed, GroupInput, OwnedGroup}, status};
use crate::backends::{claude, codex, BackendEvent, BackendKind, LaunchSpec};
use crate::chats::Sink;
use crate::state::AppState;
use crate::store::{Item, Thread};
use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex as StdMutex};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

#[derive(Debug)]
pub enum Cmd {
    Send(String),
    /// `remember`: also allow the same thing for the rest of this thread.
    Answer { item_id: String, allow: bool, remember: bool },
    Interrupt,
    Stop,
}

pub type Workers = tokio::sync::Mutex<HashMap<String, Commands>>;

/// Stop cancels the entire session. Interrupt normally stays ordered with
/// commands, but also wakes startup and any pending prompt write.
#[derive(Clone, Default)]
struct Signals {
    startup: CancellationToken,
    write_interrupt: Arc<StdMutex<CancellationToken>>,
    stop: CancellationToken,
}

pub struct Commands {
    tx: mpsc::UnboundedSender<Cmd>,
    signals: Signals,
}

impl Commands {
    pub fn send(&self, cmd: Cmd) -> Result<(), mpsc::error::SendError<Cmd>> {
        let stop = matches!(cmd, Cmd::Stop);
        if matches!(cmd, Cmd::Interrupt) {
            // Publish the command and rotate the token together. A later
            // prompt cannot inherit a previous turn's cancellation.
            let mut token = self.signals.write_interrupt.lock().unwrap_or_else(|p| p.into_inner());
            self.tx.send(cmd)?;
            std::mem::take(&mut *token).cancel();
            self.signals.startup.cancel();
        } else {
            self.tx.send(cmd)?;
            if stop {
                self.signals.startup.cancel();
                self.signals.stop.cancel();
            }
        }
        Ok(())
    }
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

/// All local and device launches register before even the first CLI probe.
/// Report discovery errors to the caller while the task owns cleanup.
pub async fn spawn(st: Arc<AppState>, sink: Sink, thread_id: String, first: Option<String>) -> Result<()> {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let signals = Signals::default();
    if let Some(m) = first {
        let _ = tx.send(Cmd::Send(m));
    }
    let thread = {
        let mut w = st.workers.lock().await;
        if w.contains_key(&thread_id) {
            bail!("This worker is already running");
        }
        let thread = st.store.thread(&thread_id)?;
        st.store.set_thread_status(&thread_id, "starting", None)?;
        w.insert(thread_id.clone(), Commands { tx, signals: signals.clone() });
        thread
    };
    emit(&sink, &thread_id, "status", json!({"status": "starting"}));
    super::status_changed(&st, &thread_id, &thread.status, "starting");
    let (ready, launched) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        // Let discovery kill its group and reap the leader before unregistering.
        let prepared = super::prepare_worker(&st, &thread, &signals.startup).await;
        let mut ready = Some(ready);
        let mut limited_from = None;
        let r = match prepared {
            _ if signals.startup.is_cancelled() => {
                let _ = st.store.set_thread_status(&thread_id, "stopped", None);
                emit(&sink, &thread_id, "status", json!({"status": "stopped"}));
                super::status_changed(&st, &thread_id, "starting", "stopped");
                Ok(())
            }
            Err(e) => Err(e),
            Ok(spec) => {
                let _ = ready.take().unwrap().send(Ok(()));
                run(st.clone(), sink.clone(), thread_id.clone(), spec, &mut rx, signals).await
                    .map(|exit| limited_from = exit)
            }
        };
        // Retain the receiver through discovery, account validation and
        // spawn. A started session has already drained it during teardown.
        let remaining = seal_queue(&mut rx).await;
        let r = match r {
            Err(e) if remaining > 0 => Err(anyhow::anyhow!("{e:#}{}", delivery_warning(remaining, 0))),
            Ok(()) if remaining > 0 => {
                let msg = format!("Startup cancelled.{}", unsent_count(remaining));
                if let Ok(it) = st.store.add_item(&thread_id, "system", "Council", &msg, None, None, None) {
                    emit_item(&sink, &it);
                }
                Ok(())
            }
            other => other,
        };
        st.grants.revoke_thread(&thread_id);
        if let Err(e) = &r {
            let msg = format!("{e:#}");
            let old = st.store.thread(&thread_id).map(|t| t.status).unwrap_or_default();
            let _ = st.store.set_thread_status(&thread_id, "failed", Some(&msg));
            super::status_changed(&st, &thread_id, &old, "failed");
            if let Ok(it) = st.store.add_item(&thread_id, "error", "Council", &msg, None, None, None) {
                emit_item(&sink, &it);
            }
            emit(&sink, &thread_id, "status", json!({"status": "failed", "error": msg}));
        }
        // A usage-limit notification releases a supervisor slot. Reap first,
        // then retire this registration and commit status under the same lock
        // that gates replacement launches. Invoke sinks outside the lock.
        {
            let mut workers = st.workers.lock().await;
            workers.remove(&thread_id);
            if let Some(old) = &limited_from {
                let _ = st.store.set_thread_status(&thread_id, "usage_limit", None);
                super::status_changed(&st, &thread_id, old, "usage_limit");
            }
        }
        if limited_from.is_some() {
            emit(&sink, &thread_id, "status", json!({"status": "usage_limit", "error": null}));
        }
        if let Some(ready) = ready {
            let _ = ready.send(r);
        }
    });
    launched.await.context("Worker startup ended unexpectedly")?
}

struct PendingSteer {
    request: u64,
    turn: String,
    text: String,
    deadline: tokio::time::Instant,
}

impl PendingSteer {
    fn rejected(v: &Value) -> bool {
        // Only retry an explicit refusal. Internal errors, mixed result/error
        // frames and missing replies leave delivery uncertain.
        if v.get("result").is_some() { return false; }
        let err = &v["error"];
        // JSON-RPC invalid request, method not found or invalid params.
        // Never infer non-delivery from free-form error text alone.
        err["message"].as_str().is_some_and(|m| !m.trim().is_empty())
            && matches!(err["code"].as_i64(), Some(-32600 | -32601 | -32602))
    }
}

#[derive(PartialEq)]
enum SteerReply {
    Accepted(String),
    Rejected,
    Uncertain,
}

impl SteerReply {
    fn classify(v: &Value) -> Self {
        if PendingSteer::rejected(v) {
            return Self::Rejected;
        }
        if v.get("error").is_none() {
            if let Some(turn) = v["result"]["turnId"].as_str() {
                return Self::Accepted(turn.into());
            }
        }
        Self::Uncertain
    }
}

struct Ctx {
    st: Arc<AppState>,
    sink: Sink,
    thread_id: String,
    kind: BackendKind,
    account_id: String,
    label: String,
    status: String,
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
    // Only one start may be in flight. Its reply and turn/started can race.
    codex_start: Option<u64>,
    codex_turn: Option<String>,
    retired_turns: HashSet<String>,
    steer: Option<PendingSteer>,
    // Keep refusal retries identifiable until dispatch. Remember dispositions
    // (never prompt bodies) for duplicate replies throughout this session.
    retry: Option<(u64, String)>,
    steer_replies: HashMap<u64, SteerReply>,
    completion: Option<&'static str>,
    writing_prompt: bool,
    // Claude can coalesce overlapping prompts into one uncorrelated result.
    // Keep one active turn. Control frames never enter the prompt queue.
    claude_busy: bool,
    limit_deadline: Option<tokio::time::Instant>,
    queued: Vec<String>,
    spec: LaunchSpec,
}

impl Ctx {
    // A timer waking is only a scheduling hint. Check the absolute deadline
    // again when consuming a reply, including frames already in BufReader.
    fn expire_steer(&mut self) -> bool {
        if self.steer.as_ref().is_some_and(|s| tokio::time::Instant::now() >= s.deadline) {
            self.steer = None;
            self.add("error", "Codex", "No timely steer reply. Delivery is uncertain, so Council did not resend the message.", None, None, None);
            return true;
        }
        false
    }

    fn handle_steer_reply(&mut self, id: u64, v: &Value) {
        let mut reply = SteerReply::classify(v);
        if let Some(previous) = self.steer_replies.get_mut(&id) {
            if *previous == reply || *previous == SteerReply::Uncertain {
                return;
            }
            *previous = SteerReply::Uncertain;
            if self.retry.as_ref().is_some_and(|(request, _)| *request == id) {
                self.retry = None;
            }
            self.add("error", "Codex", "Conflicting steer replies. Delivery is uncertain. Check the thread before resending.", None, None, None);
            return;
        }
        if self.expire_steer() { return; }
        let steer = self.steer.take().expect("matched outstanding steer");
        match &reply {
            SteerReply::Rejected => self.retry = Some((id, steer.text)),
            SteerReply::Accepted(turn) if turn == &steer.turn => {}
            _ => {
                reply = SteerReply::Uncertain;
                self.add("error", "Codex", "Unconfirmed steer. Delivery is uncertain, so Council did not resend the message.", None, None, None);
            }
        }
        self.steer_replies.insert(id, reply);
    }

    fn unsent(&self) -> usize {
        self.queued.len() + usize::from(self.retry.is_some())
    }

    fn ready_to_send(&self) -> bool {
        if self.unsent() == 0 { return false; }
        if self.kind == BackendKind::Claude {
            return !self.claude_busy && !self.interrupting && self.limit_deadline.is_none();
        }
        self.codex_thread.is_some()
            && self.codex_start.is_none() && self.steer.is_none()
            && (self.retry.is_none() || self.codex_turn.is_none()) && !self.interrupting
    }

    fn in_flight(&self, partial: bool) -> usize {
        match self.kind {
            BackendKind::Claude => usize::from(self.claude_busy || partial),
            BackendKind::Codex => usize::from(partial || self.codex_start.is_some()
                || self.codex_turn.is_some() || self.steer.is_some()),
        }
    }

    // An idle transition tells the supervisor to release
    // this slot. A single turn completing is insufficient evidence for that.
    fn publish_completion(&mut self, rx: &mpsc::UnboundedReceiver<Cmd>) {
        if rx.is_empty() && self.unsent() == 0 && self.in_flight(false) == 0 {
            if let Some(status) = self.completion.take() {
                self.set_status(status, None);
            }
        }
    }

    fn set_status(&mut self, s: &str, error: Option<&str>) {
        if self.status == s && error.is_none() {
            return;
        }
        let old = std::mem::replace(&mut self.status, s.to_string());
        let _ = self.st.store.set_thread_status(&self.thread_id, s, error);
        super::status_changed(&self.st, &self.thread_id, &old, s);
        emit(&self.sink, &self.thread_id, "status", json!({"status": s, "error": error}));
    }

    fn add(&self, kind: &str, label: &str, text: &str, data: Option<Value>, status: Option<&str>, ref_: Option<&str>) -> Option<Item> {
        let it = self.st.store.add_item(&self.thread_id, kind, label, text, data.as_ref(), status, ref_).ok()?;
        emit_item(&self.sink, &it);
        Some(it)
    }

    fn activity(&self, text: &str) {
        let line = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
        if !line.is_empty() {
            let _ = self.st.store.set_thread_activity(&self.thread_id, line);
            emit(&self.sink, &self.thread_id, "activity", json!({"text": line.chars().take(200).collect::<String>()}));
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
            if self.kind == BackendKind::Claude && (s == "usage_limit" || self.limit_deadline.is_some()) {
                // A limit can arrive behind a success whose idle is still deferred.
                self.completion = None;
                // Allow a final result to confirm delivery, but never let
                // additional frames extend the rejection deadline.
                self.limit_deadline.get_or_insert_with(|| {
                    tokio::time::Instant::now() + std::time::Duration::from_millis(250)
                });
            } else if matches!(e, BackendEvent::TurnDone { .. })
                && matches!(s, "idle" | "failed") {
                self.completion = Some(s);
            } else if !(self.status == "waiting_for_you" && s == "working") {
                // Only an approval answer moves us out of "waiting for you".
                self.set_status(s, None);
            }
        }
        match e {
            BackendEvent::Started { session_id, .. } => {
                if self.kind == BackendKind::Claude && !session_id.is_empty() {
                    let _ = self.st.store.set_thread_session(&self.thread_id, Some(&session_id));
                }
            }
            BackendEvent::TextDelta { text } => emit(&self.sink, &self.thread_id, "delta", json!({"text": text})),
            BackendEvent::AssistantText { text, final_answer } => {
                if !text.trim().is_empty() {
                    self.activity(&text);
                    self.add("assistant", &self.label.clone(), &text, Some(json!({"final": final_answer})), None, None);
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
                        super::routine::read_only(&tool, &input).map(|c| ("a read-only command", c)).or_else(|| {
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
                let _ = self.st.store.set_thread_plan(&self.thread_id, &v);
                emit(&self.sink, &self.thread_id, "plan", json!({"plan": v}));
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
                if self.kind == BackendKind::Claude {
                    self.claude_busy = false;
                }
                if !ok && !self.interrupting {
                    let m = message.unwrap_or_else(|| "The turn failed".into());
                    self.add("error", &self.label.clone(), &m, Some(json!({"error": error})), None, None);
                    if self.limit_deadline.is_some() || self.status == "usage_limit" {
                        crate::chats::set_limit(&self.st, &self.sink, &self.account_id, true, None);
                    }
                } else if self.interrupting {
                    self.add("system", "Council", "Interrupted.", None, None, None);
                }
                self.interrupting = false;
                self.codex_start = None;
                if let Some(id) = self.codex_turn.take() {
                    self.retired_turns.insert(id);
                }
                self.flush_raw();
            }
            BackendEvent::UserEcho { .. } => {}
        }
    }
}

// An escaped writer must not keep the reader task alive after teardown.
async fn drain_stderr(mut reader: tokio::task::JoinHandle<()>) {
    if tokio::time::timeout(std::time::Duration::from_millis(500), &mut reader).await.is_err() {
        reader.abort();
        let _ = reader.await;
    }
}

async fn write_line(stdin: &mut GroupInput<'_>, line: &str) -> Result<()> {
    stdin.write_all(line.as_bytes()).await?;
    stdin.write_all(b"\n").await?;
    stdin.flush().await?;
    Ok(())
}

// Return the pre-limit status when publication must wait for unregistration.
async fn run(st: Arc<AppState>, sink: Sink, thread_id: String, spec: LaunchSpec, rx: &mut mpsc::UnboundedReceiver<Cmd>, signals: Signals) -> Result<Option<String>> {
    let Signals { startup, stop, write_interrupt } = signals;
    let thread: Thread = st.store.thread(&thread_id)?;
    let account = st.store.account(thread.account_id.as_deref().unwrap_or("")).context("This worker's account was removed in Settings")?;
    if account != spec.account { bail!("Worker account changed after discovery"); }
    // Never retry a refused override with a weaker isolation plan.
    {
        let mut ctx = Ctx {
            st: st.clone(),
            sink: sink.clone(),
            thread_id: thread_id.clone(),
            kind: account.kind,
            account_id: account.id.clone(),
            label: account.name.clone(),
            status: "starting".into(),
            interrupting: false,
            stopping: false,
            raw: vec![],
            approvals: HashMap::new(),
            rpc_next: 0,
            init_id: 0,
            thread_req_id: 0,
            resuming: false,
            codex_thread: None,
            codex_start: None,
            codex_turn: None,
            retired_turns: HashSet::new(),
            steer: None,
            retry: None,
            steer_replies: HashMap::new(),
            completion: None,
            writing_prompt: false,
            claude_busy: false,
            limit_deadline: None,
            queued: vec![],
            spec: spec.clone(),
        };
        let plan = crate::backends::plan(&spec);
        let mut child = tokio::select! {
            biased;
            _ = startup.cancelled() => {
                ctx.set_status("stopped", None);
                return Ok(None);
            }
            child = plan.spawn_configured(|cmd| super::scratch::configure(cmd, &spec)) => OwnedGroup::new(child.with_context(|| format!("could not start {}", plan.program.display()))?),
        };
        // Only the successfully isolated local session may expose this
        // writable root to a Codex workspace-write profile.
        if account.kind == BackendKind::Codex && super::scratch::local(&spec) {
            ctx.spec.env_extra.push(("TMPDIR".into(), super::scratch::TMP.into()));
            ctx.spec.writable_roots.push(super::scratch::TMP.into());
        }
        let input = child.stdin.take().expect("piped");
        let stdout = child.stdout.take().expect("piped");
        let mut stderr = child.stderr.take().expect("piped");
        let err_buf = Arc::new(StdMutex::new(String::new()));
        let eb = err_buf.clone();
        let refused = tokio_util::sync::CancellationToken::new();
        let notify = refused.clone();
        let codex_worker = account.kind == BackendKind::Codex;
        let err_reader = tokio::spawn(async move {
            let mut buf = [0u8; 4096];
            while let Ok(n) = stderr.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                let mut s = eb.lock().unwrap_or_else(|p| p.into_inner());
                s.push_str(&String::from_utf8_lossy(&buf[..n]));
                if codex_worker && codex::refused_mcp_override(&s).is_some() {
                    notify.cancel();
                }
                if s.len() > 64_000 {
                    let mut cut = s.len() - 32_000;
                    while !s.is_char_boundary(cut) { cut += 1; }
                    s.drain(..cut);
                }
            }
        });

        let mut stdin = child.input(input);
        let mut initialized = account.kind == BackendKind::Claude;
        let session = child.supervise(async {
            stdin.watch_output(&stdout)?;
            if let Some(preamble) = &plan.preamble {
                tokio::select! {
                    biased;
                    _ = startup.cancelled() => {
                        ctx.stopping = true;
                        return Ok(());
                    }
                    result = stdin.write_all(preamble.as_bytes()) => result?,
                }
            }
            if account.kind == BackendKind::Codex {
                ctx.rpc_next = 1;
                ctx.init_id = 1;
                write_line(&mut stdin, &codex::rpc_request(1, "initialize", codex::initialize_params())).await?;
            }

            let mut lines = BufReader::new(stdout).lines();
            let mut closing = false;
            if account.kind == BackendKind::Claude {
                // Both the initial prompt and follow-ups accepted during startup
                // are in rx. Only publish readiness if there is no work.
                ctx.completion = Some("idle");
            }
            loop {
                let limit = ctx.limit_deadline;
                if limit.is_some_and(|end| tokio::time::Instant::now() >= end) {
                    break;
                }
                ctx.expire_steer();
                ctx.publish_completion(rx);
                tokio::select! {
                    // A ready verification reply must never outrun a pending cancellation.
                    // Return here between prompts, including those queued before startup.
                    biased;
                    _ = async { tokio::time::sleep_until(limit.unwrap()).await }, if limit.is_some() => break,
                    cmd = rx.recv(), if !child.draining() && limit.is_none() => match cmd {
                        Some(Cmd::Stop) | None => {
                            ctx.stopping = true;
                            break;
                        }
                        Some(Cmd::Send(text)) => ctx.queued.push(text),
                        Some(Cmd::Answer { item_id, allow, remember }) => answer(&mut ctx, &mut stdin, &item_id, allow, remember).await?,
                        Some(Cmd::Interrupt) => {
                            if codex_worker && ctx.codex_thread.is_none() {
                                ctx.stopping = true;
                                break;
                            }
                            let discarded = ctx.unsent() > 0;
                            if discarded {
                                ctx.add("system", "Council", &format!("Interrupted.{}", unsent_count(ctx.unsent())), None, None, None);
                                ctx.queued.clear();
                            }
                            ctx.steer = None;
                            ctx.retry = None;
                            if ctx.in_flight(false) == 0 {
                                if discarded && ctx.status != "usage_limit" { ctx.completion = Some("idle"); }
                            } else if !ctx.interrupting {
                                interrupt(&mut ctx, &mut stdin).await?;
                            }
                        }
                    },
                    _ = refused.cancelled() => bail!("Codex refused MCP isolation. Worker stopped without retrying."),
                    _ = async { tokio::time::sleep_until(ctx.steer.as_ref().unwrap().deadline).await },
                        if ctx.steer.is_some() => { ctx.expire_steer(); }
                    // Observe ready completion frames and EOF before writing more prompts.
                    line = lines.next_line() => match line {
                        Ok(Some(l)) => {
                            ctx.raw.push(l.clone());
                            if ctx.raw.len() >= 200 { ctx.flush_raw(); }
                            match account.kind {
                                BackendKind::Claude => {
                                    for e in claude::parse_line(&l) { ctx.apply(e); }
                                    if ctx.limit_deadline.is_some() {
                                        rx.close();
                                        if !ctx.claude_busy { break; }
                                    }
                                }
                                BackendKind::Codex => {
                                    let Ok(v) = serde_json::from_str::<Value>(&l) else { continue };
                                    if v.get("id") == Some(&json!(ctx.init_id)) && v.get("method").is_none() {
                                        initialized = true;
                                    }
                                    tokio::select! {
                                        biased;
                                        _ = refused.cancelled() => bail!("Codex refused MCP isolation. Worker stopped without retrying."),
                                        result = codex_line(&mut ctx, &mut stdin, &mut lines, rx, v) => result?,
                                    }
                                    if ctx.stopping {
                                        break;
                                    }
                                }
                            }
                        }
                        _ => break,
                    },
                    _ = std::future::ready(()), if !closing && !child.draining() && ctx.ready_to_send() => {
                        // Snapshot before the final queue check. An Interrupt
                        // must either be visible there or cancel this token.
                        let interrupt = write_interrupt.lock().unwrap_or_else(|p| p.into_inner()).clone();
                        if !rx.is_empty() {
                            tokio::task::yield_now().await;
                            continue;
                        }
                        closing = output_closed(lines.get_ref().get_ref())?;
                        if closing || !child.can_dispatch()? { continue; }
                        let text = ctx.retry.take().map(|(_, text)| text).unwrap_or_else(|| ctx.queued.remove(0));
                        // Record even a cancellation before the first poll as
                        // unsent. A positive write makes delivery uncertain.
                        stdin.begin_prompt();
                        ctx.writing_prompt = true;
                        tokio::select! {
                            biased;
                            _ = interrupt.cancelled() => {
                                // Never append an interrupt frame to partial JSON.
                                ctx.interrupting = true;
                                ctx.stopping = true;
                                break;
                            }
                            result = send(&mut ctx, &mut stdin, text) => result?,
                        }
                    }
                }
            }
            Ok(())
        });
        // Dropping the entire session also cancels nested initialization,
        // verification, approval and prompt writes. Never reuse a partial frame.
        let session = tokio::select! {
            biased;
            _ = stop.cancelled() => None,
            result = session => Some(result),
        };
        let session = session.unwrap_or_else(|| {
            ctx.stopping = true;
            Ok(())
        });
        rx.close();
        // No early return between spawning and teardown, including failed
        // initialization, refused overrides and inventory verification errors.
        let no_bytes = ctx.writing_prompt && !stdin.wrote_bytes();
        drop(stdin);
        if ctx.stopping {
            let _ = child.signal(libc::SIGTERM);
        }
        if session.is_ok() && !ctx.writing_prompt {
            let grace = if ctx.stopping || ctx.limit_deadline.is_some() { 250 } else { 3000 };
            let _ = tokio::time::timeout(std::time::Duration::from_millis(grace), child.exited()).await;
        }
        let cleanup = child.finish().await;
        drain_stderr(err_reader).await;
        let err_text = err_buf.lock().unwrap_or_else(|p| p.into_inner()).clone();
        ctx.flush_raw();
        let _ = st.store.close_open_approvals(&thread_id);
        // Account for the sealed queue on every exit, including failures
        // inside initialize and verify_session. Preserve the original cause.
        let unsent = ctx.unsent() + seal_queue(rx).await + usize::from(no_bytes);
        let uncertain = ctx.in_flight(ctx.writing_prompt && !no_bytes);
        let report = ctx.writing_prompt || ctx.claude_busy
            || (!ctx.stopping && (unsent > 0 || uncertain > 0));
        let warning = if report { delivery_warning(unsent, uncertain) } else { String::new() };
        let outcome = cleanup.context("Reaping worker process group").and(session);
        if let Err(error) = outcome {
            bail!("{error:#}{warning}");
        }
        if ctx.stopping && report {
            let reason = if ctx.interrupting && ctx.writing_prompt { "Interrupted during input write" } else { "Stopped before delivery was confirmed" };
            ctx.add("error", "Council", &format!("{reason}.{warning}"), None, None, None);
        } else if ctx.stopping && unsent > 0 {
            ctx.add("system", "Council", &format!("Stopped.{}", unsent_count(unsent)), None, None, None);
        }
        if codex_worker && !ctx.stopping {
            if codex::refused_mcp_override(&err_text).is_some() {
                bail!("Codex refused MCP isolation. Worker stopped without retrying.{warning}");
            }
            if !initialized {
                bail!("Codex exited before initialization. Worker isolation could not be verified.{warning}");
            }
            if ctx.codex_thread.is_none() {
                bail!("Codex exited before session verification.{warning}");
            }
        }
        if !ctx.stopping && ctx.limit_deadline.is_some() {
            if report {
                ctx.add("error", "Council", &format!("Claude reached its usage limit.{warning}"), None, None, None);
            }
            return Ok(Some(ctx.status));
        }
        if !ctx.stopping && report {
            let backend = if codex_worker { "Codex" } else { "Claude" };
            bail!("{backend} output ended unexpectedly.{warning}");
        }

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
        Ok(None)
    }
}

// Close first and await the final None, including sends racing with close.
async fn seal_queue(rx: &mut mpsc::UnboundedReceiver<Cmd>) -> usize {
    rx.close();
    let mut count = 0;
    while let Some(cmd) = rx.recv().await {
        if matches!(cmd, Cmd::Send(_)) { count += 1; }
    }
    count
}

fn unsent_count(unsent: usize) -> String {
    match unsent {
        0 => String::new(),
        1 => " One queued message was not sent.".into(),
        n => format!(" {n} queued messages were not sent."),
    }
}

fn delivery_warning(unsent: usize, uncertain: usize) -> String {
    let mut warning = unsent_count(unsent);
    match uncertain {
        0 => {}
        1 => warning.push_str(" One in-flight request may have been delivered. Delivery is uncertain."),
        n => warning.push_str(&format!(" {n} in-flight requests may have been delivered. Delivery is uncertain.")),
    }
    warning.push_str(" Council did not replay any messages. Check the thread before resending.");
    warning
}

async fn send(ctx: &mut Ctx, stdin: &mut GroupInput<'_>, text: String) -> Result<()> {
    match ctx.kind {
        BackendKind::Claude => {
            ctx.completion = None;
            write_line(stdin, &claude::user_message_line(&text)).await?;
            ctx.claude_busy = true;
        }
        BackendKind::Codex => match (&ctx.codex_thread, &ctx.codex_turn) {
            (None, _) => bail!("Codex session has not been verified"),
            (Some(t), Some(turn)) => {
                ctx.rpc_next += 1;
                write_line(stdin, &codex::rpc_request(ctx.rpc_next, "turn/steer", codex::turn_steer_params(t, turn, &text))).await?;
                ctx.steer = Some(PendingSteer {
                    request: ctx.rpc_next,
                    turn: turn.clone(),
                    text,
                    deadline: tokio::time::Instant::now() + std::time::Duration::from_secs(10),
                });
            }
            (Some(t), None) => {
                ctx.rpc_next += 1;
                ctx.completion = None;
                write_line(stdin, &codex::rpc_request(ctx.rpc_next, "turn/start", codex::turn_start_params(t, &text))).await?;
                ctx.codex_start = Some(ctx.rpc_next);
            }
        },
    }
    ctx.writing_prompt = false;
    if ctx.status != "waiting_for_you" {
        ctx.set_status("working", None);
    }
    Ok(())
}

async fn answer(ctx: &mut Ctx, stdin: &mut GroupInput<'_>, item_id: &str, allow: bool, remember: bool) -> Result<()> {
    let Some((req, input)) = ctx.approvals.remove(item_id) else {
        bail!("That request isn't open any more");
    };
    let remember = remember && !super::routine::terminal_input(&input);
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

async fn interrupt(ctx: &mut Ctx, stdin: &mut GroupInput<'_>) -> Result<()> {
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

async fn bind_turn(ctx: &mut Ctx, stdin: &mut GroupInput<'_>, id: &str) -> Result<()> {
    if ctx.codex_start.is_none() || ctx.retired_turns.contains(id) {
        return Ok(());
    }
    ctx.codex_start = None;
    ctx.codex_turn = Some(id.to_owned());
    if ctx.interrupting {
        interrupt(ctx, stdin).await?;
    }
    Ok(())
}

/// One JSON-RPC message from `codex app-server`.
async fn codex_line(ctx: &mut Ctx, stdin: &mut GroupInput<'_>, lines: &mut tokio::io::Lines<impl tokio::io::AsyncBufRead + Unpin>, rx: &mut mpsc::UnboundedReceiver<Cmd>, v: Value) -> Result<()> {
    let method = v.get("method").and_then(Value::as_str).map(String::from);
    let has_id = v.get("id").is_some();
    match (method.as_deref(), has_id) {
        // A response to one of our requests.
        (None, true) => {
            let id = v["id"].as_u64().unwrap_or(0);
            if id == ctx.init_id {
                if v.get("error").is_some() || !v["result"].is_object() {
                    bail!("Codex initialization failed. Worker stopped without retrying.");
                }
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
                    let message = err["message"].as_str().unwrap_or_default().to_ascii_lowercase();
                    if message.contains("mcp") || message.contains("invalid transport") {
                        bail!("Codex rejected MCP configuration. Worker stopped without retrying.");
                    }
                    if ctx.resuming && (message.contains("not found") || message.contains("no rollout found") || message.contains("does not exist")) {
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
                let tid = v["result"]["thread"]["id"].as_str().filter(|id| !id.is_empty()).context("No Codex thread to verify")?.to_string();
                ctx.rpc_next += 1;
                // Keep a single outstanding inventory RPC while accepting additional
                // prompts. Interrupt before verification ends the unverified session.
                {
                    let check = super::codex_discovery::verify_session(&ctx.spec, &tid, ctx.rpc_next, stdin, lines);
                    tokio::pin!(check);
                    loop {
                        tokio::select! {
                            biased;
                            cmd = rx.recv() => match cmd {
                                Some(Cmd::Send(text)) => ctx.queued.push(text),
                                Some(Cmd::Stop | Cmd::Interrupt) | None => {
                                    ctx.stopping = true;
                                    return Ok(());
                                }
                                Some(Cmd::Answer { .. }) => bail!("Unexpected approval during Codex verification"),
                            },
                            result = &mut check => { result?; break; }
                        }
                    }
                }
                ctx.st.store.set_thread_session(&ctx.thread_id, Some(&tid))?;
                ctx.codex_thread = Some(tid);
                if ctx.queued.is_empty() {
                    ctx.completion = Some("idle");
                } else {
                    ctx.set_status("working", None);
                }
            } else if ctx.steer.as_ref().is_some_and(|s| s.request == id) || ctx.steer_replies.contains_key(&id) {
                ctx.handle_steer_reply(id, &v);
            } else if ctx.codex_start == Some(id) {
                if let Some(err) = v.get("error") {
                    ctx.codex_start = None;
                    ctx.interrupting = false;
                    ctx.add("error", "Codex", err["message"].as_str().unwrap_or("turn start failed"), None, None, None);
                    ctx.completion = Some("idle");
                } else {
                    let turn = v["result"]["turn"]["id"].as_str().filter(|s| !s.is_empty())
                        .context("Missing Codex turn ID")?;
                    bind_turn(ctx, stdin, turn).await?;
                }
            } else if let Some(err) = v.get("error") {
                ctx.add("error", "Codex", err["message"].as_str().unwrap_or("request failed"), None, None, None);
            }
        }
        (Some(m), _) => {
            if !has_id && matches!(m, "turn/started" | "turn/completed") {
                let p = &v["params"];
                if p.get("threadId").is_some() && p["threadId"].as_str() != ctx.codex_thread.as_deref() {
                    return Ok(());
                }
                let Some(id) = p["turn"]["id"].as_str().filter(|s| !s.is_empty()) else { return Ok(()) };
                if ctx.retired_turns.contains(id) { return Ok(()); }
                if m == "turn/started" {
                    bind_turn(ctx, stdin, id).await?;
                } else if ctx.codex_turn.as_deref() != Some(id) {
                    if ctx.codex_start.is_none() { return Ok(()); }
                    // Completion beat both ID sources. Retire without interrupting.
                    ctx.codex_turn = Some(id.to_owned());
                }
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
    let ms = std::env::var("COUNCIL_CLOUD_RETRY_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(120_000);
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
pub async fn spawn_cloud(st: Arc<AppState>, sink: Sink, thread_id: String, launch: CloudLaunch, first: Option<String>) -> Result<()> {
    let (tx, rx) = mpsc::unbounded_channel();
    {
        let mut w = st.workers.lock().await;
        if w.contains_key(&thread_id) {
            bail!("This worker is already running");
        }
        w.insert(thread_id.clone(), Commands { tx, signals: Signals::default() });
    }
    tokio::spawn(async move {
        let r = run_cloud(st.clone(), sink.clone(), thread_id.clone(), launch, rx, first).await;
        st.workers.lock().await.remove(&thread_id);
        if let Err(e) = r {
            let msg = format!("{e:#}");
            let old = st.store.thread(&thread_id).map(|t| t.status).unwrap_or_default();
            let _ = st.store.set_thread_status(&thread_id, "failed", Some(&msg));
            super::status_changed(&st, &thread_id, &old, "failed");
            if let Ok(it) = st.store.add_item(&thread_id, "error", "Council", &msg, None, None, None) {
                emit_item(&sink, &it);
            }
            emit(&sink, &thread_id, "status", json!({"status": "failed", "error": msg}));
        }
    });
    Ok(())
}

async fn run_cloud(st: Arc<AppState>, sink: Sink, thread_id: String, launch: CloudLaunch, mut rx: mpsc::UnboundedReceiver<Cmd>, first: Option<String>) -> Result<()> {
    let thread = st.store.thread(&thread_id)?;
    let mut ctx = Ctx {
        st: st.clone(),
        sink: sink.clone(),
        thread_id: thread_id.clone(),
        kind: BackendKind::Codex,
        account_id: launch.account.id.clone(),
        label: launch.account.name.clone(),
        status: thread.status.clone(),
        interrupting: false,
        stopping: false,
        raw: vec![],
        approvals: HashMap::new(),
        rpc_next: 0,
        init_id: 0,
        thread_req_id: 0,
        resuming: false,
        codex_thread: thread.session_id.clone(),
        codex_start: None,
        codex_turn: None,
        retired_turns: HashSet::new(),
        steer: None,
        retry: None,
        steer_replies: HashMap::new(),
        completion: None,
        writing_prompt: false,
        claude_busy: false,
        limit_deadline: None,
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
        if ctx.completion.is_some() && ctx.queued.is_empty() && rx.is_empty() {
            ctx.publish_completion(&rx);
            report_branch(&ctx).await;
        }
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
                Some(Cmd::Answer { .. }) => continue,
            }
        };
        let is_check_in = msg == CLOUD_CHECK_IN;
        ctx.completion = None;
        ctx.set_status("working", None);
        match cloud_turn(&mut ctx, &launch, &msg, &mut rx).await? {
            CloudTurn::Done => {
                detached = false;
                quiet_since = None;
                warned = false;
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
    let (env_set, env_remove) = crate::backends::account_env(&launch.account);
    let plan = crate::backends::CommandPlan { program: launch.program.clone(), args: launch.args(ctx.codex_thread.as_deref(), msg).into_iter().map(Into::into).collect(), env_set, env_remove, cwd: launch.cwd.clone(), preamble: None };
    let mut child = OwnedGroup::new(plan.spawn_pipes().await.with_context(|| format!("could not start {}", plan.program.display()))?);
    drop(child.stdin.take()); // the message is an argument; closing stdin starts the turn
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
    let mut stopped = false;
    let session = child.supervise(async {
        loop {
            tokio::select! {
                line = lines.next_line() => match line {
                    Ok(Some(l)) => {
                        ctx.raw.push(l.clone());
                        for e in codex::parse_exec_line(&l) {
                            match &e {
                                BackendEvent::Started { session_id, .. } if !session_id.is_empty() => {
                                    if ctx.codex_thread.as_deref() != Some(session_id.as_str()) {
                                        ctx.codex_thread = Some(session_id.clone());
                                        let _ = ctx.st.store.set_thread_session(&ctx.thread_id, Some(session_id));
                                    }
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
                        stopped = true;
                        break;
                    }
                    Some(Cmd::Interrupt) => {
                        ctx.add("system", "Council", "A running cloud task can't be interrupted from Council; open it on chatgpt.com/codex to stop it.", None, None, None);
                    }
                    Some(Cmd::Answer { .. }) => {}
                }
            }
        }
        Ok(())
    }).await;
    if stopped {
        let _ = child.signal(libc::SIGTERM);
    }
    let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.exited()).await;
    child.finish().await?;
    // All of stderr, not just what arrived before the exit.
    drain_stderr(err_reader).await;
    ctx.flush_raw();
    session?;
    if stopped {
        return Ok(CloudTurn::Stopped);
    }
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
