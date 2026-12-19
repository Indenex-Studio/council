//! One long-running CLI process per worker.
//!
//! * Claude: `claude -p --input-format stream-json …`; messages are lines on stdin, approvals are
//!   `control_request`/`control_response`, Interrupt is a `control_request {subtype: interrupt}`.
//! * Codex: `codex app-server --listen stdio://` (JSON-RPC); `thread/start` or `thread/resume`, then
//!   `turn/start` (idle) or `turn/steer` (mid-turn); approvals are server requests we answer.
//!
//! Everything the CLI prints is stored raw (events table) and turned into timeline items and a status.

use super::status;
use super::cloud_delivery;
use crate::mcp::capture;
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
    CloudWake,
    /// `remember`: also allow the same thing for the rest of this thread.
    Answer { item_id: String, allow: bool, remember: bool },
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
    let has_first = first.is_some();
    let (tx, rx) = mpsc::unbounded_channel();
    {
        let mut w = st.workers.lock().await;
        if w.contains_key(&thread_id) {
            bail!("This worker is already running");
        }
        w.insert(thread_id.clone(), tx.clone());
    }
    if let Some(m) = first {
        let _ = tx.send(Cmd::Send(m));
    }
    let old = st.store.thread(&thread_id).map(|t| t.status).unwrap_or_default();
    st.store.set_thread_status(&thread_id, "starting", None)?;
    emit(&sink, &thread_id, "status", json!({"status": "starting"}));
    super::status_changed(&st, &thread_id, &old, "starting");
    tokio::spawn(async move {
        let r = run(st.clone(), sink.clone(), thread_id.clone(), spec, rx, has_first).await;
        st.workers.lock().await.remove(&thread_id);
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

impl Ctx {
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

async fn run(st: Arc<AppState>, sink: Sink, thread_id: String, mut spec: LaunchSpec, mut rx: mpsc::UnboundedReceiver<Cmd>, has_first: bool) -> Result<()> {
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
            approvals: HashMap::new(),
            rpc_next: 0,
            init_id: 0,
            thread_req_id: 0,
            resuming: false,
            codex_thread: None,
            codex_turn: None,
            queued: vec![],
            spec: spec.clone(),
        };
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
            tokio::select! {
                line = lines.next_line() => match line {
                    Ok(Some(l)) => {
                        ctx.raw.push(l.clone());
                        if ctx.raw.len() >= 200 { ctx.flush_raw(); }
                        match account.kind {
                            BackendKind::Claude => {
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
                    Some(Cmd::CloudWake) => {}
                    Some(Cmd::Answer { item_id, allow, remember }) => answer(&mut ctx, &mut stdin, &item_id, allow, remember).await?,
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
pub const CLOUD_CHECK_IN: &str = "Council check-in: if you're still working, carry on. When you're done, summarize your changes, checks, branch and last commit. Do not push on a check-in.";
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
        let t = st.store.thread(&thread_id)?;
        anyhow::ensure!(t.status!="done","Completed cloud worker cannot dispatch work");
        capture::recovery_started(&st.paths.data,&t.project_id,&thread_id)?;
        w.insert(thread_id.clone(), tx.clone());
    }
    tokio::spawn(async move {
        let r = run_cloud(st.clone(), sink.clone(), thread_id.clone(), launch, rx, first).await;
        let _ = cloud_delivery::reconcile(&st,&sink,&thread_id);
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

/// A single capture-only turn. This path never enters the normal dispatch
/// loop, drains the FIFO, reports a branch or rewrites the task outcome.
pub(super) async fn spawn_capture(st: Arc<AppState>, t: Thread, launch: CloudLaunch, ticket: capture::Capture) -> Result<()> {
    let (tx,mut rx) = mpsc::unbounded_channel();
    let sink = st.sink();
    let request = format!("Council capture recovery. Only send the existing workspace snapshot. Do not modify the checkout, commit, push or redo any task.\n{}",
        ticket.prompt(t.base.as_deref().context("Missing cloud base")?)?);
    {
        let mut workers = st.workers.lock().await;
        let live = st.store.thread(&t.id)?;
        anyhow::ensure!(!workers.contains_key(&t.id) && live.status=="done" && live.cloud
            && live.project_id==t.project_id && live.session_id==t.session_id && live.session_id.is_some()
            && live.branch==t.branch && live.base==t.base && live.account_id==t.account_id
            && capture::pending(&st.paths.data,&t.project_id,&t.id)?.is_some_and(|c|c.ticket()==ticket.ticket()),
            "Recovery changed before launch");
        capture::recovery_started(&st.paths.data,&t.project_id,&t.id)?;
        workers.insert(t.id.clone(),tx);
    }
    super::note(&st,&sink,&t.id,"Resuming private capture only. Queued messages will stay queued.");
    emit(&sink,&t.id,"status",json!({"status":"done"}));
    tokio::spawn(async move {
        let mut ctx = cloud_context(st.clone(),sink.clone(),&t,&launch,None);
        let mut delivery = None;
        let result = cloud_turn(&mut ctx,&launch,&request,&mut rx,&ticket,None,&mut delivery).await;
        ctx.flush_raw();
        st.workers.lock().await.remove(&t.id);
        if !matches!(ticket.acknowledged(),Ok(true)) {
            let reason = match result {
                Err(e) => e.to_string(),
                Ok(CloudTurn::Failed(m)) => m,
                _ => "No verified receipt. Use Resume capture to retry.".to_owned(),
            };
            super::note(&st,&sink,&t.id,&format!("Capture remains pending. {reason}"));
        }
        emit(&sink,&t.id,"status",json!({"status":"done"}));
    });
    Ok(())
}

fn cloud_context(st: Arc<AppState>, sink: Sink, thread: &Thread, launch: &CloudLaunch, first: Option<String>) -> Ctx {
    Ctx {
        st, sink, thread_id:thread.id.clone(),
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
        codex_turn: None,
        queued: first.into_iter().collect(),
        spec: crate::backends::LaunchSpec::chat_seat(launch.program.clone(), launch.account.clone(), launch.cwd.clone()),
    }
}

async fn run_cloud(st: Arc<AppState>, sink: Sink, thread_id: String, launch: CloudLaunch, mut rx: mpsc::UnboundedReceiver<Cmd>, first: Option<String>) -> Result<()> {
    let thread = st.store.thread(&thread_id)?;
    let mut ctx = cloud_context(st.clone(),sink.clone(),&thread,&launch,first);
    anyhow::ensure!(thread.cloud && thread.kind == "worker", "invalid cloud source");
    cloud_delivery::reconcile(&st,&sink,&thread_id)?;
    capture::dispatchable(&st.paths.data,&thread)?;
    let mut active = capture::pending(&st.paths.data,&thread.project_id,&thread_id)?;
    let mut prepared = active.as_ref().map(|c|c.prepared()).transpose()?.flatten();
    // Resume's synthesized brief/check-in is redundant for an existing ticket.
    if active.is_some() { ctx.queued.clear(); }
    let mut retries = 0;
    let mut busy = None;
    // Since when the task has answered only "busy" (or nothing): Council can't see inside a running cloud turn.
    let mut quiet_since: Option<std::time::Instant> = None;
    let mut warned = false;
    if active.is_none() && cloud_delivery::next(&st.store,&thread_id)?.is_none()
        && ctx.queued.first().map_or(true,|s|s == CLOUD_CHECK_IN) {
        if let Some(error) = capture::last_failure(&st.paths.data,&thread.project_id,&thread_id)? {
            ctx.queued.clear();
            ctx.set_status("failed",Some(&error));
        } else if ctx.queued.is_empty() {
            ctx.set_status("idle", None);
        }
    }
    loop {
        let (msg,work,mut delivery) = if let Some(previous) = busy.take() {
            previous
        } else if let Some((message,id)) = prepared.take() {
            (message,true,id)
        } else if active.is_some() && ctx.codex_thread.is_some() {
            (format!("Council check-in: {}",capture::RETRY),false,None)
        } else if let Some(item) = cloud_delivery::next(&st.store,&thread_id)? {
            if item.data.as_ref().is_some_and(|d|d["cloud_brief"]==true) {
                bail!("Missing dispatch evidence for the original cloud brief. Delivery is unknown.");
            }
            ctx.queued.retain(|s|s != CLOUD_CHECK_IN);
            (cloud_delivery::message(&st,&thread,&item)?,true,Some(item.id))
        } else if !ctx.queued.is_empty() {
            (ctx.queued.remove(0),true,None)
        } else {
            match rx.recv().await {
                Some(Cmd::CloudWake) => continue,
                Some(Cmd::Send(m)) => {
                    cloud_delivery::enqueue(&st,&sink,&thread_id,"Council",&m,false)?;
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
        ctx.set_status("working", None);
        if active.is_none() {
            if ctx.codex_thread.is_none() { bail!("Missing prepared first dispatch"); }
            active = Some(capture::prepare(&st.paths.data,&thread.project_id,&thread_id,
                false,delivery.as_deref(),&msg)?);
        } else if !work && ctx.codex_thread.is_none() {
            bail!("A pending capture cannot be dispatched as a new cloud task");
        }
        let ticket = active.as_ref().context("missing capture")?;
        let request = format!("{}\n{}",msg,ticket.prompt(thread.base.as_deref().unwrap_or("main"))?);
        if let Some(id) = &delivery {
            cloud_delivery::reserve(&st.store,&sink,id,ticket.ticket())?;
        }
        let turn = match cloud_turn(&mut ctx, &launch, &request, &mut rx, ticket,work.then_some(msg.as_str()),&mut delivery).await {
            Ok(turn) => turn,
            Err(e) if ctx.codex_thread.is_some() && ticket.prepared()?.is_none() =>
                CloudTurn::Failed(format!("Cloud transport failed: {e}")),
            Err(e) => return Err(e),
        };
        if work && matches!(&turn,CloudTurn::Busy) {
            ticket.transition(delivery.as_deref(),None,Some(&msg))?;
        }
        if let Some(id) = &delivery {
            let state = match &turn {
                CloudTurn::Busy => "queued",
                CloudTurn::Done => "delivered",
                _ => "uncertain",
            };
            cloud_delivery::finish(&st.store,&sink,id,ticket.ticket(),state)?;
        }
        if ctx.codex_thread.is_none() && !matches!(&turn, CloudTurn::Stopped | CloudTurn::Busy) {
            bail!("Capture pending. The stream ended without a cloud session ID. Desktop owner recovery required.");
        }
        let acknowledged = ticket.acknowledged()?;
        if !acknowledged && matches!(&turn, CloudTurn::Done | CloudTurn::Dropped | CloudTurn::Failed(_)) {
            if retries >= 3 {
                let original = ticket.task_error()?.unwrap_or_else(||"Original task completed.".into());
                bail!("{original} Private cloud capture remains incomplete after three retries. Resume while the workspace exists.");
            }
            retries += 1;
            let why = match &turn {
                CloudTurn::Dropped => "The live stream from the cloud ended.",
                CloudTurn::Failed(reason) => reason.as_str(),
                _ => "No verified receipt for the complete cloud snapshot.",
            };
            ctx.add("system","Council",&format!("{why} Private capture pending. Retrying ({retries}/3)."),None,None,None);
            cloud_quiet(&ctx, &mut quiet_since, &mut warned, "Waiting for private cloud capture").await;
            if !wait_or_cmd(&mut ctx, &mut rx).await? { break }
            continue;
        }
        let turn = if acknowledged && !matches!(&turn,CloudTurn::Stopped) {
            match ticket.task_error()? {
                Some(reason) => CloudTurn::Failed(reason),
                None => CloudTurn::Done,
            }
        } else { turn };
        match turn {
            CloudTurn::Done => {
                active = None;
                retries = 0;
                quiet_since = None;
                warned = false;
                if cloud_delivery::next(&st.store,&thread_id)?.is_some() { continue; }
                if ctx.status == "working" {
                    ctx.set_status("idle", None);
                }
                report_branch(&ctx).await;
            }
            CloudTurn::Busy => {
                busy = Some((msg,work,delivery));
                cloud_quiet(&ctx, &mut quiet_since, &mut warned, "Still working in the cloud").await;
                if !wait_or_cmd(&mut ctx, &mut rx).await? {
                    break;
                }
            }
            CloudTurn::Dropped => {
                bail!("Cloud stream ended after durable capture. The turn outcome is unknown.");
            }
            CloudTurn::Stopped => break,
            CloudTurn::Failed(m) => {
                ctx.add("error", &ctx.label.clone(), &m, None, None, None);
                ctx.set_status("failed", Some(&m));
                active = None;
                retries = 0;
                quiet_since = None;
                warned = false;
            }
        }
    }
    ctx.flush_raw();
    if capture::pending(&st.paths.data,&thread.project_id,&thread_id)?.is_some() {
        ctx.add("system","Council","Private capture is still pending. Resume before the cloud workspace expires.",None,None,None);
    }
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
async fn wait_or_cmd(ctx: &mut Ctx, rx: &mut mpsc::UnboundedReceiver<Cmd>) -> Result<bool> {
    let sleep = tokio::time::sleep(cloud_retry());
    tokio::pin!(sleep);
    loop {
        tokio::select! {
            _ = &mut sleep => return Ok(true),
            c = rx.recv() => match c {
                Some(Cmd::CloudWake) => {}
                Some(Cmd::Send(m)) => cloud_delivery::enqueue(&ctx.st,&ctx.sink,&ctx.thread_id,"Council",&m,false)?,
                Some(Cmd::Stop) | None => return Ok(false),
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

// Only the provider's complete, standalone rejection is safe to replay.
fn busy_rejection(code: Option<i32>, empty_stdout: bool, complete_stderr: bool, err: &str) -> bool {
    code == Some(1) && empty_stdout && complete_stderr &&
        matches!(err, "Error: remote thread already has an active turn" |
            "Error: remote thread already has an active turn\n" |
            "Error: remote thread already has an active turn\r\n")
}

#[test]
fn only_an_isolated_busy_rejection_permits_replay() {
    let busy = "Error: remote thread already has an active turn\n";
    assert!(busy_rejection(Some(1),true,true,busy));
    for diagnostic in ["stream disconnected","reconnecting","stream ended","warning"] {
        for mixed in [format!("{busy}{diagnostic}"),format!("{diagnostic}\n{busy}")] {
            assert!(!busy_rejection(Some(1),true,true,&mixed));
        }
    }
    for code in [None,Some(0),Some(2)] {
        assert!(!busy_rejection(code,true,true,busy));
    }
    assert!(!busy_rejection(Some(1),false,true,busy));
    assert!(!busy_rejection(Some(1),true,false,busy));
}

async fn cloud_turn(ctx: &mut Ctx, launch: &CloudLaunch, msg: &str, rx: &mut mpsc::UnboundedReceiver<Cmd>,
    ticket: &capture::Capture, work: Option<&str>, delivery: &mut Option<String>) -> Result<CloudTurn> {
    let (env_set, env_remove) = crate::backends::account_env(&launch.account);
    let plan = crate::backends::CommandPlan { program: launch.program.clone(), args: launch.args(ctx.codex_thread.as_deref(), msg).into_iter().map(Into::into).collect(), env_set, env_remove, cwd: launch.cwd.clone(), preamble: None };
    if let Some(text) = work {
        ticket.transition(delivery.as_deref(),Some(text),None)?;
    }
    let mut child = match plan.spawn_piped().await {
        Ok(child) => child,
        Err(e) => {
            // Cloud plans have no stdin preamble, so this error precedes exec.
            if let Some(text) = work { ticket.transition(delivery.as_deref(),None,Some(text))?; }
            return Err(e).with_context(|| format!("could not start {}",plan.program.display()));
        }
    };
    drop(child.stdin.take()); // the message is an argument; closing stdin starts the turn
    let pid = child.id();
    let stdout = child.stdout.take().expect("piped");
    let mut stderr = child.stderr.take().expect("piped");
    let err_buf = Arc::new(StdMutex::new(String::new()));
    let eb = err_buf.clone();
    let err_reader = tokio::spawn(async move {
        let mut buf = [0u8; 4096];
        let mut complete = true;
        while let Ok(n) = stderr.read(&mut buf).await {
            if n == 0 {
                return complete;
            }
            let mut s = eb.lock().unwrap_or_else(|p| p.into_inner());
            s.push_str(&String::from_utf8_lossy(&buf[..n]));
            if s.len() > 32_000 {
                complete = false;
                let mut cut = s.len() - 16_000;
                while !s.is_char_boundary(cut) { cut += 1; }
                s.drain(..cut);
            }
        }
        false
    });
    let mut lines = BufReader::new(stdout).lines();
    let mut done = false;
    let mut saw_output = false;
    let mut failed: Option<String> = None;
    loop {
        tokio::select! {
            line = lines.next_line() => match line {
                Ok(Some(l)) => {
                    saw_output = true;
                    if capture::marked(&l) {
                        if ctx.codex_thread.is_none() { continue; }
                        let capture = ticket.clone();
                        let received = tokio::task::spawn_blocking(move || capture.event(&l)).await;
                        match received {
                            Ok(Ok(Some(note))) => { ctx.add("system","Council",&note,None,None,None); }
                            Ok(Ok(None)) => {}
                            _ => { ctx.add("system","Council","Invalid or incomplete private capture output.",None,None,None); }
                        }
                        continue;
                    }
                    ctx.raw.push(l.clone());
                    for e in codex::parse_exec_line(&l) {
                        match &e {
                            BackendEvent::Started { session_id, .. } if !session_id.is_empty() => {
                                if ctx.codex_thread.as_deref() != Some(session_id.as_str()) {
                                    let thread = ctx.st.store.thread(&ctx.thread_id)?;
                                    if ctx.codex_thread.is_some() ||
                                        crate::mcp::review::bind_session(&ctx.st.paths.data,&thread,session_id).is_err() {
                                        terminate(pid);
                                        let _ = child.wait().await;
                                        bail!("Cloud session changed. Capture remains protected.");
                                    }
                                    ctx.st.store.set_thread_session(&ctx.thread_id, Some(session_id))?;
                                    ctx.codex_thread = Some(session_id.clone());
                                }
                            }
                            BackendEvent::TurnDone { ok, message, .. } => {
                                if *ok {
                                    if work.is_some() { ticket.record_task(None)?; }
                                    done = true;
                                } else {
                                    let reason = message.clone().unwrap_or_else(|| "The cloud task failed".into());
                                    if work.is_some() { ticket.record_task(Some(&reason))?; }
                                    failed = Some(reason);
                                }
                                // A terminal task error still proves the message was delivered.
                                if let Some(id) = delivery.take() {
                                    cloud_delivery::finish(&ctx.st.store,&ctx.sink,&id,ticket.ticket(),"delivered")?;
                                }
                            }
                            _ => {}
                        }
                        if ctx.status!="done" && !matches!(e, BackendEvent::TurnDone { .. }) {
                            ctx.apply(e);
                        }
                    }
                }
                Ok(None) => break,
                Err(_) => {
                    saw_output = true; // unreadable stdout cannot prove rejection
                    break;
                }
            },
            c = rx.recv() => match c {
                Some(Cmd::CloudWake) => {}
                Some(Cmd::Send(m)) => cloud_delivery::enqueue(&ctx.st,&ctx.sink,&ctx.thread_id,"Council",&m,false)?,
                Some(Cmd::Stop) | None => {
                    terminate(pid);
                    let _ = child.wait().await;
                    ctx.flush_raw();
                    return Ok(CloudTurn::Stopped);
                }
                Some(Cmd::Interrupt) => {
                    ctx.add("system", "Council", "A running cloud task can't be interrupted from Council; open it on chatgpt.com/codex to stop it.", None, None, None);
                }
                Some(Cmd::Answer { .. }) => {}
            }
        }
    }
    let exit = child.wait().await?;
    // All of stderr, not just what arrived before the exit.
    let complete_stderr = matches!(tokio::time::timeout(std::time::Duration::from_secs(2), err_reader).await,
        Ok(Ok(true)));
    ctx.flush_raw();
    let err = err_buf.lock().unwrap_or_else(|p| p.into_inner()).clone();
    if done && exit.success() && failed.is_none() {
        return Ok(CloudTurn::Done);
    }
    if let Some(m) = failed {
        return Ok(CloudTurn::Failed(m));
    }
    let lower = err.to_lowercase();
    if busy_rejection(exit.code(),!saw_output,complete_stderr,&err) {
        return Ok(CloudTurn::Busy);
    }
    if lower.contains("stream ended") || lower.contains("stream disconnected") || lower.contains("reconnect") {
        return Ok(CloudTurn::Dropped);
    }
    let tail: String = err.lines().filter(|l| !l.trim().is_empty() && !l.contains("Reading additional input")).last().unwrap_or("The cloud task ended without an answer").chars().take(500).collect();
    Ok(CloudTurn::Failed(tail))
}
