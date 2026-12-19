//! One long-running CLI process per worker.
//!
//! * Claude: `claude -p --input-format stream-json …`; messages are lines on stdin, approvals are
//!   `control_request`/`control_response`, Interrupt is a `control_request {subtype: interrupt}`.
//! * Codex: `codex app-server --listen stdio://` (JSON-RPC); `thread/start` or `thread/resume`, then
//!   `turn/start` (idle) or `turn/steer` (mid-turn); approvals are server requests we answer.
//!
//! The event log omits Codex file payloads. Decision evidence is available only through live inspection.

mod approval_stream;
use super::file_approval::policy::{FileRequest, Session};
use super::status;
use crate::backends::{claude, classify_error_text, codex, BackendError, BackendEvent, BackendKind, LaunchSpec};
use crate::chats::Sink;
use crate::state::AppState;
use crate::store::{Item, Thread};
use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex as StdMutex};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

#[derive(Debug)]
pub enum Cmd {
    Send(String),
    Notes(Vec<super::coordinator::PendingNote>),
    /// `remember`: also allow the same thing for the rest of this thread.
    Answer { item_id: String, allow: bool, remember: bool, delegated: bool, lease: Option<std::sync::Weak<crate::mcp::Grant>>, reply: tokio::sync::oneshot::Sender<Result<()>> },
    Interrupt,
    Stop,
}

impl Cmd {
    /// Called only when the destination process and its input are ready.
    pub(super) fn dispatch_text(self, st: &AppState, destination: &str) -> Option<String> {
        match self {
            Self::Send(text) => Some(text),
            Self::Notes(notes) => {
                let thread = st.store.thread(destination).ok()?;
                if thread.kind != "coordinator" || thread.cloud
                    || st.store.seat_thread(&thread.project_id, "coordinator").ok()??.id != destination {
                    return None;
                }
                let lines = super::coordinator::render_notes(st, &thread.project_id, &notes);
                (!lines.is_empty()).then(|| lines.join("\n"))
            }
            _ => None,
        }
    }
}

pub type Workers = tokio::sync::Mutex<HashMap<String, mpsc::UnboundedSender<Cmd>>>;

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

// The supervisor owns the child across every early return from the event
// loop. Keep the registration as a removal interlock if reaping fails.
async fn confirm_exit(child: &mut Option<tokio::process::Child>) -> bool {
    let Some(child) = child.as_mut() else { return true };
    if matches!(child.try_wait(), Ok(Some(_))) { return true; }
    let _ = child.start_kill();
    child.wait().await.is_ok()
}

/// Start the worker's process. `first` is sent as the first message once the session is ready.
pub async fn spawn(st: Arc<AppState>, sink: Sink, thread_id: String, spec: LaunchSpec, first: Option<String>) -> Result<()> {
    spawn_command(st, sink, thread_id, spec, first.map(Cmd::Send)).await
}

pub(super) async fn spawn_command(st: Arc<AppState>, sink: Sink, thread_id: String, spec: LaunchSpec, first: Option<Cmd>) -> Result<()> {
    let has_first = first.is_some();
    let (tx, rx) = mpsc::unbounded_channel();
    {
        let mut w = st.workers.lock().await;
        if w.contains_key(&thread_id) {
            bail!("This worker is already running");
        }
        st.store.thread(&thread_id)?; // a racing removal may have deleted it
        w.insert(thread_id.clone(), tx.clone());
    }
    if let Some(m) = first {
        let _ = tx.send(m);
    }
    let old = st.store.thread(&thread_id).map(|t| t.status).unwrap_or_default();
    st.store.set_thread_status(&thread_id, "starting", None)?;
    emit(&sink, &thread_id, "status", json!({"status": "starting"}));
    super::status_changed(&st, &thread_id, &old, "starting");
    tokio::spawn(async move {
        let mut child = None;
        let r = run(st.clone(), sink.clone(), thread_id.clone(), spec, rx, has_first, &mut child).await;
        let confirmed = confirm_exit(&mut child).await;
        st.grants.revoke_thread(&thread_id);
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
        if confirmed { st.workers.lock().await.remove(&thread_id); }
    });
    Ok(())
}

/// Never infer a live decision from SQLite. A new process starts with no
/// reviews, even if crash recovery or a previous expiry write failed.
pub(crate) struct LiveReview {
    item: Item,
    session: Session,
    operation: Option<FileRequest>,
}

pub(super) fn can_delegate_file(st: &AppState, item: &Item) -> bool {
    let (session, operation) = {
        let reviews = st.approval_reviews.lock().unwrap_or_else(|e| e.into_inner());
        let Some(review) = reviews.get(&item.id).filter(|r| &r.item == item) else { return false };
        (review.session.clone(), review.operation.clone())
    };
    session.guard(st, &item.thread_id, operation.as_ref(), || Ok(())).is_ok()
}

pub(crate) fn inspect(st: &AppState, mut row: Item) -> Item {
    if row.kind != "approval" { return row; }
    if row.status.as_deref() == Some("open") {
        let reviews = st.approval_reviews.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(review) = reviews.get(&row.id).map(|r| &r.item).filter(|r| r.thread_id == row.thread_id
            && r.label == row.label && r.created_at == row.created_at && r.ref_ == row.ref_) {
            return review.clone();
        }
        row.status = Some("expired".into());
    }
    // This also hides legacy rows saved with inline evidence.
    row.text = "Permission request".into();
    row.data = None;
    row.ref_ = None;
    row
}

struct Approval {
    rpc: Value,
    input: Value,
    file: bool,
    prepared: Option<super::file_approval::Prepared>,
    // Sole strong reference. Dropping this entry revokes delayed coordinator
    // notes even when SQLite cannot yet retire the displayed card.
    live: Arc<()>,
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
    approvals: HashMap<String, Approval>,
    // Claude repeats declined tool inputs in the turn result. Never recover
    // this correlation from public history or carry it across turns.
    claude_denials: Vec<(String, Value)>,
    // Only card IDs, never RPC handles, survive a failed persistence attempt.
    pending_expiry: HashSet<String>,
    // RPC IDs belong to this app-server connection, including across turns.
    // A fresh process gets a new set, even when resuming the same thread.
    terminal_rpcs: HashSet<Value>,
    file_session: Session,
    files: super::file_approval::Pending,
    /// Codex protocol state
    rpc_next: u64,
    init_id: u64,
    thread_req_id: u64,
    resuming: bool,
    codex_thread: Option<String>,
    codex_turn: Option<String>,
    // Codex turn IDs are opaque. Remember completed and superseded IDs for
    // this process instead of trying to order them by string or timestamp.
    retired_turns: HashSet<String>,
    before_ready: Vec<Cmd>,
    queued: Vec<String>,
    spec: LaunchSpec,
}

// The process loop also exits via ? (protocol errors, broken pipes) and
// cancellation. Retire cards before releasing this worker's registration.
impl Drop for Ctx {
    fn drop(&mut self) {
        self.expire_all();
        self.flush_raw();
    }
}

impl Ctx {
    fn retire_turn(&mut self) {
        if let Some(turn) = self.codex_turn.take() {
            self.retired_turns.insert(turn);
        }
        self.expire_all();
    }

    fn expire(&mut self, key: &str) {
        self.consume(key);
        self.expire_card(key);
    }

    fn hide_review(&self, key: &str) {
        let removed = self.st.approval_reviews.lock().unwrap_or_else(|e| e.into_inner()).remove(key);
        if removed.is_some() {
            // Invalidate the exact card before any SQLite repair or reread.
            emit(&self.sink, &self.thread_id, "approval_retired", json!({"item_id": key}));
        }
    }

    fn consume(&mut self, key: &str) {
        if let Some(request) = self.approvals.remove(key) {
            self.hide_review(key);
            if request.file { self.files.resolve(&request.rpc); }
            if self.kind == BackendKind::Codex { self.terminal_rpcs.insert(request.rpc); }
        }
    }

    // Closing history is best-effort after retirement. Never propagate a database
    // diagnostic to the worker loop or re-register an RPC to retry the write.
    fn expire_card(&mut self, key: &str) {
        match self.st.store.expire_approval(&self.thread_id, key) {
            Ok(Some(it)) => {
                self.pending_expiry.remove(key);
                emit(&self.sink, &self.thread_id, "item_updated", json!({"item": it}));
            }
            result => {
                let card = self.st.store.item(key);
                // A trigger can silently ignore an update. Confirm closure.
                if result.is_ok() && card.as_ref().is_ok_and(|it| it.status.as_deref() != Some("open")) {
                    self.pending_expiry.remove(key);
                    return;
                }
                if self.pending_expiry.insert(key.to_owned()) {
                    if let Ok(mut it) = card {
                        it.status = Some("expired".into());
                        it.text = "Request closed. History update pending.".into();
                        it.data = None;
                        emit(&self.sink, &self.thread_id, "item_updated", json!({"item": it}));
                    }
                }
            }
        }
    }

    fn reconcile_cards(&mut self) {
        for key in self.pending_expiry.clone() {
            self.expire_card(&key);
        }
    }

    fn expire_all(&mut self) {
        for key in self.approvals.keys().cloned().collect::<Vec<_>>() {
            self.expire(&key);
        }
        self.reconcile_cards();
        if !self.pending_expiry.is_empty() {
            let _ = self.st.store.close_open_approvals(&self.thread_id);
        }
        self.files.turn(None, None);
    }

    fn set_status(&mut self, s: &str, error: Option<&str>) {
        if self.status == s && error.is_none() {
            return;
        }
        let old = std::mem::replace(&mut self.status, s.to_string());
        super::status_changed(&self.st, &self.thread_id, &old, s);
        let _ = self.st.store.set_thread_status(&self.thread_id, s, error);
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

    /// A server resolution is terminal even if Codex keeps the turn running.
    /// Never send a reply to a request the server has already withdrawn.
    fn server_resolved(&mut self, params: &Value) {
        if params.get("threadId").is_some() && params["threadId"].as_str() != self.codex_thread.as_deref() {
            return;
        }
        let Some(req) = params.get("requestId") else { return };
        if self.terminal_rpcs.contains(req) { return; }
        let Some((key, request)) = self.approvals.iter().find(|(_, a)| &a.rpc == req) else {
            // A resolution may precede the request. Require a matching session
            // for this case, since there is no live card to corroborate it.
            if self.codex_thread.as_deref().is_some_and(|t| params["threadId"] == t)
                && (params.get("turnId").is_none() || params["turnId"].as_str() == self.codex_turn.as_deref())
                && (req.is_string() || req.is_i64() || req.is_u64()) {
                self.terminal_rpcs.insert(req.clone());
            }
            return;
        };
        if ["turnId", "itemId"].iter().any(|&k| params.get(k).is_some() && params[k] != request.input[k]) {
            return;
        }
        let key = key.clone();

        self.expire(&key);
        self.resume_after_expiry("Codex resolved the request");
    }

    async fn expire_file_item(&mut self, params: &Value, item: &str,
        stdin: &mut tokio::process::ChildStdin, refuse: bool) -> Result<()> {
        let keys: Vec<_> = self.approvals.iter().filter_map(|(key, Approval { input, file, rpc, .. })| {
            (*file && input["threadId"] == params["threadId"] && input["turnId"] == params["turnId"]
                && input["itemId"].as_str() == Some(item)).then(|| (key.clone(), rpc.clone()))
        }).collect();
        if !keys.is_empty() {
            for (key, rpc) in keys {
                // Replacement withdraws our evidence, not the server's pending RPC.
                // Retire first so even a replay cannot elicit a second response.
                self.expire(&key);
                if refuse {
                    write_line(stdin, &codex::rpc_result(&rpc, codex::approval_result(false))).await?;
                }
            }
            self.resume_after_expiry("Codex changed or completed the proposed file operation");
        }
        Ok(())
    }

    fn resume_after_expiry(&mut self, activity: &str) {
        if self.approvals.is_empty() && self.status == "waiting_for_you" {
            self.activity(activity);
            self.set_status("working", None);
        }
    }

    fn apply(&mut self, e: BackendEvent) -> Result<()> {
        // A matching turn completion must retire the cards before publishing idle.
        if self.kind == BackendKind::Codex && matches!(&e, BackendEvent::TurnDone { .. }) {
            self.retire_turn();
        }
        // Publish approval status only after the card exists for the supervisor.
        if let Some(s) = status::after_event(&self.status, &e, self.interrupting).filter(|_| !matches!(&e, BackendEvent::ApprovalNeeded { .. })) {
            // An approval answer, not a later event, moves us out of "waiting for you".
            if !(self.status == "waiting_for_you" && s == "working") {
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
                    return Ok(()); // shown as the progress checklist instead
                }
                // Claude emits Bash arguments before it asks for permission.
                let (title, input) = if self.kind == BackendKind::Claude && kind == crate::backends::ToolKind::Command {
                    ("Run command".to_owned(), Value::Null)
                } else { (title, input) };
                // The coordinator may quote private review details in its rationale.
                let input = if title.ends_with("approve_worker_request") { Value::Null } else { input };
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
                let file = self.kind == BackendKind::Codex && tool == "fileChange";
                let mut data = if file { json!({"tool": tool}) } else { json!({"tool": tool, "input": input}) };
                let summary = if file {
                    data["fileChange"] = self.files.claim(&req_id, &input);
                    if data["fileChange"]["verified"] == true { "Review proposed file changes" } else { "File changes could not be verified. Only denial is available." }.to_owned()
                } else { summary };
                let prepared = if file && data["fileChange"]["managed"] == true {
                    let staged = self.files.verified(&req_id, &input).and_then(|op| op.prepare().ok());
                    data["fileChange"]["managed"] = json!(staged.is_some() && self.spec.branch.is_some());
                    staged
                } else { None };
                // Publish only after the live review is registered. Neither the
                // wire request ID nor the evidence belongs in the timeline.
                let title = if self.kind == BackendKind::Codex { summary.as_str() } else { "Review permission request" };
                if let Ok(it) = self.st.store.add_item(&self.thread_id, "approval", &tool, title, None, Some("open"), None) {
                    data["live"] = json!(true);
                    let review = Item { data: Some(data), text: summary.clone(), ..it.clone() };
                    let operation = prepared.as_ref().and_then(|_|
                        self.files.verified(&req_id, &input)?.policy_request());
                    let request = Approval { rpc: req_id, input: input.clone(), file, prepared, live: Arc::new(()) };
                    let live = Arc::downgrade(&request.live);
                    self.approvals.insert(it.id.clone(), request);
                    self.st.approval_reviews.lock().unwrap_or_else(|e| e.into_inner()).insert(it.id.clone(), LiveReview {
                        item: review.clone(), session: self.file_session.clone(), operation,
                    });
                    emit_item(&self.sink, &it);
                    self.set_status("waiting_for_you", None);
                    if super::coordinator::approval_routine(&review).is_some() {
                        let (st, sink) = (self.st.clone(), self.sink.clone());
                        let card = it.clone();
                        tokio::spawn(async move { super::coordinator::queue_review(&st, &sink, &card, live).await; });
                    }
                    // The coordinator plans and delegates; with "coordinator delegates" on (the default),
                    // its requests to change things are declined for it instead of waiting for the user.
                    let coordinator = self.st.store.thread(&self.thread_id).map(|t| t.kind == "coordinator").unwrap_or(false);
                    let mode = self.st.settings().auto_approve;
                    let auto = if coordinator || file {
                        None
                    } else if mode == "reads" || mode == "routine" {
                        super::routine::read_only(&tool, &input).map(|c| ("a read-only command", c)).or_else(|| super::routine::stdin_routine(&input).map(|c| ("input to a terminal it already started", c))).or_else(|| {
                            (mode == "routine").then(|| super::routine::routine(&tool, &input)).flatten().map(|c| ("a routine command", c))
                        })
                    } else {
                        None
                    };
                    if let Some((what, _)) = auto {
                        let (st, tid, iid) = (self.st.clone(), self.thread_id.clone(), it.id.clone());
                        tokio::spawn(async move {
                            let _ = super::answer(&st, &tid, &iid, true, false).await;
                        });
                        self.activity(&format!("Council allowed {what}"));
                    } else if coordinator && self.st.settings().coordinator_delegates {
                        let (st, tid, iid) = (self.st.clone(), self.thread_id.clone(), it.id.clone());
                        tokio::spawn(async move {
                            let _ = super::answer(&st, &tid, &iid, false, false).await;
                        });
                        self.activity("Asked to change something itself; Council declined it (the coordinator delegates to workers)");
                    } else {
                        self.activity(&format!("Waiting for you: {title}"));
                    }
                } else {
                    // The evidence was claimed before storage. Retire it before
                    // attempting any further I/O, even if the refusal fails.
                    if file { self.files.resolve(&req_id); }
                    if self.kind == BackendKind::Codex { self.terminal_rpcs.insert(req_id); }
                    bail!("Council could not save the approval request. No permission was granted.");
                }
            }
            BackendEvent::Denied { tool, input } => {
                let mine = self.claude_denials.iter().any(|(name, args)| name == &tool && args == &input);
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
            BackendEvent::Error { error, message } => {
                let text = if self.kind == BackendKind::Codex { failure_message(&error) } else { &message };
                self.add("error", &self.label.clone(), text, None, None, None);
            }
            BackendEvent::TurnDone { ok, message, error, .. } => {
                self.claude_denials.clear();
                if !ok && !self.interrupting {
                    let m = if self.kind == BackendKind::Codex {
                        failure_message(error.as_ref().unwrap_or(&BackendError::Other)).to_owned()
                    } else { message.unwrap_or_else(|| "The turn failed".into()) };
                    self.add("error", &self.label.clone(), &m, Some(json!({"error": error})), None, None);
                    if self.status == "usage_limit" {
                        crate::chats::set_limit(&self.st, &self.sink, &self.account_id, true, None);
                    }
                } else if self.interrupting {
                    self.add("system", "Council", "Interrupted.", None, None, None);
                }
                self.interrupting = false;
                self.flush_raw();
            }
            BackendEvent::UserEcho { .. } => {}
        }
        Ok(())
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

async fn run(st: Arc<AppState>, sink: Sink, thread_id: String, mut spec: LaunchSpec, mut rx: mpsc::UnboundedReceiver<Cmd>, has_first: bool, slot: &mut Option<tokio::process::Child>) -> Result<()> {
    let thread: Thread = st.store.thread(&thread_id)?;
    let account = st.store.account(thread.account_id.as_deref().unwrap_or("")).context("This worker's account was removed in Settings")?;
    // Codex may refuse an override for a plugin-provided MCP server; drop it and try again.
    for _attempt in 0..8 {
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
            file_session: Session::launch(&st, &thread),
            files: super::file_approval::Pending::new(
                (account.kind == BackendKind::Codex && spec.role == crate::backends::Role::Worker && spec.remote.is_none() && !thread.cloud
                    && thread.kind == "worker" && matches!(thread.profile.as_str(), "edit_in_worktree" | "edit_and_push")
                    && spec.profile != crate::backends::PermissionProfile::ReadOnly
                    && thread.worktree_path.as_deref() == spec.cwd.to_str())
                    .then_some(spec.cwd.as_path())),
            claude_denials: vec![],
            approvals: HashMap::new(),
            pending_expiry: HashSet::new(),
            terminal_rpcs: HashSet::new(),
            rpc_next: 0,
            init_id: 0,
            thread_req_id: 0,
            resuming: false,
            codex_thread: None,
            codex_turn: None,
            retired_turns: HashSet::new(),
            before_ready: vec![],
            queued: vec![],
            spec: spec.clone(),
        };
        let mut plan = crate::backends::plan(&spec);
        // Register the child before the fallible SSH preamble write.
        let preamble = plan.preamble.take();
        let child = slot.insert(plan.spawn_piped().await.with_context(|| format!("could not start {}", plan.program.display()))?);
        let pid = child.id();
        let mut stdin = child.stdin.take().expect("piped");
        if let Some(p) = preamble { stdin.write_all(p.as_bytes()).await?; }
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
                    let mut cut = s.len() - 32_000;
                    while !s.is_char_boundary(cut) { cut += 1; }
                    s.drain(..cut);
                }
            }
        });

        if account.kind == BackendKind::Codex {
            ctx.rpc_next = 1;
            ctx.init_id = 1;
            write_line(&mut stdin, &codex::rpc_request(1, "initialize", codex::initialize_params())).await?;
        }

        let mut lines = approval_stream::Stream::new(BufReader::new(stdout).lines());
        let mut initialized = account.kind == BackendKind::Claude;
        if account.kind == BackendKind::Claude && !has_first {
            // Claude prints nothing until it gets a message: it is ready and waiting.
            ctx.set_status("idle", None);
        }
        let mut retry_expiry = tokio::time::interval(std::time::Duration::from_secs(1));
        retry_expiry.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                // Consume already-readable withdrawals and patch updates before
                // dispatching a queued decision for the same provider request.
                biased;
                _ = retry_expiry.tick(), if !ctx.pending_expiry.is_empty() => ctx.reconcile_cards(),
                line = lines.next_line() => match line {
                    Ok(Some(l)) => {
                        if ctx.raw.len() >= 200 { ctx.flush_raw(); }
                        match account.kind {
                            BackendKind::Claude => {
                                let events = claude::parse_line(&l);
                                if thread.kind == "worker" && !events.iter().any(|e| matches!(e,
                                    BackendEvent::ApprovalNeeded { .. } | BackendEvent::Denied { .. }
                                    | BackendEvent::ToolCall { kind: crate::backends::ToolKind::Command, .. }
                                )) && !l.contains("control_request") && !l.contains("permission_denials") {
                                    ctx.raw.push(l);
                                }
                                for e in events { ctx.apply(e)?; }
                            }
                            BackendKind::Codex => {
                                let Ok(v) = serde_json::from_str::<Value>(&l) else { continue };
                                if thread.kind == "worker" && !contains_command(&v) && !super::file_approval::contains_patch(&v) && !contains_diagnostic(&v) { ctx.raw.push(l); }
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
                    Some(msg @ (Cmd::Send(_) | Cmd::Notes(_))) => send(&mut ctx, &mut stdin, msg).await?,
                    Some(Cmd::Answer { item_id, allow, remember, delegated, lease, reply }) => {
                        let result = answer(&mut ctx, &mut stdin, &mut lines, &item_id, allow, remember, delegated, lease.as_ref()).await;
                        if result.as_ref().is_err_and(|e| e.is::<std::io::Error>()) {
                            ctx.expire_all();
                            let _ = reply.send(result);
                            bail!("Could not write the approval response to the worker");
                        }
                        let _ = reply.send(result);
                    }
                    Some(Cmd::Interrupt) => interrupt(&mut ctx, &mut stdin).await?,
                },
            }
        }
        ctx.expire_all();
        drop(stdin);
        match tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await {
            Ok(result) => { result?; }
            Err(_) => child.kill().await?,
        }
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), err_reader).await;
        let err_text = err_buf.lock().unwrap_or_else(|p| p.into_inner()).clone();
        ctx.flush_raw();

        if account.kind == BackendKind::Codex && !initialized && !ctx.stopping {
            if let Some(name) = codex::refused_mcp_override(&err_text) {
                spec.disable_mcp.retain(|n| *n != name);
                // Put back the messages that were waiting, then retry.
                while let Ok(c) = rx.try_recv() {
                    if matches!(c, Cmd::Send(_) | Cmd::Notes(_)) {
                        ctx.before_ready.push(c);
                    }
                }
                let (tx2, rx2) = mpsc::unbounded_channel();
                for q in ctx.before_ready.drain(..) {
                    let _ = tx2.send(q);
                }
                if let Some(e) = st.workers.lock().await.get_mut(&thread_id) {
                    *e = tx2;
                }
                rx = rx2;
                continue;
            }
        }

        let final_status = status::after_exit(&ctx.status, ctx.stopping);
        let why = if final_status == "failed" {
            Some(format!("The {} process ended. {}", account.kind.as_str(), failure_message(&classify_error_text(&err_text))))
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

async fn send(ctx: &mut Ctx, stdin: &mut tokio::process::ChildStdin, msg: Cmd) -> Result<()> {
    if ctx.kind == BackendKind::Codex && ctx.codex_thread.is_none() {
        ctx.before_ready.push(msg);
        return Ok(());
    }
    // No awaits between rechecking revocation and starting the pipe write.
    let Some(text) = msg.dispatch_text(&ctx.st, &ctx.thread_id) else {
        if ctx.status == "starting" { ctx.set_status("idle", None); }
        return Ok(());
    };
    match ctx.kind {
        BackendKind::Claude => write_line(stdin, &claude::user_message_line(&text)).await?,
        BackendKind::Codex => match (&ctx.codex_thread, &ctx.codex_turn) {
            (None, _) => unreachable!("checked before rendering"),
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

/// No await or provider callback between the live policy checks and publication.
/// The worker loop owns the item/turn. Serialize project/profile changes and
/// session revocation with the final filesystem operation.
fn publish_review(ctx: &mut Ctx, id: &str, delegated: bool, lease: Option<&std::sync::Weak<crate::mcp::Grant>>) -> Result<()> {
    if !delegated { return publish_locked(ctx, id, false, lease); }
    let request = ctx.approvals.get(id).context("request retired")?;
    let intent = ctx.files.verified(&request.rpc, &request.input)
        .and_then(|op| op.policy_request()).context("unverified operation")?;
    let session = ctx.file_session.clone();
    let (st, thread_id) = (ctx.st.clone(), ctx.thread_id.clone());
    session.guard(&st, &thread_id, Some(&intent),
        || publish_locked(ctx, id, true, lease))
}

// The scoped evaluator acquires its save guard before SQLite and the MCP
// registry. Never invoke an evaluator recursively under the database mutex.
fn publish_locked(ctx: &mut Ctx, id: &str, delegated: bool, lease: Option<&std::sync::Weak<crate::mcp::Grant>>) -> Result<()> {
    use anyhow::ensure;
    let request = ctx.approvals.get_mut(id).context("request retired")?;
    let branch = ctx.spec.branch.as_deref().context("no local branch")?;
    ensure!(!branch.is_empty() && branch.split('/').all(|c| !matches!(c, "" | "." | "..") && !c.starts_with('.')), "invalid branch");
    let root = ctx.spec.cwd.to_str().context("invalid cwd")?;
    let st = &ctx.st;
    let db = st.store.conn();
    let (project, profile, tools): (String, String, String) = db.query_row(
        "SELECT t.project_id,t.profile,p.worker_tools FROM threads t
         JOIN projects p ON p.id=t.project_id JOIN thread_items i ON i.thread_id=t.id
         WHERE t.id=?1 AND t.kind='worker' AND t.backend='codex' AND t.cloud=0
           AND t.visual=0 AND t.worktree_path=?2 AND t.branch=?3 AND t.account_id=?4 AND t.status='waiting_for_you'
           AND i.id=?5 AND i.kind='approval' AND i.label='fileChange' AND i.status='open'",
        rusqlite::params![ctx.thread_id,root,branch,ctx.account_id,id],
        |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
    ensure!(matches!(profile.as_str(), "edit_in_worktree" | "edit_and_push")
        && super::profile_of(&profile) == ctx.spec.profile && ctx.spec.remote.is_none()
        && super::worktree_dir(st, &project, branch) == ctx.spec.cwd, "assignment changed");
    let mut publish = || -> Result<()> {
        let op = ctx.files.verified(&request.rpc, &request.input).context("stale evidence")?;
        ensure!(op.root == ctx.spec.cwd && op.supported(), "unsupported patch");
        request.prepared.take().context("not staged")?.publish()
    };
    if delegated {
        ensure!(serde_json::from_str::<crate::store::WorkerTools>(&tools)?.coordinator_approves, "delegation disabled");
        st.grants.while_current(lease.context("missing grant")?, |grant| {
            ensure!(grant.project_id == project, "foreign grant");
            db.query_row("SELECT 1 FROM threads WHERE id=?1 AND project_id=?2 AND kind='coordinator' AND cloud=0",
                rusqlite::params![grant.thread_id,project], |_| Ok(()))?;
            publish()
        })
    } else {
        publish()
    }
}

async fn answer(ctx: &mut Ctx, stdin: &mut tokio::process::ChildStdin, lines: &mut approval_stream::Stream, item_id: &str, allow: bool, remember: bool, delegated: bool, lease: Option<&std::sync::Weak<crate::mcp::Grant>>) -> Result<()> {
    let Approval { rpc: req, input, file, .. } = ctx.approvals.get(item_id).context("That request isn't open any more")?;
    let review = inspect(&ctx.st, ctx.st.store.item(item_id)?);
    if review.thread_id != ctx.thread_id || review.status.as_deref() != Some("open") {
        bail!("That request isn't open any more");
    }
    if allow && ctx.kind == BackendKind::Codex && review.label == "permissions" {
        bail!("Council does not grant expanded Codex permissions. Decline this request.");
    }
    if allow && review.label == "commandExecution" && !input["command"].as_str().is_some_and(|c| !c.trim().is_empty()) {
        bail!("The exact command is unavailable");
    }
    if delegated {
        let grant = lease.context("An active coordinator grant is required for write-time containment.")?;
        if *file && !can_delegate_file(&ctx.st, &review) {
            bail!("Worker file policy does not permit this request");
        }
        if super::coordinator::approval_routine(&review).is_none() {
            bail!("This request requires owner review");
        }
        let t = ctx.st.store.thread(&ctx.thread_id)?;
        if t.kind != "worker" || !ctx.st.store.project(&t.project_id)?.worker_tools.coordinator_approves {
            bail!("Worker delegation is disabled");
        }
        // Even a queued denial consumes a live decision. Recheck the exact
        // issuance, project and coordinator seat when the worker dispatches.
        let coordinator = ctx.st.store.seat_thread(&t.project_id, "coordinator")?
            .context("Coordinator seat unavailable")?;
        ctx.st.grants.while_current(grant, |active| {
            anyhow::ensure!(active.project_id == t.project_id && active.thread_id == coordinator.id
                && !coordinator.cloud, "Coordinator grant is out of scope");
            Ok(())
        })?;
    }
    if *file && allow {
        let t = ctx.st.store.thread(&ctx.thread_id)?;
        if remember || ctx.interrupting || t.kind != "worker" || t.cloud ||
            !matches!(t.profile.as_str(), "edit_in_worktree" | "edit_and_push") ||
            t.worktree_path.as_deref() != ctx.spec.cwd.to_str() ||
            ctx.files.verified(req, input).is_none() {
            bail!("Cannot verify this exact file change. Deny it and request a fresh patch.");
        }
    }
    // A failed pipe write still needs the normal exit cleanup.
    let (req, input, file) = (req.clone(), input.clone(), *file);
    if file && allow && ctx.approvals[item_id].prepared.is_none() {
        bail!("This patch cannot be published safely. Decline it and request a supported change.");
    }
    match ctx.kind {
        BackendKind::Claude => {
            let id = req.as_str().unwrap_or_default();
            write_line(stdin, &claude::approval_line(id, allow, &input, "The user denied this in Council")).await?;
        }
        BackendKind::Codex => {
            let decision = match review.label.as_str() {
                "permissions" => codex::permission_refusal(),
                _ if file => codex::approval_result(false),
                _ => codex::approval_decision(&input, allow, remember),
            };
            let response = codex::rpc_result(&req, decision);
            if file && allow {
                // Keep the proof private and non-actionable throughout delivery.
                ctx.hide_review(item_id);
                let terminal = lines.decline(stdin, &response).await?;
                if !terminal.as_ref().is_some_and(|v| ctx.files.declined(&req, &input, v)) {
                    ctx.expire(item_id);
                    ctx.resume_after_expiry("Council could not confirm the exact file refusal");
                    bail!("No matching terminal file decline. Council did not apply the patch.");
                }
            } else {
                write_line(stdin, &response).await?;
            }
        }
    }
    // Recheck policy, grant and filesystem after the provider has closed
    // the exact proposal. The terminal event will be processed normally next.
    if file && allow {
        if let Err(err) = publish_review(ctx, item_id, delegated, lease) {
            ctx.expire(item_id);
            if let Some(failure) = err.downcast_ref::<super::file_approval::PublicationFailure>() {
                // Only this fixed message is safe for history and MCP. Never
                // expose a filesystem path, patch or raw OS diagnostic.
                let message = failure.to_string();
                ctx.add("error", "Council", &message, None, None, None);
                ctx.resume_after_expiry(&message);
                bail!("{message}");
            }
            ctx.resume_after_expiry("Council declined the Codex write and could not safely publish the patch");
            bail!("Codex was declined. Council could not confirm safe publication. Inspect the checkout before requesting another change.");
        }
    }
    ctx.consume(item_id);
    if ctx.kind == BackendKind::Claude && !allow {
        ctx.claude_denials.push((review.label, input.clone()));
    }
    if ctx.kind == BackendKind::Claude && allow && remember {
        // Claude remembers exactly this command for this worker.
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
    let status = match (allow, remember) { (true, true) => "approved_for_thread", (true, false) => "approved", _ => "denied" };
    match ctx.st.store.update_item(item_id, None, None, Some(status)) {
        Ok(it) if it.status.as_deref() == Some(status) => {
            emit(&ctx.sink, &ctx.thread_id, "item_updated", json!({"item": it}));
        }
        _ => {
            ctx.expire_card(item_id);
            ctx.resume_after_expiry("Decision delivered, but its history could not be saved");
            bail!("The decision was sent to the worker. Council could not save its history. Do not retry.");
        }
    }
    if ctx.approvals.is_empty() { ctx.set_status("working", None); }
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
                if v.get("error").is_some() {
                    if ctx.resuming {
                        // The saved thread can't be resumed (e.g. deleted). Start a fresh one, and say so.
                        ctx.resuming = false;
                        ctx.add("system", "Council", "Couldn't resume the earlier Codex session. Started a new one that won't remember earlier turns.", None, None, None);
                        ctx.rpc_next += 1;
                        ctx.thread_req_id = ctx.rpc_next;
                        write_line(stdin, &codex::rpc_request(ctx.thread_req_id, "thread/start", codex::thread_start_params(&ctx.spec))).await?;
                        return Ok(());
                    }
                    bail!("Codex couldn't start a session");
                }
                let tid = v["result"]["thread"]["id"].as_str().unwrap_or("").to_string();
                ctx.st.store.set_thread_session(&ctx.thread_id, Some(&tid))?;
                ctx.codex_thread = Some(tid);
                if let Some(turns) = v["result"]["thread"]["turns"].as_array() {
                    for old in turns {
                        if matches!(old["status"].as_str(), Some("completed" | "interrupted" | "failed")) {
                            if let Some(id) = old["id"].as_str() { ctx.retired_turns.insert(id.to_owned()); }
                        }
                    }
                }
                if ctx.before_ready.is_empty() { ctx.set_status("idle", None); }
                for q in std::mem::take(&mut ctx.before_ready) {
                    send(ctx, stdin, q).await?;
                }
            } else if v.get("error").is_some() {
                ctx.add("error", "Codex", "Codex could not complete the request.", None, None, None);
            } else if let Some(turn) = v["result"]["turn"]["id"].as_str() {
                if !turn.trim().is_empty() && !ctx.retired_turns.contains(turn) {
                    ctx.codex_turn.get_or_insert_with(|| turn.to_string());
                }
            }
        }
        (Some(m), _) => {
            if has_id && m.ends_with("/requestApproval") && (ctx.terminal_rpcs.contains(&v["id"])
                || v["params"]["turnId"].as_str().is_some_and(|id| ctx.retired_turns.contains(id))) {
                return Ok(());
            }
            if has_id && ctx.approvals.values().any(|request| request.rpc == v["id"]) {
                bail!("Codex reused a pending approval request ID");
            }
            let p = &v["params"];
            // Check identity before parsing loses the notification's scope.
            if matches!(m, "turn/started" | "turn/completed") {
                let Some(thread) = p["threadId"].as_str().filter(|id| !id.trim().is_empty()) else { return Ok(()) };
                let Some(turn) = p["turn"]["id"].as_str().filter(|id| !id.trim().is_empty()) else { return Ok(()) };
                if has_id || Some(thread) != ctx.codex_thread.as_deref() || ctx.retired_turns.contains(turn) { return Ok(()); }
                if m == "turn/completed" {
                    if Some(turn) != ctx.codex_turn.as_deref() {
                        // A completion can arrive before the first observed start.
                        // It has no effect on the current turn, but is terminal for its own ID.
                        ctx.retired_turns.insert(turn.to_owned());
                        return Ok(());
                    }
                } else {
                    if ctx.codex_turn.as_deref().is_some_and(|current| current != turn) {
                        ctx.retire_turn();
                        ctx.resume_after_expiry("Codex started a new turn");
                    }
                    ctx.codex_turn = Some(turn.to_owned());
                    ctx.files.turn(Some(thread), Some(turn));
                }
            }
            if !has_id && m == "serverRequest/resolved" {
                ctx.server_resolved(p);
            }
            if let Some(item) = ctx.files.observe(&v) {
                ctx.expire_file_item(p, item, stdin, m != "item/completed").await?;
            } else if !has_id && matches!(m, "item/started" | "item/completed")
                && matches!(p["item"]["type"].as_str(), Some("fileChange" | "file_change")) {
                // An unrelated item with the same ID must not affect the tool row either.
                return Ok(());
            }
            if has_id && m == "item/fileChange/requestApproval" {
                if let Some(item) = p["itemId"].as_str() {
                    ctx.expire_file_item(p, item, stdin, true).await?;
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
                    let approval = matches!(&e, BackendEvent::ApprovalNeeded { .. });
                    if let Err(err) = ctx.apply(e) {
                        if !approval { return Err(err); }
                        let refusal = match m {
                            "item/fileChange/requestApproval" => codex::approval_result(false),
                            "item/permissions/requestApproval" => codex::permission_refusal(),
                            _ => codex::approval_decision(p, false, false),
                        };
                        write_line(stdin, &codex::rpc_result(&v["id"], refusal)).await?;
                        let message = "Council declined the request because it could not save the approval card.";
                        if ctx.add("error", "Council", message, None, None, None).is_none() {
                            return Err(err);
                        }
                        ctx.activity(message);
                    }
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

// Raw turn snapshots may repeat command arguments outside the original item.
fn contains_command(v: &Value) -> bool {
    match v {
        Value::Array(items) => items.iter().any(contains_command),
        Value::Object(fields) => fields.contains_key("command") || fields.contains_key("argv")
            || matches!(v["type"].as_str(), Some("commandExecution" | "command_execution"))
            || v["method"].as_str().is_some_and(|m| m.starts_with("item/commandExecution/") || m.ends_with("/requestApproval"))
            || fields.values().any(contains_command),
        _ => false,
    }
}

fn contains_diagnostic(v: &Value) -> bool {
    match v {
        Value::Array(items) => items.iter().any(contains_diagnostic),
        Value::Object(fields) => !v["error"].is_null() || v["method"] == "error"
            || matches!(v["type"].as_str(), Some("error" | "turn.failed"))
            || v["status"] == "failed" || codex::command_failed(v) || fields.values().any(contains_diagnostic),
        _ => false,
    }
}

// Diagnostics can contain complete patches, paths, or command arguments.
// Only a fixed category may leave the process reader.
fn failure_message(error: &BackendError) -> &'static str {
    match error {
        BackendError::UsageLimit => "The account reached its usage limit.",
        BackendError::NotSignedIn => "The CLI reported an authentication problem.",
        BackendError::Other => "The worker failed to complete the turn.",
    }
}

enum CloudTurn {
    Done,
    /// The task is still busy with an earlier turn: try again later.
    Busy,
    /// The live stream ended before the turn finished (the task keeps running in the cloud).
    Dropped,
    Stopped,
    Failed(&'static str),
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
        st.store.thread(&thread_id)?; // a racing removal may have deleted it
        w.insert(thread_id.clone(), tx.clone());
    }
    tokio::spawn(async move {
        let mut child = None;
        let r = run_cloud(st.clone(), sink.clone(), thread_id.clone(), launch, rx, first, &mut child).await;
        let confirmed = confirm_exit(&mut child).await;
        if r.is_err() {
            let msg = "Council could not start or follow the cloud task.";
            let old = st.store.thread(&thread_id).map(|t| t.status).unwrap_or_default();
            let _ = st.store.set_thread_status(&thread_id, "failed", Some(&msg));
            super::status_changed(&st, &thread_id, &old, "failed");
            if let Ok(it) = st.store.add_item(&thread_id, "error", "Council", &msg, None, None, None) {
                emit_item(&sink, &it);
            }
            emit(&sink, &thread_id, "status", json!({"status": "failed", "error": msg}));
        }
        if confirmed { st.workers.lock().await.remove(&thread_id); }
    });
    Ok(())
}

async fn run_cloud(st: Arc<AppState>, sink: Sink, thread_id: String, launch: CloudLaunch, mut rx: mpsc::UnboundedReceiver<Cmd>, first: Option<String>, slot: &mut Option<tokio::process::Child>) -> Result<()> {
    let thread = st.store.thread(&thread_id)?;
    let mut ctx = Ctx {
        file_session: Session::Blocked,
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
        files: Default::default(),
        claude_denials: vec![],
        approvals: HashMap::new(),
        pending_expiry: HashSet::new(),
        terminal_rpcs: HashSet::new(),
        rpc_next: 0,
        init_id: 0,
        thread_req_id: 0,
        resuming: false,
        codex_thread: thread.session_id.clone(),
        codex_turn: None,
        retired_turns: HashSet::new(),
        before_ready: vec![],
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
                Some(Cmd::Answer { .. } | Cmd::Notes(_)) => continue,
            }
        };
        let is_check_in = msg == CLOUD_CHECK_IN;
        ctx.set_status("working", None);
        match cloud_turn(&mut ctx, &launch, &msg, &mut rx, slot).await? {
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
                ctx.add("error", &ctx.label.clone(), m, None, None, None);
                ctx.set_status("failed", Some(m));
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

async fn cloud_turn(ctx: &mut Ctx, launch: &CloudLaunch, msg: &str, rx: &mut mpsc::UnboundedReceiver<Cmd>, slot: &mut Option<tokio::process::Child>) -> Result<CloudTurn> {
    let (env_set, env_remove) = crate::backends::account_env(&launch.account);
    let plan = crate::backends::CommandPlan { program: launch.program.clone(), args: launch.args(ctx.codex_thread.as_deref(), msg).into_iter().map(Into::into).collect(), env_set, env_remove, cwd: launch.cwd.clone(), preamble: None };
    let child = slot.insert(plan.spawn_piped().await.with_context(|| format!("could not start {}", plan.program.display()))?);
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
                let mut cut = s.len() - 16_000;
                while !s.is_char_boundary(cut) { cut += 1; }
                s.drain(..cut);
            }
        }
    });
    let mut lines = BufReader::new(stdout).lines();
    let mut done = false;
    let mut failed = None;
    let mut transient = None;
    loop {
        tokio::select! {
            line = lines.next_line() => match line {
                Ok(Some(l)) => {
                    let Ok(v) = serde_json::from_str::<Value>(&l) else { continue };
                    // Never archive a raw diagnostic, even transient errors followed by a retry.
                    let diagnostic = contains_diagnostic(&v);
                    if !contains_command(&v) && !diagnostic && !super::file_approval::contains_patch(&v) { ctx.raw.push(l); }
                    for mut e in codex::parse_exec_event(&v) {
                        match &e {
                            BackendEvent::Started { session_id, .. } if !session_id.is_empty() => {
                                if ctx.codex_thread.as_deref() != Some(session_id.as_str()) {
                                    ctx.codex_thread = Some(session_id.clone());
                                    let _ = ctx.st.store.set_thread_session(&ctx.thread_id, Some(session_id));
                                }
                            }
                            BackendEvent::TurnDone { ok: false, error, .. } => {
                                failed = Some(failure_message(error.as_ref().unwrap_or(&BackendError::Other)));
                                continue;
                            }
                            BackendEvent::Error { error, .. } => {
                                transient = Some(failure_message(error));
                                continue;
                            }
                            BackendEvent::TurnDone { ok: true, .. } => done = true,
                            BackendEvent::ToolResult { id, .. } if diagnostic => {
                                e = BackendEvent::ToolResult { id: id.clone(), is_error: true, output: "Cloud tool failed.".into() };
                            }
                            _ if diagnostic => continue,
                            _ => {}
                        }
                        ctx.apply(e)?;
                    }
                }
                _ => break,
            },
            c = rx.recv() => match c {
                Some(Cmd::Send(m)) => ctx.queued.push(m),
                Some(Cmd::Stop) | None => {
                    terminate(pid);
                    child.wait().await?;
                    ctx.flush_raw();
                    return Ok(CloudTurn::Stopped);
                }
                Some(Cmd::Interrupt) => {
                    ctx.add("system", "Council", "A running cloud task can't be interrupted from Council; open it on chatgpt.com/codex to stop it.", None, None, None);
                }
                Some(Cmd::Answer { .. } | Cmd::Notes(_)) => {}
            }
        }
    }
    child.wait().await?;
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
    Ok(CloudTurn::Failed(transient.unwrap_or_else(|| failure_message(&classify_error_text(&err)))))
}
