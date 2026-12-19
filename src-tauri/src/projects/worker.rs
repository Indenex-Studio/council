//! One long-running CLI process per worker.
//!
//! * Claude: `claude -p --input-format stream-json …`; messages are lines on stdin, approvals are
//!   `control_request`/`control_response`, Interrupt is a `control_request {subtype: interrupt}`.
//! * Codex: `codex app-server --listen stdio://` (JSON-RPC); `thread/start` or `thread/resume`, then
//!   `turn/start` (idle) or `turn/steer` (mid-turn); approvals are server requests we answer.
//!
//! Everything the CLI prints is stored raw (events table) and turned into timeline items and a status.

use super::status;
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
    RetryMessages,
    Submit { text: String, reservation: Option<i64>, reply: tokio::sync::oneshot::Sender<Result<()>> },
    /// Poll durable coordinator notes from the single consumer when idle.
    Heartbeat,
    PendingAnswers,
    /// `remember`: also allow the same thing for the rest of this thread.
    Answer { item_id: String, allow: bool, remember: bool, reply: tokio::sync::oneshot::Sender<Result<()>> },
    Interrupt,
    Stop,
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

/// Start the worker's process. `first` is sent as the first message once the session is ready.
pub async fn spawn(st: Arc<AppState>, sink: Sink, thread_id: String, spec: LaunchSpec, first: Option<String>) -> Result<()> {
    spawn_command(st, sink, thread_id, spec, first.map(Cmd::Send)).await
}

/// Keep a submission receipt attached when restarting a stopped worker.
pub(super) async fn spawn_command(st: Arc<AppState>, sink: Sink, thread_id: String, spec: LaunchSpec, first: Option<Cmd>) -> Result<()> {
    let has_first = first.is_some();
    let (tx, rx) = mpsc::unbounded_channel();
    {
        let mut w = st.workers.lock().await;
        if w.contains_key(&thread_id) {
            bail!("This worker is already running");
        }
        st.store.require_dispatch_clear(&thread_id)?;
        if st.store.thread(&thread_id)?.account_id.as_deref() != Some(spec.account.id.as_str()) {
            bail!("The account changed while starting this session. Try again.");
        }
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
        let r = run(st.clone(), sink.clone(), thread_id.clone(), spec, rx, has_first).await;
        let _ = super::waiters::cancel(&st, &thread_id, false).await;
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
        st.workers.lock().await.remove(&thread_id);
    });
    Ok(())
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
    claude_submitted: bool,
    // A Claude submission stays pending behind an active prompt. Only a
    // successful write can let the chat record it and clear its draft.
    claude_queue: std::collections::VecDeque<(String, Option<tokio::sync::oneshot::Sender<Result<()>>>)>,
    claude_completion: Option<&'static str>,
    stopping: bool,
    raw: Vec<String>,
    /// Timeline item ID to the originating CLI request.
    approvals: HashMap<String, super::approvals::Request>,
    /// Codex protocol state
    rpc_next: u64,
    init_id: u64,
    thread_req_id: u64,
    resuming: bool,
    codex_thread: Option<String>,
    codex_turn: Option<String>,
    codex_start: Option<u64>,
    early_completion: Option<Value>,
    retired_turns: std::collections::HashSet<String>,
    queued: Vec<String>,
    heartbeat: super::dispatch::Dispatch,
    spec: LaunchSpec,
}

fn expire_cards(store: &crate::store::Store, thread: &str, sink: &Sink) -> Result<()> {
    let (expired, review) = store.expire_approvals(thread)?;
    for item in expired {
        emit(sink, thread, "item_updated", json!({"item": item}));
    }
    if let Some(review) = review {
        sink("decision", json!({"decision": review}));
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn expiry_emits_each_changed_card_before_review_once() {
    let store = crate::store::Store::in_memory().unwrap();
    let p = store.create_project(&crate::store::ProjectInput { name:"Demo".into(), short:"demo".into(), ..Default::default() }).unwrap();
    let t = store.create_thread(&p.id,"Worker","Task","codex","a",None,"read_only","user").unwrap();
    let cards = ["open","open","denied"].map(|status| store.add_item(&t.id,"approval","Bash","Run?",None,Some(status),None).unwrap());
    let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = events.clone();
    let sink: Sink = std::sync::Arc::new(move |name, value| log.lock().unwrap().push((name.to_string(),value)));
    for _ in 0..2 { expire_cards(&store,&t.id,&sink).unwrap(); }
    let events = events.lock().unwrap();
    assert_eq!(events.len(),3);
    assert_eq!(events[2].0,"decision");
    for card in &cards[..2] {
        assert!(events[..2].iter().any(|(name,e)| name=="thread-event" && e["kind"]=="item_updated"
            && e["thread_id"]==t.id && e["item"]["id"]==card.id && e["item"]["status"]=="expired"));
    }
    assert_eq!(store.item(&cards[2].id).unwrap().status.as_deref(),Some("denied"));
}

// Early returns from the protocol loop (including failed approval writes)
// and task cancellation must release dead CLI requests before a restart.
impl Drop for Ctx {
    fn drop(&mut self) {
        self.expire_all();
        self.flush_raw();
    }
}

impl Ctx {
    fn local(st: &Arc<AppState>, sink: &Sink, thread_id: &str, spec: &LaunchSpec) -> Self {
        let account = &spec.account;
        Self {
            st: st.clone(),
            sink: sink.clone(),
            thread_id: thread_id.to_string(),
            kind: account.kind,
            account_id: account.id.clone(),
            label: account.name.clone(),
            status: "starting".into(),
            interrupting: false,
            claude_submitted: false,
            claude_queue: Default::default(),
            claude_completion: None,
            stopping: false,
            raw: vec![],
            approvals: HashMap::new(),
            rpc_next: 0,
            init_id: 0,
            thread_req_id: 0,
            resuming: false,
            codex_thread: None,
            codex_turn: None,
            codex_start: None,
            early_completion: None,
            retired_turns: Default::default(),
            queued: vec![],
            heartbeat: Default::default(),
            spec: spec.clone(),
        }
    }

    fn expire_all(&mut self) {
        if self.approvals.is_empty() { return; }
        match expire_cards(&self.st.store, &self.thread_id, &self.sink) {
            Ok(()) => self.approvals.clear(),
            Err(err) => eprintln!("Council could not expire worker approvals: {err:#}"),
        }
    }

    // A surviving process can withdraw one request or finish one turn.
    // Only process exit uses expire_all and creates an orphan review.
    fn retire(&mut self, rpc: Option<&Value>, item: Option<&Value>) -> Result<()> {
        let updates = super::approvals::retire(&self.st.store, &self.thread_id,
            &mut self.approvals, self.codex_turn.as_deref(), rpc, item)?;
        if updates.is_empty() { return Ok(()); }
        for card in updates {
            emit(&self.sink, &self.thread_id, "item_updated", json!({"item":card}));
        }
        if (rpc.is_some() || item.is_some()) && self.approvals.is_empty() && self.status == "waiting_for_you" {
            self.set_status("working", None);
        }
        Ok(())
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

    fn receipt(&self, ids: Vec<String>) {
        if let Err(err) = self.st.store.acknowledge_heartbeat(&self.thread_id, &ids) {
            eprintln!("Council could not acknowledge coordinator notes: {err:#}");
        }
    }

    fn reject_claude_queue(&mut self, reason: &str) {
        for (_, reply) in self.claude_queue.drain(..) {
            if let Some(reply) = reply {
                let _ = reply.send(Err(anyhow::anyhow!("{reason}")));
            }
        }
    }

    fn complete_claude(&mut self, ok: bool) {
        self.claude_submitted = false;
        if let Some(ids) = self.heartbeat.claude_done(ok && !self.interrupting) {
            self.receipt(ids);
        }
    }

    fn event_status(&mut self, e: &BackendEvent) {
        let next = status::after_event(&self.status, e, self.interrupting);
        if self.kind == BackendKind::Claude {
            if let BackendEvent::TurnDone { ok, .. } = e {
                self.complete_claude(*ok);
                // A result ends one prompt. Keep the slot until the command
                // channel and local backlog have both been examined.
                if self.status != "usage_limit" && matches!(next, Some("idle" | "failed")) {
                    self.claude_completion = next;
                    return;
                }
            }
            if self.status == "usage_limit" || next == Some("usage_limit") {
                self.claude_completion = None;
                self.set_status("usage_limit", None);
                self.reject_claude_queue(CLAUDE_LIMIT);
                return;
            }
        }
        if let Some(s) = next {
            // An approval answer, not a later event, moves us out of "waiting for you".
            if !(self.status == "waiting_for_you" && s == "working") {
                self.set_status(s, None);
            }
        }
    }

    fn apply(&mut self, e: BackendEvent) {
        self.event_status(&e);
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
                    self.approvals.insert(it.id.clone(), super::approvals::Request {
                        rpc: req_id, input: input.clone(), turn: self.codex_turn.clone(),
                    });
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
                if let Some(id) = self.codex_turn.take() { self.retired_turns.insert(id); }
                self.flush_raw();
            }
            BackendEvent::UserEcho { .. } => {}
        }
    }
}

async fn write_line(stdin: &mut (impl tokio::io::AsyncWrite + Unpin), line: &str) -> Result<()> {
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

async fn run(st: Arc<AppState>, sink: Sink, thread_id: String, mut spec: LaunchSpec, mut rx: mpsc::UnboundedReceiver<Cmd>, has_first: bool) -> Result<()> {
    let thread: Thread = st.store.thread(&thread_id)?;
    let account = st.store.account(thread.account_id.as_deref().unwrap_or("")).context("This worker's account was removed in Settings")?;
    // Codex may refuse an override for a plugin-provided MCP server; drop it and try again.
    for _attempt in 0..8 {
        let mut ctx = Ctx::local(&st, &sink, &thread_id, &spec);
        let plan = crate::backends::plan(&spec);
        let mut child = plan.spawn_piped().await.with_context(|| format!("could not start {}", plan.program.display()))?;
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
            if rx.is_empty() {
                settle_claude(&mut ctx, &mut stdin).await?;
            }
            tokio::select! {
                line = lines.next_line() => match line {
                    Ok(Some(l)) => {
                        ctx.raw.push(l.clone());
                        if ctx.raw.len() >= 200 { ctx.flush_raw(); }
                        match account.kind {
                            BackendKind::Claude => {
                                if l.contains("control_cancel_request") {
                                    if let Ok(v) = serde_json::from_str::<Value>(&l) {
                                        if v["type"] == "control_cancel_request" && v["request_id"].is_string() {
                                            ctx.retire(Some(&v["request_id"]), None)?;
                                        }
                                    }
                                }
                                for e in claude::parse_line(&l) {
                                    if matches!(e, BackendEvent::TurnDone { .. }) { ctx.retire(None, None)?; }
                                    ctx.apply(e);
                                }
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
                    Some(Cmd::Heartbeat) => send_heartbeat(&mut ctx, &mut stdin, false).await?,
                    Some(Cmd::PendingAnswers) => send_heartbeat(&mut ctx, &mut stdin, true).await?,
                    Some(Cmd::Submit { text, reply, reservation }) => {
                        submit_message(&mut ctx, &mut stdin, text, reply, reservation).await?;
                    }
                    Some(Cmd::RetryMessages) => dispatch_message(&mut ctx, &mut stdin, None).await?,
                    Some(Cmd::Send(text)) => dispatch_message(&mut ctx, &mut stdin, Some(text)).await?,
                    Some(Cmd::Answer { item_id, allow, remember, reply }) => {
                        let result = answer(&mut ctx, &mut stdin, &item_id, allow, remember).await;
                        let broken = result.as_ref().is_err_and(|e| e.is::<std::io::Error>());
                        let _ = reply.send(result);
                        if broken { bail!("Could not write the approval response to the worker"); }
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
                if let Some(e) = st.workers.lock().await.get_mut(&thread_id) {
                    *e = tx2;
                }
                rx = rx2;
                continue;
            }
        }

        ctx.expire_all();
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

async fn send_heartbeat(ctx: &mut Ctx, stdin: &mut (impl tokio::io::AsyncWrite + Unpin), answers: bool) -> Result<()> {
    if ctx.interrupting || ctx.claude_submitted || ctx.claude_completion.is_some() || ctx.status != "idle" || !ctx.heartbeat.idle() || ctx.codex_turn.is_some() || (ctx.kind == BackendKind::Codex && ctx.codex_thread.is_none()) {
        return Ok(());
    }
    // A running idle session can lose the slot between wake and receipt.
    // Serialize the actual turn start with cold launches as well.
    let state = ctx.st.clone();
    let mut deferred = state.queue_lock.lock().await;
    let thread = state.store.thread(&ctx.thread_id)?;
    if state.store.require_dispatch_clear(&thread.id).is_err() { return Ok(()); }
    if !super::coordinator::admit(&state, &thread, super::coordinator::Entry::Direct)? {
        if answers { deferred.answers.insert(thread.id); }
        return Ok(());
    }
    let mut batch = if answers {
        ctx.st.store.answer_batch(&ctx.thread_id)?
    } else {
        ctx.st.store.heartbeat_batch(&ctx.thread_id, crate::store::now_ms())?
    };
    // A delegation may have been revoked between discovery and retry.
    batch.retain(|note| {
        if answers { return true; }
        let Some(reason) = note.data.as_ref().and_then(|d| d["reason"].as_str()) else { return false };
        let Some(request) = reason.strip_prefix("delegate:") else { return true };
        let Ok(card) = ctx.st.store.item(request) else { return false };
        let Ok(t) = ctx.st.store.thread(&card.thread_id) else { return false };
        super::unattended::active(&ctx.st) && super::unattended::delegated_command(&ctx.st.store, &t, &card).is_some()
    });
    if batch.is_empty() { return Ok(()); }
    // Reserve the worker slot before releasing admission. Neither a
    // coordinator heartbeat nor an answer write may hold up the scheduler.
    if thread.kind == "worker" && !super::status::RUNNING.contains(&thread.status.as_str()) {
        state.store.set_thread_status(&thread.id, "starting", None)?;
    }
    drop(deferred);
    let text = super::dispatch::note_text(&batch);
    send(ctx, stdin, text).await?;
    let ids = batch.into_iter().map(|i| i.id).collect();
    ctx.heartbeat = match ctx.kind {
        BackendKind::Claude => super::dispatch::Dispatch::Claude(ids),
        BackendKind::Codex => super::dispatch::Dispatch::Starting(ctx.rpc_next, ids),
    };
    Ok(())
}

#[cfg(test)]
fn fixture_context(st: &Arc<AppState>, sink: &Sink, id: &str) -> Ctx {
    let account = crate::backends::Account { id:"a".into(), kind:BackendKind::Claude, name:"Fixture".into(), folder:None };
    let spec = LaunchSpec::chat_seat("fixture".into(), account, ".".into());
    Ctx::local(st, sink, id, &spec)
}

#[cfg(test)]
pub(super) async fn interrupt_before_click(st: &Arc<AppState>, sink: &Sink, id: &str, card: &str, mut rx: mpsc::UnboundedReceiver<Cmd>) {
    let mut ctx = fixture_context(st, sink, id);
    ctx.approvals.insert(card.into(), super::approvals::Request {
        rpc: json!("request"), input: json!({"command":"stale"}), turn: None,
    });
    let Some(Cmd::Answer {item_id, allow, remember, reply}) = rx.recv().await else { panic!("missing click") };
    st.store.set_delivery_paused(id, true).unwrap();
    let mut wire = Vec::new();
    interrupt(&mut ctx, &mut wire).await.unwrap();
    let size = wire.len();
    let response = answer(&mut ctx, &mut wire, &item_id, allow, remember).await;
    assert!(response.is_err());
    assert_eq!(wire.len(), size, "no permission reply may reach the CLI");
    reply.send(response).unwrap();
}

/// Simulate a serial CLI with a byte buffer. Exercise the same command
/// consumer, wire format and receipt as a running worker without launching it.
#[cfg(test)]
pub(super) async fn capture_answer_turn(st: &Arc<AppState>, sink: &Sink, id: &str, mut rx: mpsc::UnboundedReceiver<Cmd>) -> Vec<u8> {
    let mut ctx = fixture_context(st, sink, id);
    ctx.status = "idle".into();
    let mut wire = Vec::new();
    while let Ok(cmd) = rx.try_recv() {
        assert!(matches!(cmd, Cmd::PendingAnswers));
        send_heartbeat(&mut ctx, &mut wire, true).await.unwrap();
    }
    assert!(!ctx.heartbeat.idle());
    ctx.complete_claude(true);
    ctx.status = "idle".into();
    send_heartbeat(&mut ctx, &mut wire, true).await.unwrap();
    wire
}

pub(super) const CLAUDE_LIMIT: &str = "Claude reached its usage limit. Your message was not sent.";

// Recheck on the owning loop: a limit or interrupt may have arrived
// since the coordinator checked the persisted state.
async fn submit_message(ctx: &mut Ctx, stdin: &mut (impl tokio::io::AsyncWrite + Unpin),
    text: String, reply: tokio::sync::oneshot::Sender<Result<()>>, reservation: Option<i64>) -> Result<()> {
    let available = if ctx.interrupting || ctx.stopping {
        Err(anyhow::anyhow!("Interruption is still in progress. Your message was not sent."))
    } else if ctx.kind == BackendKind::Claude && ctx.status == "usage_limit" {
        Err(anyhow::anyhow!(CLAUDE_LIMIT))
    } else {
        ctx.st.store.require_dispatch_clear(&ctx.thread_id)
    };
    if let Err(err) = available {
        // Release before replying so a canceled sender cannot strand a slot.
        super::release_submission(&ctx.st, &ctx.sink, &ctx.thread_id, reservation)?;
        let _ = reply.send(Err(err));
        return Ok(());
    }
    if ctx.kind == BackendKind::Claude {
        ctx.claude_queue.push_back((text, Some(reply)));
    } else {
        ctx.queued.push(text);
        let _ = reply.send(Ok(()));
    }
    dispatch_message(ctx, stdin, None).await
}

#[cfg(test)]
pub(super) async fn reject_held_submission(st: &Arc<AppState>, sink: &Sink, id: &str, mut rx: mpsc::UnboundedReceiver<Cmd>) {
    let mut ctx = fixture_context(st, sink, id);
    ctx.status = "idle".into();
    let Ok(Cmd::Submit { text, reply, reservation }) = rx.try_recv() else { panic!("missing submission") };
    assert!(reservation.is_some());
    let mut wire = Vec::new();
    submit_message(&mut ctx, &mut wire, text, reply, reservation).await.unwrap();
    assert!(wire.is_empty() && ctx.claude_queue.is_empty() && !ctx.claude_submitted);
}

#[cfg(test)]
pub(super) async fn limited_seat(st: &Arc<AppState>, sink: &Sink, id: &str, rx: &mut mpsc::UnboundedReceiver<Cmd>, behind_turn: bool) {
    let mut ctx = fixture_context(st, sink, id);
    let mut wire = Vec::new();
    let Some(Cmd::Submit { text, reply, reservation }) = rx.recv().await else { panic!("missing message") };
    let limit = BackendEvent::RateLimit { limited: true, used_pct: None, resets_at: None };
    if behind_turn {
        send(&mut ctx, &mut wire, "Earlier turn".into()).await.unwrap();
        wire.clear();
        submit_message(&mut ctx, &mut wire, text, reply, reservation).await.unwrap();
        assert_eq!(ctx.claude_queue.len(), 1);
        ctx.event_status(&limit);
    } else {
        ctx.event_status(&limit);
        submit_message(&mut ctx, &mut wire, text, reply, reservation).await.unwrap();
    }
    assert_eq!(ctx.status, "usage_limit");
    assert!(ctx.claude_queue.is_empty() && wire.is_empty());
}

#[cfg(test)]
pub(super) async fn seat_reply(st: &Arc<AppState>, sink: &Sink, id: &str, rx: &mut mpsc::UnboundedReceiver<Cmd>, interrupting: bool) {
    let mut ctx = fixture_context(st, sink, id);
    ctx.interrupting = interrupting;
    let Some(Cmd::Submit { text, reply, reservation }) = rx.recv().await else { panic!("missing seat message") };
    let mut wire = Vec::new();
    submit_message(&mut ctx, &mut wire, text, reply, reservation).await.unwrap();
    if interrupting {
        assert!(wire.is_empty());
    } else {
        assert!(String::from_utf8(wire).unwrap().contains("Follow up"));
    }
}

async fn settle_claude(ctx: &mut Ctx, stdin: &mut (impl tokio::io::AsyncWrite + Unpin)) -> Result<()> {
    let Some(status) = ctx.claude_completion.take() else { return Ok(()) };
    if !ctx.claude_queue.is_empty() {
        dispatch_message(ctx, stdin, None).await?;
    }
    if !ctx.claude_submitted {
        ctx.set_status(status, None);
    }
    Ok(())
}

async fn dispatch_message(ctx: &mut Ctx, stdin: &mut (impl tokio::io::AsyncWrite + Unpin), text: Option<String>) -> Result<()> {
    if ctx.interrupting || ctx.st.store.delivery_paused(&ctx.thread_id)? { return Ok(()); }
    if ctx.kind == BackendKind::Claude {
        if ctx.status == "usage_limit" {
            ctx.reject_claude_queue(CLAUDE_LIMIT);
            return Ok(());
        }
        if let Some(text) = text { ctx.claude_queue.push_back((text, None)); }
        if ctx.claude_queue.is_empty() || ctx.claude_submitted || ctx.claude_completion.is_some() {
            return Ok(());
        }
    } else {
        if let Some(text) = text { ctx.queued.push(text); }
        if ctx.queued.is_empty() || ctx.codex_thread.is_none() || ctx.codex_start.is_some() {
            return Ok(());
        }
    }

    // The preceding turn may have finished since Cmd::Send was admitted.
    // Reserve the slot under the same lock as cold launches, before writing
    // to the CLI. A slow pipe must not block other workers or the supervisor.
    let state = ctx.st.clone();
    let mut deferred = state.queue_lock.lock().await;
    let thread = state.store.thread(&ctx.thread_id)?;
    if state.store.require_dispatch_clear(&thread.id).is_err()
        || !super::coordinator::admit(&state, &thread, super::coordinator::Entry::Direct)? {
        deferred.wait_for_slot(&thread.id);
        if thread.status == "starting" && matches!(ctx.status.as_str(), "idle" | "starting") {
            ctx.status = thread.status;
            ctx.set_status("idle", None);
        }
        return Ok(());
    }
    if thread.kind == "worker" && !super::status::RUNNING.contains(&thread.status.as_str()) {
        state.store.set_thread_status(&thread.id, "starting", None)?;
    }
    drop(deferred);
    if ctx.kind == BackendKind::Claude {
        let (text, reply) = ctx.claude_queue.pop_front().expect("checked nonempty above");
        let result = send(ctx, stdin, text).await;
        if let Some(reply) = reply {
            let _ = reply.send(result.as_ref().map(|_| ()).map_err(|e| anyhow::anyhow!("{e:#}")));
        }
        return result;
    }
    for text in std::mem::take(&mut ctx.queued) {
        send(ctx, stdin, text).await?;
    }
    Ok(())
}

#[cfg(test)]
pub(super) async fn stalled_pipe(st: &Arc<AppState>, sink: &Sink, id: &str, answers: bool) {
    let mut ctx = fixture_context(st, sink, id);
    ctx.status = "idle".into();
    let (mut stdin, reader) = tokio::io::duplex(1);
    let write = send_heartbeat(&mut ctx, &mut stdin, answers);
    tokio::pin!(write);
    // Poll the write until the pipe is full. No sleeps or wall-clock races.
    tokio::select! {
        biased;
        result = &mut write => panic!("expected a stalled write: {result:?}"),
        _ = std::future::ready(()) => {}
    }
    assert!(st.queue_lock.try_lock().is_ok());
    assert_eq!(super::coordinator::running_workers(st, None), usize::from(answers));
    super::coordinator::start_queued(st, sink).await;
    assert_eq!(super::coordinator::running_workers(st, None), st.settings().max_workers as usize);
    drop(reader);
    assert!(write.await.is_err());
}

#[cfg(test)]
pub(super) async fn reject_start(st: &Arc<AppState>, sink: &Sink, id: &str, error: bool) {
    let mut ctx = fixture_context(st, sink, id);
    ctx.kind = BackendKind::Codex;
    ctx.codex_thread = Some("thread".into());
    ctx.status = "idle".into();
    let mut wire = Vec::new();
    send_heartbeat(&mut ctx, &mut wire, true).await.unwrap();
    let request = ctx.codex_start.unwrap();
    let response = if error {
        json!({"id":request,"error":{"message":"start rejected"}})
    } else {
        json!({"id":request,"result":{"turn":{}}})
    };
    wire.clear();
    codex_line(&mut ctx, &mut wire, response).await.unwrap();
    assert!(wire.is_empty() && ctx.heartbeat.idle() && ctx.codex_start.is_none());
    assert_eq!(ctx.status, "idle");
}

#[cfg(test)]
pub(super) async fn delayed_message(st: &Arc<AppState>, sink: &Sink, id: &str, occupied: &str, mut rx: mpsc::UnboundedReceiver<Cmd>) {
    let mut ctx = fixture_context(st, sink, id);
    ctx.status = "idle".into();
    let mut wire = Vec::new();
    for _ in 0..2 {
        let Ok(Cmd::Submit { text, reply, reservation }) = rx.try_recv() else { panic!("missing delayed message") };
        submit_message(&mut ctx, &mut wire, text, reply, reservation).await.unwrap();
    }
    assert!(wire.is_empty());
    assert_eq!(ctx.status, "idle");
    assert_eq!(super::coordinator::running_workers(st, None), 1);
    st.store.set_thread_status(occupied, "idle", None).unwrap();
    super::coordinator::start_queued(st, sink).await;
    assert!(matches!(rx.try_recv(), Ok(Cmd::RetryMessages)));
    assert!(rx.try_recv().is_err());
    for _ in 0..2 { dispatch_message(&mut ctx, &mut wire, None).await.unwrap(); }
    assert_eq!(wire.iter().filter(|b| **b == b'\n').count(), 1);
    assert!(ctx.claude_submitted);
    assert_eq!(ctx.claude_queue.len(), 1);
    let project = st.store.thread(id).unwrap().project_id;
    let waiting = st.store.create_thread(&project, "Waiting", "Next task", "claude", "a", None, "read_only", "user").unwrap();
    st.store.set_thread_kind_status_queued(&waiting.id).unwrap();
    ctx.event_status(&BackendEvent::TurnDone { ok:true, text:None, error:None, message:None });
    assert!(!ctx.claude_submitted);
    assert_eq!(super::coordinator::running_workers(st, None), 1);
    super::coordinator::start_queued(st, sink).await;
    assert_eq!(st.store.thread(&waiting.id).unwrap().status, "queued");
    settle_claude(&mut ctx, &mut wire).await.unwrap();
    assert!(ctx.claude_submitted && ctx.claude_queue.is_empty());
    let lines = String::from_utf8(wire).unwrap();
    let messages: Vec<_> = lines.lines().map(|s| {
        serde_json::from_str::<Value>(s).unwrap()["message"]["content"].as_str().unwrap().to_owned()
    }).collect();
    assert_eq!(messages, ["[Coordinator]: one", "[Coordinator]: two"]);
    let mut control = Vec::new();
    interrupt(&mut ctx, &mut control).await.unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&control).unwrap()["request"]["subtype"], "interrupt");
    assert!(ctx.interrupting && ctx.claude_submitted);
    assert_eq!(super::coordinator::running_workers(st, None), 1);
    assert_eq!(st.store.thread(id).unwrap().status, "working");
    ctx.event_status(&BackendEvent::TurnDone { ok:false, text:None, error:None, message:None });
    settle_claude(&mut ctx, &mut control).await.unwrap();
    assert_eq!(st.store.thread(id).unwrap().status, "idle");
    super::coordinator::start_queued(st, sink).await;
    assert_eq!(st.store.thread(&waiting.id).unwrap().status, "starting");
}

#[cfg(test)]
pub(super) async fn cancel_first_claude(st: &Arc<AppState>, sink: &Sink, id: &str, mut rx: mpsc::UnboundedReceiver<Cmd>) {
    let mut ctx = fixture_context(st, sink, id);
    let mut wire = Vec::new();
    let Some(Cmd::Send(first)) = rx.recv().await else { panic!("missing first message") };
    dispatch_message(&mut ctx, &mut wire, Some(first)).await.unwrap();
    assert!(matches!(rx.try_recv(), Ok(Cmd::Interrupt)));
    interrupt(&mut ctx, &mut wire).await.unwrap();
    assert!(!ctx.interrupting && !ctx.claude_submitted);
    assert_eq!(st.store.thread(id).unwrap().status, "idle");
    assert!(st.store.delivery_paused(id).unwrap());
    send_heartbeat(&mut ctx, &mut wire, true).await.unwrap();
    assert!(wire.is_empty());
    super::resume(st.clone(), sink.clone(), id, None).await.unwrap();
    assert!(matches!(rx.try_recv(), Ok(Cmd::PendingAnswers)));
    send_heartbeat(&mut ctx, &mut wire, true).await.unwrap();
    assert!(ctx.claude_submitted);
    ctx.complete_claude(true);
    let sent = String::from_utf8(wire).unwrap();
    assert_eq!(sent.matches("Pending answer").count(), 1);
    assert!(!sent.contains("Canceled task"));
    assert!(st.store.answer_recipients().unwrap().is_empty());
    let mut live = Vec::new();
    dispatch_message(&mut ctx, &mut live, Some("Next".into())).await.unwrap();
    live.clear();
    interrupt(&mut ctx, &mut live).await.unwrap();
    let control: Value = serde_json::from_slice(&live).unwrap();
    assert_eq!(control["request"]["subtype"], "interrupt");
    assert!(ctx.interrupting);
}

async fn send(ctx: &mut Ctx, stdin: &mut (impl tokio::io::AsyncWrite + Unpin), text: String) -> Result<()> {
    match ctx.kind {
        BackendKind::Claude => {
            write_line(stdin, &claude::user_message_line(&text)).await?;
            ctx.claude_submitted = true;
        }
        BackendKind::Codex => match (&ctx.codex_thread, &ctx.codex_turn) {
            (None, _) => {
                ctx.queued.push(text);
                return Ok(());
            }
            (Some(_), None) if ctx.codex_start.is_some() => {
                ctx.queued.push(text);
                return Ok(());
            }
            (Some(t), Some(turn)) => {
                ctx.rpc_next += 1;
                write_line(stdin, &codex::rpc_request(ctx.rpc_next, "turn/steer", codex::turn_steer_params(t, turn, &text))).await?;
            }
            (Some(t), None) => {
                ctx.rpc_next += 1;
                ctx.early_completion = None;
                ctx.codex_start = Some(ctx.rpc_next);
                write_line(stdin, &codex::rpc_request(ctx.rpc_next, "turn/start", codex::turn_start_params(t, &text))).await?;
            }
        },
    }
    if ctx.status != "waiting_for_you" {
        ctx.set_status("working", None);
    }
    Ok(())
}

async fn answer(ctx: &mut Ctx, stdin: &mut (impl tokio::io::AsyncWrite + Unpin), item_id: &str, allow: bool, remember: bool) -> Result<()> {
    let request = ctx.approvals.get(item_id).context("That request isn't open any more")?;
    if ctx.interrupting || !request.matches(ctx.codex_turn.as_deref(), None, None) {
        bail!("That request isn't open any more");
    }
    ctx.st.store.require_open_request(&ctx.thread_id, item_id)?;
    let req = &request.rpc;
    let input = &request.input;
    let command = match ctx.kind {
        BackendKind::Claude => {
            let id = req.as_str().context("Missing approval request ID")?;
            write_line(stdin, &claude::approval_line(id, allow, input, "The user denied this in Council")).await?;
            input["command"].as_str()
        }
        BackendKind::Codex => {
            let decision = codex::approval_decision(input, allow, remember);
            write_line(stdin, &codex::rpc_result(req, decision)).await?;
            None
        }
    };
    let it = ctx.st.store.finish_request(&ctx.thread_id, item_id, allow, remember, command)?;
    ctx.approvals.remove(item_id);
    emit(&ctx.sink, &ctx.thread_id, "item_updated", json!({"item": it}));
    if ctx.approvals.is_empty() {
        ctx.set_status("working", None);
    }
    Ok(())
}

async fn interrupt(ctx: &mut Ctx, stdin: &mut (impl tokio::io::AsyncWrite + Unpin)) -> Result<()> {
    if ctx.interrupting { return Ok(()); }
    ctx.interrupting = true;
    ctx.reject_claude_queue("Interrupted before your message was sent.");
    ctx.queued.clear();
    ctx.retire(None, None)?;
    // A canceled command can own a slot before it owns a CLI turn.
    // There will be no completion event to release that slot.
    if ctx.kind == BackendKind::Claude && !ctx.claude_submitted {
        ctx.claude_completion = None;
        ctx.interrupting = false;
        ctx.status = ctx.st.store.thread(&ctx.thread_id)?.status;
        ctx.set_status("idle", None);
        return Ok(());
    }
    match ctx.kind {
        BackendKind::Claude => write_line(stdin, &claude::interrupt_line()).await?,
        BackendKind::Codex => {
            if ctx.codex_start.is_some() { return Ok(()); }
            if let (Some(t), Some(turn)) = (&ctx.codex_thread, &ctx.codex_turn) {
                ctx.rpc_next += 1;
                write_line(stdin, &codex::rpc_request(ctx.rpc_next, "turn/interrupt", codex::turn_interrupt_params(t, turn))).await?;
            } else {
                // No start was written. Release any slot reserved by a send
                // that was canceled before the worker consumed it.
                ctx.interrupting = false;
                ctx.status = ctx.st.store.thread(&ctx.thread_id)?.status;
                ctx.set_status("idle", None);
            }
        }
    }
    Ok(())
}

// Both the response and notification may arrive first. Consume one start
// only once, and never let a late response rebind a completed turn.
async fn bind_turn(ctx: &mut Ctx, stdin: &mut (impl tokio::io::AsyncWrite + Unpin), turn: &str) -> Result<()> {
    if turn.trim().is_empty() || ctx.retired_turns.contains(turn) { return Ok(()); }
    let Some(request) = ctx.codex_start.take() else { return Ok(()) };
    ctx.codex_turn = Some(turn.to_owned());
    ctx.heartbeat.bind(request, turn);
    if let Some(done) = ctx.early_completion.take().filter(|v| super::dispatch::active_completion(Some(turn), v)) {
        finish_codex(ctx, &done).await?;
        if ctx.interrupting {
            ctx.queued.clear();
        } else if !ctx.queued.is_empty() {
            // Completion overtook the start response. These follow-ups
            // were never steered and need their own slot after release.
            ctx.st.queue_lock.lock().await.wait_for_slot(&ctx.thread_id);
        }
        for event in codex::parse_appserver(&done) { ctx.apply(event); }
        return Ok(());
    }
    if ctx.interrupting {
        ctx.interrupting = false;
        interrupt(ctx, stdin).await?;
    } else {
        dispatch_message(ctx, stdin, None).await?;
    }
    Ok(())
}

#[cfg(test)]
pub(super) async fn pre_id_interrupt(st: &Arc<AppState>, sink: &Sink, id: &str) {
    let mut ctx = fixture_context(st, sink, id);
    ctx.kind = BackendKind::Codex;
    let mut wire = Vec::new();
    send(&mut ctx, &mut wire, "cancel before handshake".into()).await.unwrap();
    interrupt(&mut ctx, &mut wire).await.unwrap();
    assert!(ctx.queued.is_empty() && wire.is_empty());
    ctx.codex_thread = Some("thread".into());
    send(&mut ctx, &mut wire, "start".into()).await.unwrap();
    send(&mut ctx, &mut wire, "queued".into()).await.unwrap();
    wire.clear();
    interrupt(&mut ctx, &mut wire).await.unwrap();
    ctx.retired_turns.insert("old".into());
    let request = ctx.codex_start.unwrap();
    let started = |thread: &str, turn: &str| json!({"method":"turn/started","params":{"threadId":thread,"turn":{"id":turn}}});
    let response = |id, turn: &str| json!({"id":id,"result":{"turn":{"id":turn}}});
    for v in [started("thread","old"), started("foreign","other"), response(request+10,"other")] {
        codex_line(&mut ctx, &mut wire, v).await.unwrap();
    }
    assert!(ctx.interrupting && wire.is_empty());
    for v in [started("thread","target"), response(request,"target"), started("thread","other")] {
        codex_line(&mut ctx, &mut wire, v).await.unwrap();
    }
    let rpc: Value = serde_json::from_slice(&wire).unwrap();
    assert_eq!(rpc["method"], "turn/interrupt");
    assert_eq!(rpc["params"]["turnId"], "target");
    assert_eq!(ctx.codex_turn.as_deref(), Some("target"));
    ctx.retired_turns.insert(ctx.codex_turn.take().unwrap());
    ctx.interrupting = false;
    send(&mut ctx, &mut wire, "next".into()).await.unwrap();
    wire.clear();
    interrupt(&mut ctx, &mut wire).await.unwrap();
    let next = ctx.codex_start.unwrap();
    for v in [response(request,"target"), response(next,"next"), started("thread","next")] {
        codex_line(&mut ctx, &mut wire, v).await.unwrap();
    }
    let rpc: Value = serde_json::from_slice(&wire).unwrap();
    assert_eq!(rpc["params"]["turnId"], "next");
    assert!(ctx.queued.is_empty());
}

async fn finish_codex(ctx: &mut Ctx, v: &Value) -> Result<()> {
    if v["params"]["turn"]["status"] == "interrupted" {
        super::waiters::cancel(&ctx.st, &ctx.thread_id, true).await?;
        ctx.interrupting = true;
    }
    if let Some(ids) = ctx.heartbeat.codex_done(v, ctx.interrupting) {
        ctx.receipt(ids);
    }
    Ok(())
}

/// One JSON-RPC message from `codex app-server`.
async fn codex_line(ctx: &mut Ctx, stdin: &mut (impl tokio::io::AsyncWrite + Unpin), v: Value) -> Result<()> {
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
                ctx.st.store.set_thread_session(&ctx.thread_id, Some(&tid))?;
                ctx.codex_thread = Some(tid);
                if ctx.st.store.delivery_paused(&ctx.thread_id)? { ctx.queued.clear(); }
                if ctx.queued.is_empty() {
                    ctx.set_status("idle", None);
                }
                dispatch_message(ctx, stdin, None).await?;
            } else if ctx.codex_start == Some(id) {
                if let Some(turn) = v["result"]["turn"]["id"].as_str().filter(|s| !s.trim().is_empty() && v.get("error").is_none()) {
                    return bind_turn(ctx, stdin, turn).await;
                }
                ctx.codex_start = None;
                ctx.heartbeat.rejected(&v);
                ctx.interrupting = false;
                ctx.add("error", "Codex", v["error"]["message"].as_str().unwrap_or("Missing Codex turn ID"), None, None, None);
                // Preserve separate messages received while awaiting this
                // response. The rejected start itself is never re-enqueued.
                if !ctx.queued.is_empty() {
                    ctx.st.queue_lock.lock().await.wait_for_slot(&ctx.thread_id);
                }
                ctx.st.store.set_thread_status(&ctx.thread_id, "idle", None)?;
                let old = std::mem::replace(&mut ctx.status, "idle".into());
                super::report_status(&ctx.st, &ctx.thread_id, &old, "idle", true);
                emit(&ctx.sink, &ctx.thread_id, "status", json!({"status":"idle"}));
            } else if let Some(err) = v.get("error") {
                ctx.add("error", "Codex", err["message"].as_str().unwrap_or("request failed"), None, None, None);
            }
        }
        (Some(m), _) => {
            // If completion beats both ID sources, retain it only until
            // the matching start response. Never interrupt a finished turn.
            if m == "turn/completed" && !has_id && ctx.codex_start.is_some()
                && v["params"]["threadId"].as_str() == ctx.codex_thread.as_deref() {
                if let Some(id) = v["params"]["turn"]["id"].as_str() {
                    if !ctx.retired_turns.contains(id) {
                        ctx.early_completion = Some(v);
                    }
                }
                return Ok(());
            }
            // Ignore stale completions before parsing TurnDone, which would
            // otherwise reset the active turn, status and interruption flag.
            if !super::dispatch::active_completion(ctx.codex_turn.as_deref(), &v) {
                return Ok(());
            }
            let p = &v["params"];
            let foreign = p.get("threadId").is_some_and(|t| t.as_str() != ctx.codex_thread.as_deref());
            let wrong_turn = p.get("turnId").is_some_and(|t| t.as_str() != ctx.codex_turn.as_deref());
            if matches!(m, "turn/started" | "turn/completed") && (foreign || has_id) { return Ok(()); }
            if m == "turn/started" {
                let Some(turn) = p["turn"]["id"].as_str().filter(|s| !s.is_empty()) else { return Ok(()) };
                if ctx.codex_start.is_none() || p["threadId"].as_str() != ctx.codex_thread.as_deref() { return Ok(()); }
                bind_turn(ctx, stdin, turn).await?;
                if ctx.codex_turn.as_deref() != Some(turn) { return Ok(()); }
            }
            if m == "serverRequest/resolved" && !has_id && !foreign && !wrong_turn {
                ctx.retire(Some(&p["requestId"]), p.get("itemId"))?;
            }
            if m == "item/completed" && !has_id && !foreign && !wrong_turn && p["item"]["id"].is_string() {
                ctx.retire(None, Some(&p["item"]["id"]))?;
            }
            if m == "turn/completed" { ctx.retire(None, None)?; }
            if has_id && m.ends_with("/requestApproval")
                && (foreign || wrong_turn || ctx.codex_turn.is_none() || ctx.interrupting) {
                write_line(stdin, &json!({"jsonrpc":"2.0","id":v["id"],"error":{"code":-32602,"message":"Inactive approval turn"}}).to_string()).await?;
                return Ok(());
            }
            if m == "turn/completed" { finish_codex(ctx, &v).await?; }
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
        st.store.require_dispatch_clear(&thread_id)?;
        w.insert(thread_id.clone(), tx.clone());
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
        claude_submitted: false,
        claude_queue: Default::default(),
        claude_completion: None,
        stopping: false,
        raw: vec![],
        approvals: HashMap::new(),
        rpc_next: 0,
        init_id: 0,
        thread_req_id: 0,
        resuming: false,
        codex_thread: thread.session_id.clone(),
        codex_turn: None,
        codex_start: None,
        early_completion: None,
        retired_turns: Default::default(),
        queued: first.into_iter().collect(),
        heartbeat: Default::default(),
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
        let mut answers = Vec::new();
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
                Some(Cmd::PendingAnswers) => {
                    answers = st.store.answer_batch(&thread_id)?;
                    if answers.is_empty() { continue; }
                    super::dispatch::note_text(&answers)
                }
                Some(Cmd::Heartbeat | Cmd::RetryMessages | Cmd::Submit { .. } | Cmd::Answer { .. }) => continue,
            }
        };
        let is_check_in = msg == CLOUD_CHECK_IN;
        ctx.set_status("working", None);
        match cloud_turn(&mut ctx, &launch, &msg, &mut rx).await? {
            CloudTurn::Done => {
                if !answers.is_empty() {
                    ctx.receipt(answers.into_iter().map(|i| i.id).collect());
                }
                detached = false;
                quiet_since = None;
                warned = false;
                if ctx.status == "working" {
                    ctx.set_status("idle", None);
                }
                report_branch(&ctx).await;
            }
            CloudTurn::Busy => {
                if !answers.is_empty() {
                    // Re-read the pending IDs on retry instead of queuing raw text.
                    ctx.set_status("idle", None);
                } else if !is_check_in {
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
    let mut child = plan.spawn_piped().await.with_context(|| format!("could not start {}", plan.program.display()))?;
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
                    terminate(pid);
                    let _ = child.wait().await;
                    ctx.flush_raw();
                    return Ok(CloudTurn::Stopped);
                }
                Some(Cmd::Interrupt) => {
                    ctx.add("system", "Council", "A running cloud task can't be interrupted from Council; open it on chatgpt.com/codex to stop it.", None, None, None);
                }
                Some(Cmd::Heartbeat | Cmd::RetryMessages | Cmd::Submit { .. } | Cmd::PendingAnswers | Cmd::Answer { .. }) => {}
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
