//! Running chat seats: Ask (each model sees only its own thread) and group chat (each turn gets the
//! shared transcript). Every reply is one CLI process; Stop kills it.

use crate::backends::{turn, turn::TurnStatus, Account, BackendEvent, BackendKind, InputMode, LaunchSpec};
use crate::groupchat;
use crate::orchestration::events;
use crate::paths;
use crate::setup;
use crate::state::AppState;
use crate::store::{Message, NewMessage, Seat};
use anyhow::{bail, Context, Result};
use serde::Serialize;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

const TURN_TIMEOUT: Duration = Duration::from_secs(15 * 60);
pub const MAX_PROMPT_CHARS: usize = 200_000;

/// Streamed to the UI while a reply runs.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ChatEvent {
    Delta { chat_id: String, message_id: String, text: String },
    Activity { chat_id: String, message_id: String, text: String },
    Finished { chat_id: String, message_id: String },
    Changed { chat_id: String },
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct GroupState {
    pub chat_id: String,
    pub running: bool,
    pub round: u32,
    pub rounds: u32,
    pub speaker: Option<String>,
    pub error: Option<String>,
    pub trimmed: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct AccountLimit {
    pub account_id: String,
    pub limited: bool,
    pub resets_at: Option<i64>,
    /// How much of the account's tightest usage window is used (0–100), as the CLI last reported it.
    #[serde(default)]
    pub used_pct: Option<f64>,
    /// When that window resets (unix seconds), and when Council last heard (unix ms).
    #[serde(default)]
    pub usage_resets_at: Option<i64>,
    #[serde(default)]
    pub checked_at: Option<i64>,
    /// When Council learned of the limit (unix ms).
    #[serde(default)]
    pub limited_at: Option<i64>,
}

impl AccountLimit {
    /// Whether the limit still holds at `now` (unix ms). A dated one ends at its reset. An undated
    /// one, or one that was hit after the reset it names, ends after an hour. Nothing runs on a held
    /// account, so the newer reading that would clear it may never come.
    fn holds(&self, now: i64) -> bool {
        let Some(at) = self.limited_at.filter(|_| self.limited) else { return self.limited };
        match self.resets_at.map(|r| r.saturating_mul(1000)).filter(|r| *r > at) {
            Some(reset) => now < reset,
            None => now < at + crate::orchestration::UNDATED_HOLD_MS,
        }
    }
}

/// Where events go: the Tauri window in the app, a collector in tests.
pub type Sink = Arc<dyn Fn(&str, serde_json::Value) + Send + Sync>;

pub fn tauri_sink(app: tauri::AppHandle) -> Sink {
    use tauri::Emitter;
    Arc::new(move |name, payload| {
        crate::remote::publish(name, &payload);
        let _ = app.emit(name, payload);
    })
}

/// Send an event to the window (and paired devices) by name.
pub fn emit_raw(st: &crate::state::AppState, name: &str, payload: serde_json::Value) {
    (st.sink())(name, payload);
}

fn send<T: Serialize>(sink: &Sink, name: &str, payload: T) {
    if let Ok(v) = serde_json::to_value(payload) {
        sink(name, v);
    }
}

fn emit(app: &Sink, e: ChatEvent) {
    send(app, "chat-event", e);
}

fn status_str(s: TurnStatus) -> &'static str {
    match s {
        TurnStatus::Done => "done",
        TurnStatus::Failed => "failed",
        TurnStatus::Stopped => "stopped",
        TurnStatus::UsageLimit => "usage_limit",
        TurnStatus::NotSignedIn => "not_signed_in",
        TurnStatus::TimedOut => "timed_out",
    }
}

pub fn validate_prompt(p: &str) -> Result<()> {
    if p.trim().is_empty() {
        bail!("Type a message first");
    }
    if p.chars().count() > MAX_PROMPT_CHARS {
        bail!("Message is too long (over {MAX_PROMPT_CHARS} characters)");
    }
    Ok(())
}

/// Turn off only the Codex features this Codex knows (unknown names are an error). Cached per program.
async fn codex_disable_list(st: &AppState, program: &std::path::Path) -> Vec<String> {
    if let Some((p, list)) = st.codex_features.lock().await.as_ref() {
        if p == program {
            return list.clone();
        }
    }
    let out = tokio::process::Command::new(program).args(["features", "list"]).stdin(std::process::Stdio::null()).output().await;
    let known: Vec<String> = match out {
        Ok(o) if o.status.success() => crate::backends::codex::parse_feature_names(&String::from_utf8_lossy(&o.stdout)),
        _ => vec![],
    };
    let list: Vec<String> = crate::backends::codex::CHAT_SEAT_DISABLED_FEATURES.iter().filter(|f| known.iter().any(|k| k == *f)).map(|f| f.to_string()).collect();
    *st.codex_features.lock().await = Some((program.to_path_buf(), list.clone()));
    list
}

/// Launch spec for a chat seat: no tools, its own empty folder, the user's model choice.
pub async fn seat_spec(st: &AppState, account: &Account, cwd: std::path::PathBuf) -> Result<LaunchSpec> {
    scoped_seat_spec(st, account, cwd, None, None).await
}

async fn scoped_seat_spec(st: &AppState, account: &Account, cwd: std::path::PathBuf, project: Option<&str>, seat: Option<&str>) -> Result<LaunchSpec> {
    let s = st.settings();
    let program = setup::find_cli(account.kind, &s, &st.paths.home)?;
    let mut spec = LaunchSpec::chat_seat(program.clone(), account.clone(), cwd);
    spec.input = InputMode::OneShot;
    let choice = crate::orchestration::launch(&st.store, &s, &account, project, seat, None, None)?;
    spec.model = choice.model;
    spec.effort = choice.effort;
    spec.route_reason = Some(choice.reason);
    if account.kind == BackendKind::Codex {
        spec.disable_features = codex_disable_list(st, &program).await;
    }
    Ok(spec)
}

fn seat_dir(st: &AppState, seat_id: &str) -> Result<std::path::PathBuf> {
    // Stable per seat: Claude finds a session to resume by its working folder.
    let d = st.paths.data.join("seats").join(seat_id);
    paths::private_dir(&d)?;
    Ok(d)
}

enum Mode {
    /// Continue the seat's own session.
    Ask,
    /// Fresh, unsaved session; the prompt carries the whole transcript.
    Fresh,
}

/// Run one reply for one seat into an existing "running" message. Returns the final status.
async fn run_reply(st: Arc<AppState>, app: Sink, seat: Seat, message_id: String, prompt: crate::backends::Prompt, mode: Mode, cancel: CancellationToken) -> TurnStatus {
    let chat_id = seat.chat_id.clone();
    let result: Result<turn::TurnOutcome> = async {
        let account = st.store.account(&seat.account_id).context("This seat's account was removed in Settings")?;
        if st.gate.is_closed(&account.id) {
            emit(&app, ChatEvent::Activity { chat_id: chat_id.clone(), message_id: message_id.clone(), text: format!("Waiting for the sign-in to {}", account.name) });
        }
        // Stopped while it waits: no program is started.
        let _use = tokio::select! {
            u = st.gate.enter(&account.id) => u,
            _ = cancel.cancelled() => return Ok(turn::TurnOutcome::stopped()),
        };
        let chat = st.store.chat(&chat_id)?;
        let mut spec = scoped_seat_spec(&st, &account, seat_dir(&st, &seat.id)?, chat.project_id.as_deref(), Some(&seat.id)).await?;
        if st.settings().chunked_replies {
            spec.system_append = Some(CHUNKED_REPLIES.to_string());
        }
        // In a project group chat, seats read the project's repo (read-only).
        if let Some(repo) = project_repo(&st, &chat_id) {
            spec.cwd = repo;
            spec.read_repo = true;
        }
        let mut new_claude_session = None;
        match mode {
            Mode::Ask => match (&seat.session_id, account.kind) {
                (Some(id), _) => spec.resume = Some(id.clone()),
                (None, BackendKind::Claude) => {
                    let id = uuid::Uuid::new_v4().to_string();
                    spec.new_session_id = Some(id.clone());
                    new_claude_session = Some(id);
                }
                (None, BackendKind::Codex) => {}
            },
            Mode::Fresh => spec.ephemeral = true,
        }
        let generation = events::begin_spec(&st.store, &seat.id, chat.project_id.as_deref(), None, &spec)?;
        let mut observation_error = None;
        let mut raw = Vec::new();
        let (app2, chat2, msg2) = (app.clone(), chat_id.clone(), message_id.clone());
        let out = turn::run_prompt(&spec, &prompt, cancel, TURN_TIMEOUT, |line, events| {
            if let Ok(v) = serde_json::from_str(line) {
                if let Err(e) = events::observe(&st.store, &seat.id, generation, &v) {
                    observation_error = Some(e);
                }
            }
            raw.push(line.to_string());
            for e in events {
                match e {
                    BackendEvent::TextDelta { text } => emit(&app2, ChatEvent::Delta { chat_id: chat2.clone(), message_id: msg2.clone(), text: text.clone() }),
                    BackendEvent::ToolCall { title, .. } => emit(&app2, ChatEvent::Activity { chat_id: chat2.clone(), message_id: msg2.clone(), text: title.clone() }),
                    _ => {}
                }
            }
        })
        .await?;
        let _ = st.store.add_events("seat", &seat.id, &raw);
        if let Some(e) = observation_error { return Err(e); }
        // Keep the session only once a turn really happened, so a failed first turn never leaves a
        // session id that can't be resumed.
        if matches!(mode, Mode::Ask) && out.status == TurnStatus::Done {
            let sid = new_claude_session.or(out.session_id.clone());
            if sid.is_some() && seat.session_id.is_none() {
                st.store.set_seat_session(&seat.id, sid.as_deref())?;
            }
        }
        let limited = out.status == TurnStatus::UsageLimit;
        if limited {
            set_limit(&st, &app, &account.id, true, out.resets_at);
        }
        if let Some(p) = out.used_pct {
            set_usage(&st, &app, &account.id, p, out.usage_resets_at);
        }
        Ok(out)
    }
    .await;

    let status = match result {
        Ok(out) => {
            let status = status_str(out.status);
            let _ = st.store.finish_message(&message_id, &out.text, status, Some(out.elapsed_ms as i64), out.message.as_deref());
            out.status
        }
        Err(e) => {
            let _ = st.store.finish_message(&message_id, "", "failed", None, Some(&format!("{e:#}")));
            TurnStatus::Failed
        }
    };
    st.replies.lock().await.remove(&message_id);
    // Ask chats: index the exchange once the other seats have had time to finish too.
    if let Ok(c) = st.store.chat(&chat_id) {
        if c.kind == "ask" {
            crate::parking::trigger(&st, c.project_id.as_deref(), "chat", &chat_id, std::time::Duration::from_secs(30));
        }
    }
    emit(&app, ChatEvent::Finished { chat_id, message_id });
    status
}

pub(crate) fn set_limit(st: &AppState, app: &Sink, account_id: &str, limited: bool, resets_at: Option<i64>) {
    let mut l = st.limits.lock().unwrap_or_else(|p| p.into_inner());
    let prev = l.get(account_id).cloned();
    // A second window must never shorten an existing hold.
    let resets_at = match prev.as_ref().filter(|p| limited && p.limited) {
        Some(p) => p.resets_at.max(resets_at.filter(|r| *r > 0)),
        None => resets_at.filter(|r| *r > 0),
    };
    let changed = prev.as_ref().map(|x| (x.limited, x.resets_at)) != Some((limited, resets_at));
    let info = AccountLimit { account_id: account_id.to_string(), limited, resets_at, used_pct: prev.as_ref().and_then(|p| p.used_pct), usage_resets_at: prev.as_ref().and_then(|p| p.usage_resets_at), checked_at: prev.and_then(|p| p.checked_at), limited_at: limited.then(crate::store::now_ms) };
    l.insert(account_id.to_string(), info.clone());
    if changed {
        send(app, "account-limit", info);
    }
}

/// The CLI said how much of the account's usage is gone (Claude Code's rate-limit events while it
/// works; Codex's `account/rateLimits`).
pub(crate) fn set_usage(st: &AppState, app: &Sink, account_id: &str, used_pct: f64, resets_at: Option<i64>) {
    if !(0.0..=100.0).contains(&used_pct) { return; }
    let now = crate::store::now_ms();
    let renewed = used_pct < 100.0 && resets_at.is_some_and(|r| r > now / 1000);
    let mut l = st.limits.lock().unwrap_or_else(|p| p.into_inner());
    let e = l.entry(account_id.to_string()).or_insert_with(|| AccountLimit { account_id: account_id.to_string(), limited: false, resets_at: None, used_pct: None, usage_resets_at: None, checked_at: None, limited_at: None });
    // A clock tick, token sample or undated balance cannot establish recovery.
    if renewed && e.limited && e.resets_at.is_some_and(|r| r > 0 && r <= now / 1000)
        && matches!(crate::orchestration::has_exhausted_window(&st.store, account_id), Ok(false)) {
        e.limited = false;
        e.resets_at = None;
        e.limited_at = None;
    }
    e.used_pct = Some(used_pct);
    e.usage_resets_at = resets_at;
    e.checked_at = Some(crate::store::now_ms());
    send(app, "account-limit", e.clone());
}

/// Ask each Codex account how much of its usage is gone (a short `codex app-server` call with that
/// account's sign-in; no model turn, no usage spent).
pub async fn refresh_codex_usage(st: &Arc<AppState>) {
    let Ok(accounts) = st.store.accounts() else { return };
    let s = st.settings();
    let Ok(program) = crate::setup::find_cli(crate::backends::BackendKind::Codex, &s, &st.paths.home) else { return };
    for a in accounts.into_iter().filter(|a| a.kind == crate::backends::BackendKind::Codex) {
        if let Ok(Some((pct, resets))) = codex_usage(&program, &a, Some(&st.store)).await {
            set_usage(st, &st.sink(), &a.id, pct, resets);
        }
    }
}

async fn codex_usage(program: &std::path::Path, account: &crate::backends::Account, store: Option<&crate::store::Store>) -> Result<Option<(f64, Option<i64>)>> {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
    let (env_set, env_remove) = crate::backends::account_env(account);
    let mut c = tokio::process::Command::new(program);
    c.args(["app-server", "--listen", "stdio://"]).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null()).kill_on_drop(true);
    for k in &env_remove {
        c.env_remove(k);
    }
    for (k, v) in &env_set {
        c.env(k, v);
    }
    let mut child = c.spawn()?;
    let mut stdin = child.stdin.take().context("no stdin")?;
    let mut lines = tokio::io::BufReader::new(child.stdout.take().context("no stdout")?).lines();
    let msgs = [
        crate::backends::codex::rpc_request(1, "initialize", crate::backends::codex::initialize_params()),
        crate::backends::codex::rpc_notification("initialized", serde_json::json!({})),
        crate::backends::codex::rpc_request(2, "account/rateLimits/read", serde_json::Value::Null),
        crate::backends::codex::rpc_request(3, "model/list", serde_json::json!({"limit":100})),
    ];
    for m in msgs {
        stdin.write_all(format!("{m}\n").as_bytes()).await?;
    }
    stdin.flush().await?;
    let mut limits = None;
    let read = async {
        let mut listed = false;
        let mut models = Vec::new();
        let mut list_id = 3u64;
        let mut received = false;
        while let Some(l) = lines.next_line().await? {
            let v: serde_json::Value = serde_json::from_str(&l).unwrap_or_default();
            if !listed && v["id"] == list_id {
                listed = true;
                if let Some(page) = v["result"]["data"].as_array() {
                    models.extend(page.iter().cloned());
                    if let Some(cursor) = v["result"]["nextCursor"].as_str().filter(|s| !s.is_empty()) {
                        if list_id < 22 {
                            list_id += 1;
                            let request = crate::backends::codex::rpc_request(list_id, "model/list", serde_json::json!({"limit":100,"cursor":cursor}));
                            stdin.write_all(format!("{request}\n").as_bytes()).await?;
                            listed = false;
                        }
                    } else if let Some(store) = store {
                        let _ = events::catalog(store, &account.id, &serde_json::json!({"data":models}));
                    }
                }
            }
            if v["id"] == 2 {
                received = true;
                let r = &v["result"]["rateLimits"];
                if let Some(store) = store {
                    let _ = events::limits(store, &account.id, r);
                }
                let windows: Vec<_> = [&r["primary"], &r["secondary"]].into_iter().filter(|w| !w.is_null()).collect();
                // A partial or invalid window cannot certify that the account recovered.
                let complete = r["spendControlReached"] != true && windows.iter().all(|w| w["usedPercent"].as_f64().is_some_and(|n| (0.0..=100.0).contains(&n))
                    && w["resetsAt"].as_i64().is_some_and(|t| t > 0)
                    && matches!(w["windowDurationMins"].as_i64(), Some(300 | 10080)));
                let windows: Vec<_> = windows.into_iter().filter(|w| w["usedPercent"].is_number()).collect();
                let top = windows.into_iter().max_by(|a, b| a["usedPercent"].as_f64().partial_cmp(&b["usedPercent"].as_f64()).unwrap_or(std::cmp::Ordering::Equal));
                limits = top.map(|w| (w["usedPercent"].as_f64().unwrap_or(0.0), w["resetsAt"].as_i64().filter(|_| complete)));
            }
            if listed && received { break; }
        }
        Ok::<(), anyhow::Error>(())
    };
    let _ = tokio::time::timeout(std::time::Duration::from_secs(30), read).await;
    let _ = child.kill().await;
    Ok(limits)
}

/// The account can't take new work: it hit a usage limit (this run of Council), or its latest
/// recorded balance has an exhausted window that hasn't reset yet, which survives a restart
/// (see orchestration::exhausted_window).
pub(crate) fn exhausted(st: &AppState, account_id: &str) -> bool {
    limits(st).iter().any(|l| l.account_id == account_id && l.limited)
        || crate::orchestration::exhausted_window(&st.store, account_id)
}

/// [`exhausted`], or with so little left that new work would likely be cut off.
pub(crate) fn nearly_out(st: &AppState, account_id: &str) -> bool {
    exhausted(st, account_id) || crate::orchestration::nearly_exhausted(&st.store, account_id)
}

/// When an account that is out of usage has some again (unix ms), as far as its CLI said. `left` is
/// the percentage a window needs to count as more than used up. None when no date is known.
pub(crate) fn usage_back(st: &AppState, account_id: &str, left: f64) -> Option<i64> {
    let limit = limits(st).into_iter().find(|l| l.account_id == account_id && l.limited).and_then(|l| l.resets_at).map(|r| r.saturating_mul(1000));
    let window = crate::orchestration::window_back(&st.store, account_id, left);
    limit.max(window).filter(|at| *at > crate::store::now_ms())
}

/// What each account's CLI last said about its usage. A limit that is over is dropped here, and the
/// window is told.
pub fn limits(st: &AppState) -> Vec<AccountLimit> {
    let now = crate::store::now_ms();
    let (all, over) = {
        let mut l = st.limits.lock().unwrap_or_else(|p| p.into_inner());
        let mut over = vec![];
        for e in l.values_mut().filter(|e| e.limited && !e.holds(now)) {
            e.limited = false;
            e.resets_at = None;
            e.limited_at = None;
            over.push(e.clone());
        }
        (l.values().cloned().collect(), over)
    };
    for info in over {
        send(&st.sink(), "account-limit", info);
    }
    all
}

// ---- Ask ------------------------------------------------------------------------------------------

#[derive(Debug, Serialize)]
pub struct AskSent {
    pub chat_id: String,
}

pub(crate) fn title_from(prompt: &str) -> String {
    let one = prompt.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut t: String = one.chars().take(60).collect();
    if one.chars().count() > 60 {
        t.push('…');
    }
    t
}

pub async fn ask_send(st: Arc<AppState>, app: Sink, chat_id: Option<String>, prompt: String, account_ids: Vec<String>) -> Result<AskSent> {
    ask_send_with(st, app, chat_id, prompt, account_ids, &[], None).await
}

pub async fn ask_send_with(st: Arc<AppState>, app: Sink, chat_id: Option<String>, prompt: String, account_ids: Vec<String>, images: &[String], send_id: Option<&str>) -> Result<AskSent> {
    let input = crate::visuals::chat_prompt(&st.paths.data, &prompt, images)?;
    if account_ids.is_empty() {
        bail!("Pick at least one seat");
    }
    let attempt = crate::outgoing::Attempt::begin(send_id)?;
    // No cancellation point between commit and registering every reply.
    let mut running = st.replies.lock().await;
    let (chat_id, replies) = st.store.reserve_ask_exchange(&attempt, chat_id.as_deref(), &title_from(input.body()),
        &account_ids, &st.settings().user_name, &prompt, images)?;
    for (seat, id) in replies {
        let cancel = CancellationToken::new();
        running.insert(id.clone(), cancel.clone());
        tokio::spawn(run_reply(st.clone(), app.clone(), seat, id, input.clone(), Mode::Ask, cancel));
    }
    drop(running);
    emit(&app, ChatEvent::Changed { chat_id: chat_id.clone() });
    Ok(AskSent { chat_id })
}

async fn start_reply(st: Arc<AppState>, app: Sink, seat: Seat, message_id: String, prompt: crate::backends::Prompt, mode: Mode, cancel: CancellationToken) {
    st.replies.lock().await.insert(message_id.clone(), cancel.clone());
    tokio::spawn(run_reply(st, app, seat, message_id, prompt, mode, cancel));
}

pub async fn stop_reply(st: &AppState, message_id: &str) -> Result<()> {
    match st.replies.lock().await.get(message_id) {
        Some(c) => {
            c.cancel();
            Ok(())
        }
        None => bail!("That reply isn't running"),
    }
}

/// Run the same prompt again for one Ask reply.
pub async fn retry_reply(st: Arc<AppState>, app: Sink, message_id: String) -> Result<()> {
    let m = st.store.message(&message_id)?;
    let chat = st.store.chat(&m.chat_id)?;
    if chat.kind != "ask" || m.speaker != "seat" {
        bail!("Only Ask replies can be retried");
    }
    let mut running = st.replies.lock().await;
    if running.contains_key(&message_id) { bail!("That reply is still running"); }
    let seat = st.store.seat(m.seat_id.as_deref().context("reply has no seat")?)?;
    if seat.chat_id != chat.id || seat.role != "ask" { bail!("Ask recipient changed"); }
    let (prompt, newer) = st.store.ask_prompt(&m)?;
    let prompt = crate::visuals::chat_prompt(&st.paths.data, &prompt.text, &prompt.images)?;
    st.store.restart_message(&message_id)?;
    let cancel = CancellationToken::new();
    running.insert(message_id.clone(), cancel.clone());
    let mode = if newer { Mode::Fresh } else { Mode::Ask };
    tokio::spawn(run_reply(st.clone(), app.clone(), seat, message_id, prompt, mode, cancel));
    drop(running);
    emit(&app, ChatEvent::Changed { chat_id: chat.id });
    Ok(())
}

// ---- Group chat -----------------------------------------------------------------------------------

/// Turn an Ask chat into a group chat. Its prompts and answers carry over as the shared timeline.
/// Each participant gets a fresh seat: from now on the transcript is its only context.
pub async fn group_start(st: Arc<AppState>, app: Sink, chat_id: String) -> Result<()> {
    let chat = st.store.chat(&chat_id)?;
    if chat.kind == "group" {
        return Ok(());
    }
    if chat.kind != "ask" {
        bail!("Only Ask chats can become group chats");
    }
    if st.store.messages(&chat_id)?.iter().any(|m| m.status == "running") {
        bail!("Wait for the answers to finish (or stop them) first");
    }
    let ask_seats: Vec<Seat> = st.store.seats(&chat_id)?.into_iter().filter(|s| s.role == "ask").collect();
    if ask_seats.len() < 2 {
        bail!("A group chat needs at least two seats");
    }
    for s in &ask_seats {
        st.store.add_seat(&chat_id, &s.account_id, &s.backend, &s.label, "group")?;
    }
    st.store.set_chat_kind(&chat_id, "group")?;
    st.store.add_message(NewMessage { chat_id: &chat_id, seat_id: None, speaker: "system", label: "", text: "Group chat started. Everyone now sees the whole conversation.", status: "done", exchange: 0 })?;
    emit(&app, ChatEvent::Changed { chat_id });
    Ok(())
}

pub async fn group_post(st: Arc<AppState>, app: Sink, chat_id: String, text: String) -> Result<()> {
    group_post_with(st, app, chat_id, text, &[], None).await
}

pub async fn group_post_with(st: Arc<AppState>, app: Sink, chat_id: String, text: String, images: &[String], send_id: Option<&str>) -> Result<()> {
    groupchat::check_post(&st.paths.data, images)?;
    crate::visuals::chat_prompt(&st.paths.data, &text, images)?;
    let chat = st.store.chat(&chat_id)?;
    if chat.kind != "group" {
        bail!("Not a group chat");
    }
    let user_name = st.settings().user_name;
    let attempt = crate::outgoing::Attempt::begin(send_id)?;
    st.store.post_group_once(&attempt, &chat, &user_name, &text, images)?;
    emit(&app, ChatEvent::Changed { chat_id });
    Ok(())
}

fn emit_group(app: &Sink, g: &GroupState) {
    send(app, "group-state", g.clone());
}

/// Each participant replies once per round, in seat order, for `rounds` rounds (clamped 1..=5), then
/// waits for the user. Stops at the first error. `only` (a seat id) has just that participant reply.
pub async fn group_run(st: Arc<AppState>, app: Sink, chat_id: String, rounds: u32, only: Option<String>) -> Result<()> {
    let chat = st.store.chat(&chat_id)?;
    if chat.kind != "group" {
        bail!("Not a group chat");
    }
    let rounds = groupchat::clamp_rounds(rounds);
    let all: Vec<Seat> = st.store.seats(&chat_id)?.into_iter().filter(|s| s.role == "group").collect();
    let seats: Vec<Seat> = match &only {
        Some(id) => {
            let one: Vec<Seat> = all.iter().filter(|s| &s.id == id).cloned().collect();
            if one.is_empty() {
                bail!("That model isn't in this chat");
            }
            one
        }
        None => all.clone(),
    };
    let ctx = chat.project_id.as_deref().map(|p| project_context(&st, p)).unwrap_or_default();
    let cancel = {
        let mut engines = st.engines.lock().await;
        if engines.contains_key(&chat_id) {
            bail!("A round is already running");
        }
        let c = CancellationToken::new();
        engines.insert(chat_id.clone(), c.clone());
        c
    };
    tokio::spawn(async move {
        let mut g = GroupState { chat_id: chat_id.clone(), running: true, rounds, ..Default::default() };
        let start_round = st.store.messages(&chat_id).map(|ms| ms.iter().map(|m| m.exchange).max().unwrap_or(0)).unwrap_or(0);
        'outer: for r in 1..=rounds {
            g.round = r;
            for seat in &seats {
                if cancel.is_cancelled() {
                    break 'outer;
                }
                let others: Vec<String> = all.iter().filter(|s| s.id != seat.id).map(|s| s.label.clone()).collect();
                let lines = match st.store.messages(&chat_id) {
                    Ok(ms) => groupchat::transcript_lines(&ms),
                    Err(e) => {
                        g.error = Some(e.to_string());
                        break 'outer;
                    }
                };
                let (prompt, trimmed, ids) = match groupchat::turn_prompt(&st.paths.data, &seat.label, &others, &lines) {
                    Ok(turn) => turn,
                    Err(e) => { g.error = Some(e.to_string()); break 'outer; }
                };
                let images = match crate::visuals::attachment_paths(&st.paths.data, &ids) {
                    Ok(images) => images,
                    Err(e) => { g.error = Some(e.to_string()); break 'outer; }
                };
                let prompt = crate::backends::Prompt { text: format!("{ctx}{prompt}"), images };
                g.trimmed = trimmed;
                g.speaker = Some(seat.label.clone());
                emit_group(&app, &g);
                let m = match st.store.add_message(NewMessage { chat_id: &chat_id, seat_id: Some(&seat.id), speaker: "seat", label: &seat.label, text: "", status: "running", exchange: start_round + r as i64 }) {
                    Ok(m) => m,
                    Err(e) => {
                        g.error = Some(e.to_string());
                        break 'outer;
                    }
                };
                emit(&app, ChatEvent::Changed { chat_id: chat_id.clone() });
                let turn_cancel = cancel.child_token();
                st.replies.lock().await.insert(m.id.clone(), turn_cancel.clone());
                let status = run_reply(st.clone(), app.clone(), seat.clone(), m.id.clone(), prompt, Mode::Fresh, turn_cancel).await;
                match status {
                    TurnStatus::Done => {}
                    TurnStatus::Stopped => break 'outer,
                    other => {
                        let why = st.store.message(&m.id).ok().and_then(|m| m.error).unwrap_or_default();
                        g.error = Some(format!("{} couldn't reply ({}). {why}", seat.label, status_str(other).replace('_', " ")));
                        break 'outer;
                    }
                }
            }
        }
        st.engines.lock().await.remove(&chat_id);
        g.running = false;
        g.speaker = None;
        emit_group(&app, &g);
        let pid = st.store.chat(&chat_id).ok().and_then(|c| c.project_id);
        crate::parking::trigger(&st, pid.as_deref(), "chat", &chat_id, std::time::Duration::from_secs(5));
    });
    Ok(())
}

/// The repo folder of the project a group chat belongs to, when it has one on disk.
fn project_repo(st: &AppState, chat_id: &str) -> Option<std::path::PathBuf> {
    let chat = st.store.chat(chat_id).ok()?;
    if chat.kind != "group" {
        return None;
    }
    let p = st.store.project(chat.project_id.as_deref()?).ok()?;
    let d = std::path::PathBuf::from(p.repo_path?);
    d.is_dir().then_some(d)
}

/// What a group chat inside a project knows: the project's instructions and its shared text files.
/// (Chat seats have no tools, so the files go into the prompt, up to ~40,000 characters.)
/// How replies should be laid out when "short, skimmable replies" is on (Settings → General).
pub const CHUNKED_REPLIES: &str = "Reply format: the reader skims and loses track in walls of text. Start with the answer or the bottom line in one or two sentences. Then, if more is needed, use short sections with a bold lead-in or a small heading, bullets for lists and steps, at most 2–3 sentences per paragraph, and bold the key terms. Put optional detail last. Never pad.";

pub fn project_context(st: &AppState, project_id: &str) -> String {
    let Ok(p) = st.store.project(project_id) else { return String::new() };
    let mut out = format!("This discussion is about the project \"{}\".\n", p.name);
    if let Some(r) = p.repo_path.as_deref().filter(|r| std::path::Path::new(r).is_dir()) {
        out.push_str(&format!("You're running in the project's repository ({r}, branch as checked out). You can read and search its files, but not change them or run anything that does. Look things up there rather than guessing.\n"));
    } else {
        out.push_str("This project has no repository folder set in Council, so you can't see its code. If the user asks you to look at the code, say exactly that: they can set the repository folder in the project's settings.\n");
    }
    if !p.instructions.trim().is_empty() {
        out.push_str(&format!("\nProject instructions:\n{}\n", p.instructions.trim()));
    }
    let dir = crate::projects::files::dir(&st.paths.data, project_id);
    let mut budget: usize = 40_000;
    let mut listed = vec![];
    for f in crate::projects::files::list(&dir).unwrap_or_default() {
        let readable = matches!(f.kind.as_str(), "text" | "markdown");
        match readable.then(|| std::fs::read_to_string(dir.join(&f.name)).ok()).flatten() {
            Some(t) if t.len() <= budget => {
                budget -= t.len();
                out.push_str(&format!("\n--- Project file: {} ---\n{}\n", f.name, t.trim_end()));
            }
            _ => listed.push(f.name),
        }
    }
    if !listed.is_empty() {
        out.push_str(&format!("\nOther project files (not shown): {}\n", listed.join(", ")));
    }
    out.push_str("\n--- End of project context ---\n\n");
    out
}

/// Open a group chat from a project's chat: the given accounts (default: the coordinator's and the
/// second seat's), seeded with the last messages of the project chat. Returns the chat id.
pub async fn project_group_start(st: Arc<AppState>, app: Sink, project_id: String, account_ids: Vec<String>) -> Result<String> {
    let project = st.store.project(&project_id)?;
    let mut ids = account_ids;
    if ids.is_empty() {
        ids = [project.coordinator_account_id.clone(), project.reviewer_account_id.clone()].into_iter().flatten().collect();
    }
    ids.dedup();
    if ids.len() < 2 {
        bail!("A group chat needs two models: pick a second seat in the project chat, or choose the models");
    }
    let accounts: Vec<Account> = ids.iter().map(|id| st.store.account(id)).collect::<Result<_>>()?;
    // Titled after the user's latest message in the project chat, when there is one.
    let topic = st.store.seat_thread(&project_id, "coordinator")?.and_then(|c| st.store.items(&c.id, None).ok()?.into_iter().rev().find(|i| i.kind == "user" && i.label != "Council" && !matches!(i.status.as_deref(), Some("failed" | "sending"))).map(|i| title_from(&i.text)));
    let chat = st.store.create_chat("group", &format!("{}: {}", project.name, topic.unwrap_or_else(|| "group chat".into())))?;
    st.store.set_chat_project(&chat.id, &project_id)?;
    for a in &accounts {
        st.store.add_seat(&chat.id, &a.id, a.kind.as_str(), &a.name, "group")?;
    }
    // The project chat so far: the user's messages and the seats' answers, in order (last 20).
    let mut lines: Vec<(i64, &'static str, String, String, Vec<String>)> = vec![];
    for (kind, who) in [("coordinator", "Coordinator"), ("reviewer", "Second seat")] {
        if let Some(t) = st.store.seat_thread(&project_id, kind)? {
            for i in st.store.items(&t.id, None)? {
                match i.kind.as_str() {
                    "user" if kind == "coordinator" && i.label != "Council" && !matches!(i.status.as_deref(), Some("failed" | "sending")) => lines.push((i.created_at, "user", i.label.clone(), with_names(&i), i.data.as_ref().and_then(|d| d.get("images")).map(|ids| serde_json::from_value(ids.clone())).transpose()?.unwrap_or_default())),
                    "assistant" => lines.push((i.created_at, "seat", who.to_string(), i.text.clone(), vec![])),
                    _ => {}
                }
            }
        }
    }
    lines.sort_by_key(|l| l.0);
    let seeded = lines.len().min(20);
    for (_, speaker, label, text, images) in lines.into_iter().rev().take(20).collect::<Vec<_>>().into_iter().rev() {
        let text: String = text.chars().take(4000).collect();
        st.store.add_message_with_images(NewMessage { chat_id: &chat.id, seat_id: None, speaker, label: &label, text: &text, status: "done", exchange: 0 }, &images)?;
    }
    let note = if seeded > 0 { format!("Group chat opened from the project chat, with its last {seeded} messages. Everyone sees the project's instructions and files, and can read its repo.") } else { "Group chat for the project. Everyone sees the project's instructions and files, and can read its repo.".into() };
    st.store.add_message(NewMessage { chat_id: &chat.id, seat_id: None, speaker: "system", label: "", text: &note, status: "done", exchange: 0 })?;
    emit(&app, ChatEvent::Changed { chat_id: chat.id.clone() });
    Ok(chat.id)
}

/// A project chat message and the names of the files sent with it. The group chat doesn't get their text.
fn with_names(i: &crate::store::Item) -> String {
    let files = crate::projects::coordinator::sent_files(i);
    if files.is_empty() { return i.text.clone(); }
    format!("{}\n[Sent the coordinator the file {}]", i.text, files.join(", ")).trim_start().to_string()
}

/// Send a project group chat's latest summary to the project's coordinator.
pub async fn project_group_to_coordinator(st: Arc<AppState>, app: Sink, chat_id: String) -> Result<()> {
    let chat = st.store.chat(&chat_id)?;
    let project_id = chat.project_id.clone().context("This group chat isn't part of a project")?;
    let summary = st.store.messages(&chat_id)?.into_iter().rev().find(|m| m.speaker == "summary" && m.status == "done" && !m.text.trim().is_empty()).context("Summarize the discussion first, then send the summary")?;
    let text = format!("Summary of the group chat \"{}\" ({}):\n\n{}", chat.title, summary.label, summary.text.trim());
    crate::projects::coordinator::chat_send(st, app, &project_id, &text).await
}

pub async fn group_stop(st: &AppState, chat_id: &str) -> Result<()> {
    match st.engines.lock().await.get(chat_id) {
        Some(c) => {
            c.cancel();
            Ok(())
        }
        None => bail!("Nothing is running in this chat"),
    }
}

pub async fn group_summarize(st: Arc<AppState>, app: Sink, chat_id: String, account_id: String) -> Result<()> {
    let chat = st.store.chat(&chat_id)?;
    if chat.kind != "group" {
        bail!("Not a group chat");
    }
    if st.engines.lock().await.contains_key(&chat_id) {
        bail!("Wait for the round to finish (or stop it) first");
    }
    let seat = st
        .store
        .seats(&chat_id)?
        .into_iter()
        .find(|s| s.role == "group" && s.account_id == account_id)
        .context("That model isn't in this group chat")?;
    let lines = groupchat::transcript_lines(&st.store.messages(&chat_id)?);
    let (prompt, _, ids) = groupchat::summary_prompt(&st.paths.data, &seat.label, &lines)?;
    let prompt = match chat.project_id.as_deref() {
        Some(p) => format!("{}{prompt}", project_context(&st, p)),
        None => prompt,
    };
    let prompt = crate::backends::Prompt { text: prompt, images: crate::visuals::attachment_paths(&st.paths.data, &ids)? };
    let m = st.store.add_message(NewMessage { chat_id: &chat_id, seat_id: Some(&seat.id), speaker: "summary", label: &seat.label, text: "", status: "running", exchange: 0 })?;
    emit(&app, ChatEvent::Changed { chat_id });
    start_reply(st, app, seat, m.id, prompt, Mode::Fresh, CancellationToken::new()).await;
    Ok(())
}

pub async fn running_groups(st: &AppState) -> Vec<String> {
    st.engines.lock().await.keys().cloned().collect()
}

#[derive(Serialize)]
pub struct ChatView {
    pub chat: crate::store::Chat,
    pub seats: Vec<Seat>,
    pub messages: Vec<Message>,
    pub running_group: bool,
    pub has_older: bool,
    pub has_newer: bool,
    pub running_after: Option<String>,
    pub revision: String,
    pub unchanged: bool,
    pub latest_summary: Option<String>,
    pub has_answer: bool,
}

pub async fn chat_view(st: &AppState, id: &str, limit: Option<u32>, known: Option<&str>, after: Option<&str>, refresh: &[String], running_after: Option<&str>) -> Result<ChatView> {
    let chat = st.store.chat(id)?;
    let seats = st.store.seats(id)?;
    let sessions: Vec<_> = seats.iter().map(|s| (&s.id, &s.session_id)).collect();
    let revision = serde_json::to_string(&(id, &chat.kind, &chat.project_id, chat.association_generation, sessions, limit, st.store.chat_revision(id)?))?;
    let unchanged = after.is_none() && known == Some(revision.as_str());
    let mut next_running = None;
    let (messages, has_older, has_newer) = if let Some(cursor) = after {
        let (changes, more, next) = st.store.message_changes(id, cursor, refresh, limit.unwrap_or(40), running_after)?;
        next_running = next;
        (changes, false, more)
    } else if unchanged {
        (Vec::new(), false, false)
    } else if let Some(n) = limit {
        let (rows, more) = st.store.recent_messages(id, n, chat.kind == "ask")?;
        (rows, more, false)
    } else {
        (st.store.messages(id)?, false, false)
    };
    checked_snapshot(&st.store, ChatView {
        chat,
        seats,
        revision,
        unchanged,
        messages,
        has_older,
        has_newer,
        running_after: next_running,
        latest_summary: st.store.latest_summary(id)?,
        has_answer: st.store.has_answer(id)?,
        running_group: st.engines.lock().await.contains_key(id),
    })
}

// Both desktop and Remote assemble the view across several reads. Check
// after the last one, including the engine await, to catch A -> B -> A.
fn checked_snapshot(store: &crate::store::Store, view: ChatView) -> Result<ChatView> {
    let chat = &view.chat;
    store.check_chat_project(&chat.id, chat.project_id.as_deref(), chat.association_generation)?;
    Ok(view)
}

pub type Replies = tokio::sync::Mutex<HashMap<String, CancellationToken>>;

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn orchestration_fake_discovery_is_account_scoped() {
        use crate::orchestration::{get, preview};
        use serde_json::json;
        let store = Store::in_memory().unwrap();
        let account = store.add_account(BackendKind::Codex, "fake", None).unwrap();
        let program = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fakes/fake_codex_appserver.py");
        assert_eq!(codex_usage(&program, &account, Some(&store)).await.unwrap(), Some((15.0, Some(42))));
        let snapshot = get(&store, &json!({"scope":"global"})).unwrap();
        assert_eq!(snapshot["usage"][0]["remaining_pct"], 85.0);
        assert_eq!(snapshot["usage"][0]["reset_at_ms"], 42000);
        assert_eq!(snapshot["models"][0]["id"], "fixture-model");
        let mut input = json!({"scope":"provider","provider":"codex","account_id":account.id,
            "policy":{"pinned":true,"model":"fixture-model","effort":"medium"}});
        let status = |v: &serde_json::Value| preview(&store, &Settings::default(), v).unwrap()["status"].clone();
        assert_eq!(status(&input), "blocked");
        crate::orchestration::subscription::set(&store,&json!({"action":"confirm","account_id":account.id,"provider":"codex","model":"fixture-model","transport":"local","subscription_only":true,"expires_at_ms":crate::store::now_ms()+60000})).unwrap();
        assert_eq!(status(&input), "selected");
        input["policy"]["effort"] = json!("high");
        assert_eq!(status(&input), "blocked");
        input["policy"]["effort"] = json!("medium");
        input["account_id"] = json!("other");
        assert_eq!(status(&input), "blocked");
    }

    /// Real (the user's default Codex sign-in): read its usage %.
    #[tokio::test]
    #[ignore]
    async fn real_codex_usage() {
        let prog = crate::paths::which("codex").expect("codex on PATH");
        let a = crate::backends::Account { id: "x".into(), kind: crate::backends::BackendKind::Codex, name: "c".into(), folder: None };
        let u = codex_usage(&prog, &a, None).await.unwrap();
        println!("USAGE {u:?}");
        assert!(u.is_some_and(|(p, _)| (0.0..=100.0).contains(&p)));
    }

    use super::*;
    use crate::backends::turn::tests::fake_cli;
    use crate::paths::Paths;
    use crate::settings::Settings;
    use crate::store::Store;
    use std::sync::Mutex as StdMutex;

    #[test]
    fn relink_between_metadata_and_messages_rejects_mixed_snapshot() {
        let store = Store::in_memory().unwrap();
        store.conn().execute("INSERT INTO projects(id, name, created_at) VALUES ('A', 'First', 1), ('B', 'Second', 1)", []).unwrap();
        let id = store.create_chat("group", "Synthetic").unwrap().id;
        store.set_chat_project(&id, "A").unwrap();
        let metadata = store.chat(&id).unwrap();
        let generation = metadata.association_generation;
        let finish_read = |chat| checked_snapshot(&store, ChatView {
            chat, seats: vec![], messages: store.messages(&id).unwrap(),
            running_group: false, has_older: false, has_newer: false, running_after: None,
            revision: String::new(), unchanged: false, latest_summary: None, has_answer: false,
        });
        store.set_chat_project_opt(&id, Some("B"), Some("A"), generation).unwrap();
        store.add_message(NewMessage { chat_id: &id, seat_id: None, speaker: "user", label: "", text: "B only", status: "done", exchange: 0 }).unwrap();
        assert!(finish_read(metadata.clone()).is_err());
        assert_eq!(finish_read(store.chat(&id).unwrap()).unwrap().messages.len(), 1);
        store.set_chat_project_opt(&id, Some("A"), Some("B"), generation + 1).unwrap();
        assert!(finish_read(metadata).is_err());
    }

    type Events = Arc<StdMutex<Vec<(String, serde_json::Value)>>>;

    fn collector() -> (Sink, Events) {
        let ev: Events = Default::default();
        let e2 = ev.clone();
        (Arc::new(move |n: &str, v| e2.lock().unwrap().push((n.to_string(), v))), ev)
    }

    fn sample(name: &str) -> String {
        format!("{}/../docs/samples/{name}", env!("CARGO_MANIFEST_DIR"))
    }

    /// App state whose CLIs are shell scripts printing recorded samples.
    fn fake_state(dir: &std::path::Path, claude_sample: &str) -> Arc<AppState> {
        let p = Paths::under(dir);
        p.ensure().unwrap();
        let claude = fake_cli(dir, "claude", &format!("cat >/dev/null; sleep 0.2; cat '{}'", sample(claude_sample)));
        let codex = fake_cli(dir, "codex", &format!("if [ \"$1\" = features ]; then printf 'apps stable true\\nshell_tool stable true\\n'; exit 0; fi\ncat >/dev/null; sleep 0.2; cat '{}'", sample("codex-chat.jsonl")));
        let mut s = Settings::default();
        s.claude_path = claude.display().to_string();
        s.codex_path = codex.display().to_string();
        let st = Arc::new(AppState::new(p, Store::in_memory().unwrap(), s));
        st.store.add_account(BackendKind::Claude, "Claude", None).unwrap();
        st.store.add_account(BackendKind::Codex, "ChatGPT", None).unwrap();
        st
    }

    async fn settle(st: &AppState, chat_id: &str) {
        for _ in 0..200 {
            let running = st.store.messages(chat_id).unwrap().iter().any(|m| m.status == "running");
            if !running && st.engines.lock().await.is_empty() && st.replies.lock().await.is_empty() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("chat did not settle");
    }

    #[tokio::test]
    async fn project_group_chat_from_the_project_chat() {
        let t = tempfile::tempdir().unwrap();
        let st = fake_state(t.path(), "claude-chat.jsonl");
        let (sink, _) = collector();
        let accts = st.store.accounts().unwrap();
        let (claude, codex) = (accts[0].id.clone(), accts[1].id.clone());
        let p = crate::projects::create_project(&st, crate::store::ProjectInput { name: "Hearthwood".into(), short: "hw".into(), instructions: "Godot 4 game.".into(), repo_path: None, base_branch: None, github_repo: None, coordinator_backend: None, coordinator_account_id: Some(claude.clone()), default_worker_accounts: vec![], worker_tools: Default::default(), coordinator_prompt: String::new(), coordinator_rules: String::new(), reviewer_account_id: Some(codex.clone()), both_reply: false, board: None }).unwrap();
        let dir = crate::projects::files::dir(&st.paths.data, &p.id);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("style.md"), "# Style\nCel shading.").unwrap();
        std::fs::write(dir.join("ref.png"), [0u8; 4]).unwrap();
        let ctx = project_context(&st, &p.id);
        assert!(ctx.contains("Godot 4 game.") && ctx.contains("--- Project file: style.md ---\n# Style\nCel shading.") && ctx.contains("not shown): ref.png"), "{ctx}");

        let c = crate::projects::coordinator::seat(&st, &p, "coordinator").unwrap();
        st.store.add_item(&c.id, "user", "You", "Plan the bridge level", None, None, None).unwrap();
        st.store.add_item(&c.id, "note", "Council", "[Council] Thread 1 finished", None, None, None).unwrap();
        st.store.add_item(&c.id, "assistant", "Coordinator", "Two workers: terrain and props.", None, None, None).unwrap();

        let chat_id = project_group_start(st.clone(), sink.clone(), p.id.clone(), vec![]).await.unwrap();
        let chat = st.store.chat(&chat_id).unwrap();
        assert_eq!((chat.kind.as_str(), chat.project_id.as_deref()), ("group", Some(p.id.as_str())));
        assert!(st.store.recent_chats(10).unwrap().iter().all(|c| c.id != chat_id), "not in the Ask list");
        assert_eq!(st.store.project_group_chats(&p.id).unwrap()[0].id, chat_id);
        let lines = groupchat::transcript_lines(&st.store.messages(&chat_id).unwrap());
        assert_eq!(lines.iter().map(|l| (l.speaker.as_str(), l.text.as_str())).collect::<Vec<_>>(), [("User", "Plan the bridge level"), ("Coordinator", "Two workers: terrain and props.")]);
        assert_eq!(st.store.seats(&chat_id).unwrap().iter().filter(|s| s.role == "group").count(), 2);

        assert!(project_group_to_coordinator(st.clone(), sink.clone(), chat_id.clone()).await.unwrap_err().to_string().contains("Summarize"));
        group_run(st.clone(), sink.clone(), chat_id.clone(), 1, None).await.unwrap();
        settle(&st, &chat_id).await;
        group_summarize(st.clone(), sink.clone(), chat_id.clone(), claude.clone()).await.unwrap();
        settle(&st, &chat_id).await;
        project_group_to_coordinator(st.clone(), sink.clone(), chat_id.clone()).await.unwrap();
        let sent = st.store.items(&c.id, None).unwrap();
        assert!(sent.iter().any(|i| i.kind == "user" && i.text.starts_with("Summary of the group chat \"Hearthwood: Plan the bridge level\"")), "{sent:?}");
        crate::projects::stop(&st, &c.id).await.ok();

        st.store.update_project(&p.id, &{ let mut i = crate::projects::project_input(&p); i.reviewer_account_id = None; i }).unwrap();
        assert!(project_group_start(st.clone(), sink, p.id.clone(), vec![]).await.unwrap_err().to_string().contains("two models"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn concurrent_desktop_remote_ask_retry_uses_exact_prompt() {
        let t = tempfile::tempdir().unwrap();
        let st = fake_state(t.path(), "claude-chat.jsonl");
        let fake = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fakes/fake_image_seat.py");
        {
            let mut settings = st.settings.write().unwrap();
            settings.claude_path = fake.into();
            settings.codex_path = fake.into();
        }
        let (sink, _) = collector();
        let id = st.store.create_chat("ask", "race").unwrap().id;
        let account = st.store.accounts().unwrap()[0].id.clone();
        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let mut sends = Vec::new();
        // Both transports enter ask_send_with. Race the same seat and caption.
        for bytes in [b"GIF89a1", b"GIF89a2"] {
            let image = crate::visuals::add_chat_image(&st, bytes).unwrap().0;
            let token = uuid::Uuid::new_v4().to_string();
            let (st, sink, id, account, barrier) =
                (st.clone(), sink.clone(), id.clone(), account.clone(), barrier.clone());
            sends.push(tokio::spawn(async move {
                barrier.wait().await;
                ask_send_with(st, sink, Some(id), "same".into(), vec![account],
                    std::slice::from_ref(&image), Some(&token)).await.unwrap();
                (image, token)
            }));
        }
        for send in sends {
            let (image, token) = send.await.unwrap();
            ask_send_with(st.clone(), sink.clone(), Some(id.clone()), "same".into(),
                vec![account.clone()], &[image], Some(&token)).await.unwrap();
            assert!(ask_send_with(st.clone(), sink.clone(), Some(id.clone()), "same".into(),
                vec![account.clone()], &[], Some(&token)).await.is_err());
        }
        settle(&st, &id).await;
        let rows = st.store.messages(&id).unwrap();
        assert_eq!(rows.len(), 4);
        assert_eq!(st.store.seats(&id).unwrap().len(), 1);
        for exchange in [0, 1] {
            let reply = rows.iter().find(|m| m.exchange == exchange && m.speaker == "seat").unwrap();
            let prompt = rows.iter().find(|m| m.exchange == exchange && m.speaker == "user").unwrap();
            assert_eq!(st.store.ask_prompt(reply).unwrap().0.id, prompt.id);
        }
        // Simulate a legacy duplicate preceding the linked prompt.
        st.store.conn().execute("UPDATE messages SET exchange=0 WHERE speaker='user'", []).unwrap();
        let reply = rows.iter().find(|m| m.exchange == 1 && m.speaker == "seat").unwrap();
        st.store.conn().execute("UPDATE messages SET exchange=0 WHERE id=?1", [&reply.id]).unwrap();
        let prompt = rows.iter().find(|m| m.exchange == 1 && m.speaker == "user").unwrap();
        let path = crate::visuals::chat_image(&st.paths.data, &prompt.images[0]).unwrap().0;
        let byte = std::fs::read(path).unwrap()[6];
        retry_reply(st.clone(), sink.clone(), reply.id.clone()).await.unwrap();
        settle(&st, &id).await;
        let dir = seat_dir(&st, reply.seat_id.as_ref().unwrap()).unwrap();
        let log = std::fs::read_to_string(dir.join("received.jsonl")).unwrap();
        assert_eq!(log.lines().last().unwrap(), format!("[\"474946383961{byte:02x}\"]"));
        st.store.conn().execute("UPDATE messages SET prompt_id=NULL WHERE id=?1", [&reply.id]).unwrap();
        assert!(retry_reply(st, sink, reply.id.clone()).await.unwrap_err().to_string().contains("Ambiguous"));
    }

    #[tokio::test]
    async fn group_rejects_oversize_before_post_and_deduplicates_replay() {
        let t = tempfile::tempdir().unwrap();
        let st = fake_state(t.path(), "claude-chat.jsonl");
        let (sink, _) = collector();
        let id = st.store.create_chat("group", "budget").unwrap().id;
        let token = uuid::Uuid::new_v4().to_string();
        let (image, path) = crate::visuals::add_chat_image(&st, b"GIF89a1").unwrap();
        std::fs::OpenOptions::new().write(true).open(path).unwrap().set_len(8 * 1024 * 1024).unwrap();
        let post = |ids| group_post_with(st.clone(), sink.clone(), id.clone(), "".into(), ids, Some(&token));
        let large = vec![image.clone(); 3];
        assert!(post(&large).await.unwrap_err().to_string().contains("20 MiB"));
        assert!(st.store.messages(&id).unwrap().is_empty());
        for _ in 0..2 { post(std::slice::from_ref(&image)).await.unwrap(); }
        assert_eq!(st.store.messages(&id).unwrap().len(), 1);
    }

    #[tokio::test]
    async fn delivers_exact_image_bytes_on_ask_retry_and_group_round() {
        let t = tempfile::tempdir().unwrap();
        let st = fake_state(t.path(), "claude-chat.jsonl");
        let fake = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fakes/fake_image_seat.py");
        {
            let mut settings = st.settings.write().unwrap();
            settings.claude_path = fake.into();
            settings.codex_path = fake.into();
        }
        let (sink, _) = collector();
        let ids: Vec<_> = st.store.accounts().unwrap().into_iter().map(|a| a.id).collect();
        let (one, _) = crate::visuals::add_chat_image(&st, b"GIF89a1").unwrap();
        let (two, _) = crate::visuals::add_chat_image(&st, b"GIF89a2").unwrap();
        assert!(ask_send_with(st.clone(), sink.clone(), None, "bad".into(), ids.clone(), &["../file".into()], None).await.is_err());
        assert!(st.store.recent_chats(10).unwrap().is_empty());
        let id = ask_send_with(st.clone(), sink.clone(), None, "".into(), ids, std::slice::from_ref(&one), None).await.unwrap().chat_id;
        settle(&st, &id).await;
        let messages = st.store.messages(&id).unwrap();
        assert_eq!(messages[0].images, [one]);
        assert_eq!(messages[0].text, "");
        let received = |seat: &str| std::fs::read_to_string(seat_dir(&st, seat).unwrap().join("received.jsonl")).unwrap();
        for m in &messages[1..] {
            assert_eq!(m.status, "done", "{m:?}");
            let seat = m.seat_id.as_deref().unwrap();
            assert_eq!(received(seat), "[\"47494638396131\"]\n");
            retry_reply(st.clone(), sink.clone(), m.id.clone()).await.unwrap();
            settle(&st, &id).await;
            assert_eq!(received(seat), "[\"47494638396131\"]\n".repeat(2));
        }
        group_start(st.clone(), sink.clone(), id.clone()).await.unwrap();
        group_post_with(st.clone(), sink.clone(), id.clone(), "more".into(), &[two], None).await.unwrap();
        group_run(st.clone(), sink.clone(), id.clone(), 1, None).await.unwrap();
        settle(&st, &id).await;
        let seats = st.store.seats(&id).unwrap();
        assert_eq!(seats.iter().filter(|s| s.role == "group").count(), 2);
        let pair = "[\"47494638396131\", \"47494638396132\"]\n";
        for seat in seats.iter().filter(|s| s.role == "group") {
            assert_eq!(received(&seat.id), pair);
        }
        let codex = seats.iter().find(|s| s.role == "group" && s.backend == "codex").unwrap();
        group_summarize(st.clone(), sink, id.clone(), codex.account_id.clone()).await.unwrap();
        settle(&st, &id).await;
        assert_eq!(received(&codex.id), pair.repeat(2));
        let messages = st.store.messages(&id).unwrap();
        let summary = messages.last().unwrap();
        assert_eq!((summary.speaker.as_str(), summary.status.as_str()), ("summary", "done"));
    }

    #[tokio::test]
    async fn a_background_call_skips_an_account_until_its_limit_resets() {
        let t = tempfile::tempdir().unwrap();
        let st = fake_state(t.path(), "claude-chat.jsonl");
        let claude = st.store.accounts().unwrap().into_iter().find(|a| a.kind == BackendKind::Claude).unwrap().id;
        let asked = || async { crate::knowledge::quick_any(&st, Some(&claude), "Hello", Duration::from_secs(20)).await.unwrap().1 };
        assert_eq!(asked().await, "Claude");
        // Resets are in seconds, as the CLIs give them.
        set_limit(&st, &st.sink(), &claude, true, Some(crate::store::now_ms() / 1000 + 3600));
        assert_eq!(asked().await, "ChatGPT");
        // Over: that limit was hit two hours ago and ended a minute ago.
        {
            let mut l = st.limits.lock().unwrap();
            let e = l.get_mut(&claude).unwrap();
            (e.limited_at, e.resets_at) = (Some(crate::store::now_ms() - 7_200_000), Some(crate::store::now_ms() / 1000 - 60));
        }
        assert_eq!(asked().await, "Claude");
        // Without a date it holds for an hour.
        set_limit(&st, &st.sink(), &claude, true, None);
        assert_eq!(asked().await, "ChatGPT");
    }

    #[tokio::test]
    async fn ask_then_group_with_fake_clis() {
        let t = tempfile::tempdir().unwrap();
        let st = fake_state(t.path(), "claude-chat.jsonl");
        let (sink, events) = collector();
        let ids: Vec<String> = st.store.accounts().unwrap().into_iter().map(|a| a.id).collect();

        let sent = ask_send(st.clone(), sink.clone(), None, "Tabs or spaces?".into(), ids.clone()).await.unwrap();
        settle(&st, &sent.chat_id).await;
        let ms = st.store.messages(&sent.chat_id).unwrap();
        assert_eq!(ms.len(), 3);
        assert!(ms[1..].iter().all(|m| m.status == "done" && m.text == "pong"), "{ms:?}");
        // Sessions are kept for follow-ups: Claude's id is chosen by us, Codex's comes from the stream.
        let seats = st.store.seats(&sent.chat_id).unwrap();
        assert!(seats.iter().all(|s| s.session_id.is_some()));
        assert_eq!(seats[1].session_id.as_deref(), Some("01a28554-36f9-7003-bb81-cba00461671b"));
        assert!(events.lock().unwrap().iter().any(|(n, v)| n == "chat-event" && v["kind"] == "delta"));
        assert!(st.store.event_count(&seats[0].id) > 5, "raw lines stored");

        // Follow-up goes to the same chat and resumes each session.
        ask_send(st.clone(), sink.clone(), Some(sent.chat_id.clone()), "And why?".into(), ids.clone()).await.unwrap();
        settle(&st, &sent.chat_id).await;
        assert_eq!(st.store.messages(&sent.chat_id).unwrap().iter().filter(|m| m.exchange == 1).count(), 3);

        group_start(st.clone(), sink.clone(), sent.chat_id.clone()).await.unwrap();
        assert!(ask_send(st.clone(), sink.clone(), Some(sent.chat_id.clone()), "x".into(), ids.clone()).await.is_err(), "Ask is closed once grouped");
        group_post(st.clone(), sink.clone(), sent.chat_id.clone(), "Discuss.".into()).await.unwrap();
        group_run(st.clone(), sink.clone(), sent.chat_id.clone(), 99, None).await.unwrap(); // clamped to 5
        assert!(group_run(st.clone(), sink.clone(), sent.chat_id.clone(), 1, None).await.is_err(), "one engine per chat");
        group_stop(&st, &sent.chat_id).await.unwrap(); // stop straight away
        settle(&st, &sent.chat_id).await;
        let group_replies = st.store.messages(&sent.chat_id).unwrap().into_iter().filter(|m| m.exchange >= 2 && m.speaker == "seat").count();
        assert!(group_replies <= 1, "Stop ends the round straight away, got {group_replies}");

        group_run(st.clone(), sink.clone(), sent.chat_id.clone(), 2, None).await.unwrap();
        settle(&st, &sent.chat_id).await;
        let ms = st.store.messages(&sent.chat_id).unwrap();
        let done_group: Vec<_> = ms.iter().filter(|m| m.speaker == "seat" && m.exchange >= 2 && m.status == "done").collect();
        assert_eq!(done_group.len(), 4, "2 rounds x 2 seats");
        let states: Vec<_> = events.lock().unwrap().iter().filter(|(n, _)| n == "group-state").map(|(_, v)| v.clone()).collect();
        assert_eq!(states.last().unwrap()["running"], false);

        group_summarize(st.clone(), sink.clone(), sent.chat_id.clone(), ids[1].clone()).await.unwrap();
        settle(&st, &sent.chat_id).await;
        assert!(st.store.messages(&sent.chat_id).unwrap().iter().any(|m| m.speaker == "summary" && m.status == "done"));
    }

    #[tokio::test]
    async fn usage_limit_stops_the_group_and_marks_the_account() {
        let t = tempfile::tempdir().unwrap();
        let st = fake_state(t.path(), "claude-usage-limit.jsonl");
        let (sink, events) = collector();
        let accts = st.store.accounts().unwrap();
        let ids: Vec<String> = accts.iter().map(|a| a.id.clone()).collect();
        let sent = ask_send(st.clone(), sink.clone(), None, "hi".into(), ids).await.unwrap();
        settle(&st, &sent.chat_id).await;
        let ms = st.store.messages(&sent.chat_id).unwrap();
        assert_eq!(ms[1].status, "usage_limit");
        assert_eq!(ms[2].status, "done", "the other seat carries on");
        assert!(limits(&st).iter().any(|l| l.account_id == accts[0].id && l.limited));
        assert!(events.lock().unwrap().iter().any(|(n, _)| n == "account-limit"));
        // A failed first turn keeps no session id, so the next try starts clean.
        assert!(st.store.seats(&sent.chat_id).unwrap()[0].session_id.is_none());

        group_start(st.clone(), sink.clone(), sent.chat_id.clone()).await.unwrap();
        group_run(st.clone(), sink.clone(), sent.chat_id.clone(), 3, None).await.unwrap();
        settle(&st, &sent.chat_id).await;
        let last = events.lock().unwrap().iter().filter(|(n, _)| n == "group-state").last().unwrap().1.clone();
        assert_eq!(last["running"], false);
        assert!(last["error"].as_str().unwrap().contains("usage limit"), "{last}");
        let group_msgs = st.store.messages(&sent.chat_id).unwrap().into_iter().filter(|m| m.exchange >= 1 && m.speaker == "seat").count();
        assert_eq!(group_msgs, 1, "no further turns after an error");
    }

    #[tokio::test]
    async fn validation() {
        let t = tempfile::tempdir().unwrap();
        let st = fake_state(t.path(), "claude-chat.jsonl");
        let (sink, _) = collector();
        assert!(ask_send(st.clone(), sink.clone(), None, "   ".into(), vec!["x".into()]).await.is_err());
        assert!(ask_send(st.clone(), sink.clone(), None, "hi".into(), vec![]).await.is_err());
        assert!(ask_send(st.clone(), sink.clone(), None, "hi".into(), vec!["unknown".into()]).await.is_err());
        assert!(ask_send(st.clone(), sink.clone(), Some("nope".into()), "hi".into(), vec![]).await.is_err());
        assert!(validate_prompt(&"x".repeat(MAX_PROMPT_CHARS + 1)).is_err());
        assert!(stop_reply(&st, "nope").await.is_err());
        assert!(group_stop(&st, "nope").await.is_err());
    }

    /// Real CLIs and accounts. One-word prompts. `cargo test real_chat -- --ignored --nocapture`
    #[tokio::test]
    #[ignore]
    async fn real_chat() {
        let t = tempfile::tempdir().unwrap();
        let mut p = Paths::under(t.path());
        p.home = dirs::home_dir().unwrap();
        p.ensure().unwrap();
        let st = Arc::new(AppState::new(p.clone(), Store::in_memory().unwrap(), Settings::default()));
        st.store.seed_accounts(&p.home).unwrap();
        let (sink, events) = collector();
        let accts = st.store.accounts().unwrap();
        let ids: Vec<String> = accts.iter().map(|a| a.id.clone()).collect();
        let sent = ask_send(st.clone(), sink.clone(), None, "In one short sentence: what is 2+2?".into(), ids).await.unwrap();
        settle_long(&st, &sent.chat_id).await;
        let ms = st.store.messages(&sent.chat_id).unwrap();
        for m in &ms[1..] {
            println!("ASK {:<24} {:<12} {:>6}ms {:?} {:?}", m.label, m.status, m.elapsed_ms.unwrap_or(0), m.text.chars().take(80).collect::<String>(), m.error);
        }
        let deltas = events.lock().unwrap().iter().filter(|(n, v)| n == "chat-event" && v["kind"] == "delta").count();
        println!("streamed deltas: {deltas}");
        // Follow-up continues each model's own thread.
        let working: Vec<String> = ms[1..].iter().filter(|m| m.status == "done").filter_map(|m| m.seat_id.clone()).map(|s| st.store.seat(&s).unwrap().account_id).collect();
        assert!(working.len() >= 2, "need two working accounts for the group test");
        ask_send(st.clone(), sink.clone(), Some(sent.chat_id.clone()), "What number did you just give? Digits only.".into(), working.clone()).await.unwrap();
        settle_long(&st, &sent.chat_id).await;
        for m in st.store.messages(&sent.chat_id).unwrap().iter().filter(|m| m.exchange == 1 && m.speaker == "seat") {
            println!("FOLLOW-UP {:<18} {:<8} {:?}", m.label, m.status, m.text);
            assert!(m.text.contains('4'), "follow-up should remember the answer");
        }
        // A new chat with only the working seats becomes a group chat.
        let g = ask_send(st.clone(), sink.clone(), None, "Is a hot dog a sandwich? One sentence.".into(), working.clone()).await.unwrap();
        settle_long(&st, &g.chat_id).await;
        group_start(st.clone(), sink.clone(), g.chat_id.clone()).await.unwrap();
        group_run(st.clone(), sink.clone(), g.chat_id.clone(), 1, None).await.unwrap();
        settle_long(&st, &g.chat_id).await;
        group_summarize(st.clone(), sink.clone(), g.chat_id.clone(), working[0].clone()).await.unwrap();
        settle_long(&st, &g.chat_id).await;
        for m in st.store.messages(&g.chat_id).unwrap() {
            println!("GROUP [{}] {:<10} {:<8} {}", m.speaker, m.label, m.status, m.text.replace('\n', " ").chars().take(160).collect::<String>());
        }
        assert!(st.store.messages(&g.chat_id).unwrap().iter().filter(|m| m.speaker != "user" && m.speaker != "system").all(|m| m.status == "done"));
    }

    async fn settle_long(st: &AppState, chat_id: &str) {
        for _ in 0..1200 {
            let running = st.store.messages(chat_id).unwrap().iter().any(|m| m.status == "running");
            if !running && st.engines.lock().await.is_empty() && st.replies.lock().await.is_empty() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        panic!("chat did not settle");
    }
}
