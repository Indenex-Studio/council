//! Running chat seats: Ask (each model sees only its own thread) and group chat (each turn gets the
//! shared transcript). Every reply is one CLI process; Stop kills it.

use crate::backends::{turn, turn::TurnStatus, Account, BackendEvent, BackendKind, InputMode, LaunchSpec};
use crate::groupchat;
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
    let s = st.settings();
    let program = setup::find_cli(account.kind, &s, &st.paths.home)?;
    let mut spec = LaunchSpec::chat_seat(program.clone(), account.clone(), cwd);
    spec.input = InputMode::OneShot;
    spec.model = match account.kind {
        BackendKind::Claude => Some(s.claude_model.clone()),
        BackendKind::Codex => Some(s.codex_model.clone()),
    }
    .filter(|m| !m.is_empty());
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
async fn run_reply(st: Arc<AppState>, app: Sink, seat: Seat, message_id: String, prompt: String, mode: Mode, owner: Arc<CancellationToken>) -> TurnStatus {
    let chat_id = seat.chat_id.clone();
    let result: Result<turn::TurnOutcome> = async {
        let account = st.store.account(&seat.account_id).context("This seat's account was removed in Settings")?;
        let run = if matches!(mode, Mode::Ask) { Some(st.store.begin_ask_run(&seat)?) } else { None };
        let mut spec = seat_spec(&st, &account, seat_dir(&st, &seat.id)?).await?;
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
            Mode::Ask => match (run.as_ref().and_then(|(_, sid)| sid.as_ref()), account.kind) {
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
        let mut raw = Vec::new();
        let (app2, chat2, msg2) = (app.clone(), chat_id.clone(), message_id.clone());
        let out = turn::run(&spec, &prompt, owner.as_ref().clone(), TURN_TIMEOUT, |line, events| {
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
        // Keep the session only once a turn really happened, so a failed first turn never leaves a
        // session id that can't be resumed.
        if matches!(mode, Mode::Ask) && out.status == TurnStatus::Done {
            let sid = new_claude_session.or(out.session_id.clone());
            if let (Some((generation, None)), Some(sid)) = (run, sid) {
                st.store.save_ask_session(&seat, generation, &sid)?;
            }
        }
        let limited = out.status == TurnStatus::UsageLimit;
        if limited || out.status == TurnStatus::Done {
            set_limit(&st, &app, &account.id, limited, out.resets_at);
        }
        if let Some(p) = out.used_pct {
            set_usage(&st, &app, &account.id, p, out.usage_resets_at);
        }
        Ok(out)
    }
    .await;

    let Some(status) = finish_owned(&st, &message_id, &owner, || {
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
        status
    }).await else {
        return TurnStatus::Stopped;
    };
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
    let changed = l.get(account_id).map(|x| x.limited) != Some(limited);
    let prev = l.get(account_id).cloned();
    let info = AccountLimit { account_id: account_id.to_string(), limited, resets_at, used_pct: prev.as_ref().and_then(|p| p.used_pct), usage_resets_at: prev.as_ref().and_then(|p| p.usage_resets_at), checked_at: prev.and_then(|p| p.checked_at) };
    l.insert(account_id.to_string(), info.clone());
    if changed {
        send(app, "account-limit", info);
    }
}

/// The CLI said how much of the account's usage is gone (Claude Code's rate-limit events while it
/// works; Codex's `account/rateLimits`).
pub(crate) fn set_usage(st: &AppState, app: &Sink, account_id: &str, used_pct: f64, resets_at: Option<i64>) {
    let mut l = st.limits.lock().unwrap_or_else(|p| p.into_inner());
    let e = l.entry(account_id.to_string()).or_insert_with(|| AccountLimit { account_id: account_id.to_string(), limited: false, resets_at: None, used_pct: None, usage_resets_at: None, checked_at: None });
    e.used_pct = Some(used_pct.clamp(0.0, 100.0));
    e.usage_resets_at = resets_at.or(e.usage_resets_at);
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
        if let Ok(Some((pct, resets))) = codex_usage(&program, &a).await {
            set_usage(st, &st.sink(), &a.id, pct, resets);
        }
    }
}

async fn codex_usage(program: &std::path::Path, account: &crate::backends::Account) -> Result<Option<(f64, Option<i64>)>> {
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
    ];
    for m in msgs {
        stdin.write_all(format!("{m}\n").as_bytes()).await?;
    }
    stdin.flush().await?;
    let read = async {
        while let Some(l) = lines.next_line().await? {
            let v: serde_json::Value = serde_json::from_str(&l).unwrap_or_default();
            if v["id"] == 2 {
                let r = &v["result"]["rateLimits"];
                let windows: Vec<&serde_json::Value> = [&r["primary"], &r["secondary"]].into_iter().filter(|w| w["usedPercent"].is_number()).collect();
                let top = windows.into_iter().max_by(|a, b| a["usedPercent"].as_f64().partial_cmp(&b["usedPercent"].as_f64()).unwrap_or(std::cmp::Ordering::Equal));
                return Ok::<_, anyhow::Error>(top.map(|w| (w["usedPercent"].as_f64().unwrap_or(0.0), w["resetsAt"].as_i64())));
            }
        }
        Ok(None)
    };
    let out = tokio::time::timeout(std::time::Duration::from_secs(30), read).await.unwrap_or(Ok(None));
    let _ = child.kill().await;
    out
}

pub fn limits(st: &AppState) -> Vec<AccountLimit> {
    st.limits.lock().unwrap_or_else(|p| p.into_inner()).values().cloned().collect()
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

fn prepare_ask(
    st: &AppState, attempt: &crate::outgoing::Attempt, chat_id: Option<String>, prompt: &str,
    accounts: &[Account], reply: Option<&crate::replies::Quote>,
) -> Result<(crate::store::Chat, Vec<Seat>, i64)> {
    let previous = st.store.find_message(&attempt.id)?;
    let mut recipients: Vec<_> = accounts.iter().map(|a| a.id.clone()).collect();
    recipients.sort();
    recipients.dedup();
    let existing = chat_id.or_else(|| previous.as_ref().map(|m| m.chat_id.clone()));
    let chat = match &existing {
        Some(id) => st.store.chat(id)?,
        None => st.store.first_ask(&attempt.id, &title_from(prompt), &recipients)?,
    };
    if chat.kind != "ask" {
        bail!("This chat is a group chat now; post in the group timeline instead");
    }
    if existing.is_some() {
        attempt.bind_chat(&st.store, &chat.id, &recipients)?;
    }
    let seats = st.store.seats(&chat.id)?;
    let mut selected = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for a in accounts {
        if !seen.insert(&a.id) {
            continue;
        }
        selected.push(match seats.iter().find(|s| s.role == "ask" && s.account_id == a.id) {
            Some(seat) => seat.clone(),
            None => st.store.add_seat(&chat.id, &a.id, a.kind.as_str(), &a.name, "ask")?,
        });
    }
    let (exchange, created) = st.store.reserve_ask_exchange(
        &attempt.id, &chat.id, &st.settings().user_name, prompt, reply, &selected,
    )?;
    if !created {
        selected.clear();
    }
    Ok((chat, selected, exchange))
}

pub async fn ask_send(st: Arc<AppState>, app: Sink, chat_id: Option<String>, prompt: String, account_ids: Vec<String>) -> Result<AskSent> {
    ask_send_reply(st, app, chat_id, prompt, account_ids, None, None).await
}

pub async fn ask_send_reply(st: Arc<AppState>, app: Sink, chat_id: Option<String>, prompt: String, account_ids: Vec<String>, reply_to: Option<&crate::replies::Target>, send_id: Option<&str>) -> Result<AskSent> {
    // Serialize just the submission, including first sends that have no
    // chat ID yet. Do not let a later exchange register any of its seats
    // before this exchange has registered all of its own.
    let submission = st.ask_turns.submission.lock().await;
    let reply = crate::replies::resolve(&st.store, crate::replies::Conversation::Chat(chat_id.as_deref().unwrap_or_default()), reply_to)?;
    validate_prompt(&prompt)?;
    if account_ids.is_empty() {
        bail!("Pick at least one seat");
    }
    let attempt = crate::outgoing::Attempt::begin(send_id, ("ask", &chat_id, &prompt, reply_to))?;
    let accounts: Vec<Account> = account_ids.iter().map(|id| st.store.account(id)).collect::<Result<_>>()?;
    // Acquire both locks before committing. There is no cancellation
    // point between the durable reservation and registering every turn.
    let mut replies = st.replies.lock().await;
    let (chat, seats, _) = prepare_ask(&st, &attempt, chat_id, &prompt, &accounts, reply.as_ref())?;
    let prompt = crate::replies::context(&prompt, reply.as_ref());
    for seat in seats {
        let receipt = format!("{}-{}", attempt.id, seat.id);
        let owner = claim_reply(&st, &mut replies, &receipt, CancellationToken::new(), false)?;
        spawn_reply(st.clone(), app.clone(), seat, receipt, prompt.clone(), Mode::Ask, owner);
    }
    drop(replies);
    drop(submission);
    emit(&app, ChatEvent::Changed { chat_id: chat.id.clone() });
    Ok(AskSent { chat_id: chat.id })
}

// Keep the vacant entry locked through the restart. An error leaves the
// message unclaimed and there is no await between reservation and spawn.
async fn reserve_reply(st: &AppState, id: &str, cancel: CancellationToken, restart: bool) -> Result<Arc<CancellationToken>> {
    let mut replies = st.replies.lock().await;
    claim_reply(st, &mut replies, id, cancel, restart)
}

fn claim_reply(st: &AppState, replies: &mut ReplyOwners, id: &str, cancel: CancellationToken, restart: bool) -> Result<Arc<CancellationToken>> {
    let std::collections::hash_map::Entry::Vacant(slot) = replies.entry(id.to_owned()) else {
        bail!("That reply is still running");
    };
    if restart {
        st.store.restart_message(id)?;
    }
    let owner = Arc::new(cancel);
    slot.insert(owner.clone());
    Ok(owner)
}

async fn finish_owned<T>(st: &AppState, id: &str, owner: &Arc<CancellationToken>, finish: impl FnOnce() -> T) -> Option<T> {
    let mut replies = st.replies.lock().await;
    if !replies.get(id).is_some_and(|current| Arc::ptr_eq(current, owner)) {
        return None;
    }
    let result = finish();
    replies.remove(id);
    Some(result)
}

// Register in FIFO order before spawning, so scheduling a newer task first
// cannot give it the older turn's place. Only live seats retain a mutex.
#[derive(Default)]
pub(crate) struct AskTurns {
    submission: tokio::sync::Mutex<()>,
    seats: std::sync::Mutex<HashMap<String, std::sync::Weak<tokio::sync::Mutex<()>>>>,
}

impl AskTurns {
    fn queue(&self, seat: &str) -> impl std::future::Future<Output = tokio::sync::OwnedMutexGuard<()>> + Send + 'static {
        use futures_util::FutureExt;
        let mut seats = self.seats.lock().unwrap_or_else(|p| p.into_inner());
        seats.retain(|_, lock| lock.strong_count() != 0);
        let lock = seats.get(seat).and_then(std::sync::Weak::upgrade).unwrap_or_default();
        seats.insert(seat.to_owned(), Arc::downgrade(&lock));
        let mut wait = Box::pin(lock.lock_owned());
        // Tokio queues lock requests on their first poll.
        let ready = wait.as_mut().now_or_never();
        async move {
            match ready {
                Some(guard) => guard,
                None => wait.await,
            }
        }
    }
}

async fn start_reply(st: Arc<AppState>, app: Sink, seat: Seat, message_id: String, prompt: String, mode: Mode, restart: bool) -> Result<()> {
    let owner = reserve_reply(&st, &message_id, CancellationToken::new(), restart).await?;
    spawn_reply(st, app, seat, message_id, prompt, mode, owner);
    Ok(())
}

fn spawn_reply(st: Arc<AppState>, app: Sink, seat: Seat, message_id: String, prompt: String, mode: Mode, owner: Arc<CancellationToken>) {
    let queued = matches!(mode, Mode::Ask).then(|| st.ask_turns.queue(&seat.id));
    tokio::spawn(async move {
        // Read the session and advance generation only after the previous
        // turn finished saving its result. Cancelled waiters never launch.
        let _turn = if let Some(wait) = queued {
            tokio::select! {
                biased;
                _ = owner.cancelled() => {
                    if finish_owned(&st, &message_id, &owner, || {
                        let _ = st.store.finish_message(&message_id, "", "stopped", None, None);
                    }).await.is_some() {
                        emit(&app, ChatEvent::Finished { chat_id: seat.chat_id, message_id });
                    }
                    return;
                }
                guard = wait => Some(guard),
            }
        } else {
            None
        };
        run_reply(st, app, seat, message_id, prompt, mode, owner).await;
    });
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

fn ask_retry_prompt(store: &crate::store::Store, reply: &Message) -> Result<String> {
    let seat = reply.seat_id.as_deref().context("reply has no seat")?;
    // Modern reply IDs carry the original prompt ID. Never guess when an
    // older database contains multiple prompts with the same exchange.
    let user = if reply.id.starts_with("send-") {
        let id = reply.id.strip_suffix(format!("-{seat}").as_str()).context("Invalid reply receipt")?;
        let user = store.message(id)?;
        anyhow::ensure!(user.chat_id == reply.chat_id && user.speaker == "user" && user.exchange == reply.exchange,
            "The original prompt does not match this reply");
        user
    } else {
        let mut matches = store.messages(&reply.chat_id)?.into_iter()
            .filter(|x| x.speaker == "user" && x.exchange == reply.exchange);
        let user = matches.next().context("Couldn't find the prompt for this reply")?;
        anyhow::ensure!(matches.next().is_none(), "Ambiguous prompt. Select the original message instead.");
        user
    };
    Ok(crate::replies::context(&user.text, user.reply.as_ref()))
}

/// Run the same prompt again for one Ask reply.
pub async fn retry_reply(st: Arc<AppState>, app: Sink, message_id: String) -> Result<()> {
    let _submission = st.ask_turns.submission.lock().await;
    let m = st.store.message(&message_id)?;
    let chat = st.store.chat(&m.chat_id)?;
    if chat.kind != "ask" || m.speaker != "seat" {
        bail!("Only Ask replies can be retried");
    }
    let seat = st.store.seat(m.seat_id.as_deref().context("reply has no seat")?)?;
    if st.store.has_newer_ask_turn(&seat, m.exchange)? {
        bail!("This seat has a newer exchange. Send the prompt as a new message instead.");
    }
    let prompt = ask_retry_prompt(&st.store, &m)?;
    start_reply(st.clone(), app.clone(), seat, message_id, prompt, Mode::Ask, true).await?;
    emit(&app, ChatEvent::Changed { chat_id: chat.id });
    Ok(())
}

// ---- Group chat -----------------------------------------------------------------------------------

/// Turn an Ask chat into a group chat. Its prompts and answers carry over as the shared timeline.
/// Each participant gets a fresh seat: from now on the transcript is its only context.
pub async fn group_start(st: Arc<AppState>, app: Sink, chat_id: String) -> Result<()> {
    let _submission = st.ask_turns.submission.lock().await;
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
    group_post_reply(st, app, chat_id, text, None, None, None).await
}

pub async fn group_post_reply(st: Arc<AppState>, app: Sink, chat_id: String, text: String, reply_to: Option<&crate::replies::Target>, send_id: Option<&str>, only: Option<&str>) -> Result<()> {
    let reply = crate::replies::resolve(&st.store, crate::replies::Conversation::Chat(&chat_id), reply_to)?;
    validate_prompt(&text)?;
    let chat = st.store.chat(&chat_id)?;
    if chat.kind != "group" {
        bail!("Not a group chat");
    }
    let user_name = st.settings().user_name;
    let attempt = crate::outgoing::Attempt::begin(send_id, ("group", &chat_id, &text, reply_to))?;
    let seats = st.store.seats(&chat_id)?;
    let recipients: Vec<_> = seats.iter().filter(|s| s.role == "group").map(|s| (&s.id, &s.account_id)).collect();
    if only.is_some_and(|id| !recipients.iter().any(|(seat, _)| seat.as_str() == id)) {
        bail!("That recipient is no longer in this group");
    }
    attempt.bind_chat(&st.store, &chat_id, (&chat.project_id, &recipients, only))?;
    for (seat, account) in recipients {
        if only.is_none() || only == Some(seat.as_str()) {
            st.store.account(account)?;
        }
    }
    if st.store.find_message(&attempt.id)?.is_none() {
        st.store.insert_message(&attempt.id, NewMessage { chat_id: &chat_id, seat_id: None, speaker: "user", label: &user_name, text: &text, status: "done", exchange: 0 }, reply.as_ref())?;
    }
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
                let (prompt, trimmed) = groupchat::turn_prompt(&seat.label, &others, &lines);
                let prompt = format!("{ctx}{prompt}");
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
                let owner = match reserve_reply(&st, &m.id, cancel.child_token(), false).await {
                    Ok(owner) => owner,
                    Err(e) => {
                        g.error = Some(e.to_string());
                        break 'outer;
                    }
                };
                let status = run_reply(st.clone(), app.clone(), seat.clone(), m.id.clone(), prompt, Mode::Fresh, owner).await;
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
    let topic = st.store.seat_thread(&project_id, "coordinator")?.and_then(|c| st.store.items(&c.id, None).ok()?.into_iter().rev().find(|i| i.kind == "user" && i.label != "Council").map(|i| title_from(&i.text)));
    let chat = st.store.create_chat("group", &format!("{}: {}", project.name, topic.unwrap_or_else(|| "group chat".into())))?;
    st.store.set_chat_project(&chat.id, &project_id)?;
    for a in &accounts {
        st.store.add_seat(&chat.id, &a.id, a.kind.as_str(), &a.name, "group")?;
    }
    // The project chat so far: the user's messages and the seats' answers, in order (last 20).
    let mut lines: Vec<(i64, &'static str, String, String)> = vec![];
    for (kind, who) in [("coordinator", "Coordinator"), ("reviewer", "Second seat")] {
        if let Some(t) = st.store.seat_thread(&project_id, kind)? {
            for i in st.store.items(&t.id, None)? {
                match i.kind.as_str() {
                    "user" if kind == "coordinator" && i.label != "Council" => lines.push((i.created_at, "user", i.label.clone(), i.text.clone())),
                    "assistant" => lines.push((i.created_at, "seat", who.to_string(), i.text.clone())),
                    _ => {}
                }
            }
        }
    }
    lines.sort_by_key(|l| l.0);
    let seeded = lines.len().min(20);
    for (_, speaker, label, text) in lines.into_iter().rev().take(20).collect::<Vec<_>>().into_iter().rev() {
        let text: String = text.chars().take(4000).collect();
        st.store.add_message(NewMessage { chat_id: &chat.id, seat_id: None, speaker, label: &label, text: &text, status: "done", exchange: 0 })?;
    }
    let note = if seeded > 0 { format!("Group chat opened from the project chat, with its last {seeded} messages. Everyone sees the project's instructions and files, and can read its repo.") } else { "Group chat for the project. Everyone sees the project's instructions and files, and can read its repo.".into() };
    st.store.add_message(NewMessage { chat_id: &chat.id, seat_id: None, speaker: "system", label: "", text: &note, status: "done", exchange: 0 })?;
    emit(&app, ChatEvent::Changed { chat_id: chat.id.clone() });
    Ok(chat.id)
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
    let (prompt, _) = groupchat::summary_prompt(&seat.label, &lines);
    let prompt = match chat.project_id.as_deref() {
        Some(p) => format!("{}{prompt}", project_context(&st, p)),
        None => prompt,
    };
    let m = st.store.add_message(NewMessage { chat_id: &chat_id, seat_id: Some(&seat.id), speaker: "summary", label: &seat.label, text: "", status: "running", exchange: 0 })?;
    emit(&app, ChatEvent::Changed { chat_id });
    start_reply(st, app, seat, m.id, prompt, Mode::Fresh, false).await?;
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
}

pub async fn chat_view(st: &AppState, id: &str) -> Result<ChatView> {
    Ok(ChatView {
        chat: st.store.chat(id)?,
        seats: st.store.seats(id)?,
        messages: st.store.messages(id)?,
        running_group: st.engines.lock().await.contains_key(id),
    })
}

type ReplyOwners = HashMap<String, Arc<CancellationToken>>;
pub type Replies = tokio::sync::Mutex<ReplyOwners>;

#[cfg(test)]
mod tests {
    /// Real (the user's default Codex sign-in): read its usage %.
    #[tokio::test]
    #[ignore]
    async fn real_codex_usage() {
        let prog = crate::paths::which("codex").expect("codex on PATH");
        let a = crate::backends::Account { id: "x".into(), kind: crate::backends::BackendKind::Codex, name: "c".into(), folder: None };
        let u = codex_usage(&prog, &a).await.unwrap();
        println!("USAGE {u:?}");
        assert!(u.is_some_and(|(p, _)| (0.0..=100.0).contains(&p)));
    }

    use super::*;
    use crate::backends::turn::tests::fake_cli;
    use crate::paths::Paths;
    use crate::settings::Settings;
    use crate::store::Store;
    use std::sync::Mutex as StdMutex;

    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::{UnixListener, UnixStream};

    async fn fake_turn(gate: &UnixListener, prompt: &str, flag: &str) -> (UnixStream, String) {
        tokio::time::timeout(Duration::from_secs(5), async {
            let (socket, _) = gate.accept().await.unwrap();
            let mut reader = BufReader::new(socket);
            let mut line = String::new();
            reader.read_line(&mut line).await.unwrap();
            let request: serde_json::Value = serde_json::from_str(&line).unwrap();
            assert_eq!(request["prompt"], prompt);
            let args = request["args"].as_array().unwrap();
            let pair = args.windows(2).find(|pair| pair[0] == flag).expect("expected session flag");
            (reader.into_inner(), pair[1].as_str().unwrap().to_owned())
        }).await.expect("fake CLI did not start")
    }

    fn gated_ask() -> (tempfile::TempDir, Arc<AppState>, UnixListener) {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(dir.path());
        paths.ensure().unwrap();
        let gate = UnixListener::bind(dir.path().join("ask.sock")).unwrap();
        let mut settings = Settings::default();
        settings.index_auto = false;
        settings.parking_auto = false;
        settings.claude_path = format!("{}/../scripts/fixtures/ask-context.py", env!("CARGO_MANIFEST_DIR"));
        let st = Arc::new(AppState::new(paths, Store::in_memory().unwrap(), settings));
        (dir, st, gate)
    }

    #[tokio::test]
    async fn interleaved_ask_registration_preserves_exchange_order_and_session_after_failure() {
        use futures_util::FutureExt;
        let (_dir, st, gate) = gated_ask();
        let a = st.store.add_account(BackendKind::Claude, "Fixture", None).unwrap();
        let chat = st.store.create_chat("ask", "Session continuity").unwrap();
        let (sink, _) = collector();
        let send = |text: &str| ask_send(st.clone(), sink.clone(), Some(chat.id.clone()), text.to_owned(), vec![a.id.clone()]);

        // Freeze the first submission at the last await before
        // persistence. Poll the competing real send first on both sides of
        // the barrier. Neither a timer nor CLI scheduling decides the order.
        let registry = st.replies.lock().await;
        let mut older = Box::pin(send("first"));
        let mut newer = Box::pin(send("second"));
        let prompts = || st.store.messages(&chat.id).unwrap().into_iter()
            .filter(|m| m.speaker == "user").map(|m| (m.exchange, m.text)).collect::<Vec<_>>();
        assert!(older.as_mut().now_or_never().is_none());
        assert!(prompts().is_empty());
        assert!(newer.as_mut().now_or_never().is_none());
        assert!(prompts().is_empty());
        drop(registry);
        assert!(newer.as_mut().now_or_never().is_none());
        older.await.unwrap();
        newer.await.unwrap();
        assert_eq!(prompts(), [(0, "first".to_owned()), (1, "second".to_owned())]);

        let (mut first, session) = fake_turn(&gate, "first", "--session-id").await;
        let seat = st.store.seats(&chat.id).unwrap().remove(0);
        assert!(seat.session_id.is_none());
        assert_eq!(st.replies.lock().await.len(), 2);
        first.write_all(b"1").await.unwrap();
        let (mut second, resumed) = fake_turn(&gate, "second", "--resume").await;
        assert_eq!(resumed, session);
        second.write_all(b"0").await.unwrap();
        settle(&st, &chat.id).await;
        assert_eq!(st.store.seat(&seat.id).unwrap().session_id.as_ref(), Some(&session));
        send("third").await.unwrap();
        let (mut third, resumed) = fake_turn(&gate, "third", "--resume").await;
        assert_eq!(resumed, session);
        third.write_all(b"1").await.unwrap();
        settle(&st, &chat.id).await;
        let statuses: Vec<_> = st.store.messages(&chat.id).unwrap().into_iter()
            .filter(|m| m.speaker == "seat").map(|m| m.status).collect();
        assert_eq!(statuses, ["done", "failed", "done"]);
    }

    #[tokio::test]
    async fn interrupted_send_after_newer_success_never_replays_old_turn() {
        let (_dir, st, gate) = gated_ask();
        let db = &st.store;
        let a = db.add_account(BackendKind::Claude, "Fixture", None).unwrap();
        let chat = db.create_chat("ask", "Recovery").unwrap();
        let token = uuid::Uuid::new_v4().to_string();
        let original = Some(chat.id.clone());
        let target: Option<&crate::replies::Target> = None;
        let (sink, _) = collector();
        let retry = || ask_send_reply(st.clone(), sink.clone(), original.clone(),
            "first".into(), vec![a.id.clone()], target, Some(&token));

        // Simulate exit after commit but before the cancellation owner or
        // CLI exists. Restart cleanup must see the whole exchange.
        let receipt = {
            let attempt = crate::outgoing::Attempt::begin(Some(&token), ("ask", &original, "first", target)).unwrap();
            let (_, seats, _) = prepare_ask(&st, &attempt, original.clone(), "first", &[a.clone()], None).unwrap();
            format!("{}-{}", attempt.id, seats[0].id)
        };
        assert_eq!(db.mark_interrupted().unwrap(), 1);
        ask_send(st.clone(), sink.clone(), original.clone(), "second".into(), vec![a.id.clone()]).await.unwrap();
        let (mut cli, session) = fake_turn(&gate, "second", "--session-id").await;
        cli.write_all(b"1").await.unwrap();
        settle(&st, &chat.id).await;
        let before = db.messages(&chat.id).unwrap();
        assert_eq!(before[3].status, "done");
        assert_eq!(before[3].exchange, 1);
        assert_eq!(retry().await.unwrap().chat_id, chat.id);
        assert_eq!(db.messages(&chat.id).unwrap(), before);
        assert!(retry_reply(st.clone(), sink.clone(), receipt.clone()).await.is_err());
        assert!(st.replies.lock().await.is_empty());

        // Recreate the gap left by older versions. A retry repairs history
        // with a stopped receipt and leaves the successful session alone.
        db.conn().execute("DELETE FROM messages WHERE id=?1", [&receipt]).unwrap();
        retry().await.unwrap();
        let repaired = db.message(&receipt).unwrap();
        assert_eq!(repaired.status, "stopped");
        assert_eq!(repaired.exchange, 0);
        assert_eq!(db.seats(&chat.id).unwrap()[0].session_id.as_ref(), Some(&session));
        assert!(st.replies.lock().await.is_empty());
    }

    #[tokio::test]
    async fn conversion_and_submission_cannot_cross_the_reservation_boundary() {
        use futures_util::FutureExt;
        let (_dir, st, gate) = gated_ask();
        let db = &st.store;
        let chat = db.create_chat("ask", "Conversion").unwrap();
        let a = db.add_account(BackendKind::Claude, "One", None).unwrap();
        let b = db.add_account(BackendKind::Claude, "Two", None).unwrap();
        let seat = db.add_seat(&chat.id, &a.id, "claude", &a.name, "ask").unwrap();
        db.add_seat(&chat.id, &b.id, "claude", &b.name, "ask").unwrap();
        let (sink, _) = collector();
        let convert = || group_start(st.clone(), sink.clone(), chat.id.clone());
        let send = || ask_send(st.clone(), sink.clone(), Some(chat.id.clone()), "question".into(), vec![a.id.clone()]);

        let registry = st.replies.lock().await;
        let mut first = Box::pin(send());
        let mut conversion = Box::pin(convert());
        assert!(first.as_mut().now_or_never().is_none());
        assert!(conversion.as_mut().now_or_never().is_none());
        drop(registry);
        first.await.unwrap();
        assert!(conversion.await.unwrap_err().to_string().contains("Wait for the answers"));
        let (mut cli, _) = fake_turn(&gate, "question", "--session-id").await;
        cli.write_all(b"1").await.unwrap();
        settle(&st, &chat.id).await;

        let barrier = st.ask_turns.submission.lock().await;
        let mut conversion = Box::pin(convert());
        let mut late = Box::pin(send());
        assert!(conversion.as_mut().now_or_never().is_none());
        assert!(late.as_mut().now_or_never().is_none());
        drop(barrier);
        conversion.await.unwrap();
        assert!(late.await.is_err());
        assert!(db.begin_ask_run(&seat).is_err());
        assert_eq!(db.messages(&chat.id).unwrap().iter().filter(|m| m.speaker == "user").count(), 1);
        assert!(st.replies.lock().await.is_empty());
    }

    #[tokio::test]
    async fn ask_queue_is_fifo_per_seat_and_skips_cancelled_waiters() {
        use futures_util::FutureExt;
        let turns = AskTurns::default();
        let first = turns.queue("a").await;
        let cancelled = turns.queue("a");
        let second = turns.queue("a");
        let mut third = Box::pin(turns.queue("a"));
        assert!(turns.queue("b").now_or_never().is_some());
        drop(cancelled);
        drop(first);
        assert!(third.as_mut().now_or_never().is_none());
        let guard = second.await;
        drop(guard);
        drop(third.await);
    }

    #[tokio::test]
    async fn concurrent_retries_launch_one_fake_cli_and_only_owner_can_finish() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(dir.path());
        paths.ensure().unwrap();
        let mut settings = Settings::default();
        settings.index_auto = false;
        settings.parking_auto = false;
        settings.claude_path = format!("{}/../scripts/fixtures/ask-retry.py", env!("CARGO_MANIFEST_DIR"));
        let st = Arc::new(AppState::new(paths, Store::in_memory().unwrap(), settings));
        let db = &st.store;
        let a = db.add_account(BackendKind::Claude, "Fake", None).unwrap();
        let chat = db.create_chat("ask", "Retry").unwrap();
        let seat = db.add_seat(&chat.id, &a.id, "claude", "Fake", "ask").unwrap();
        db.reserve_ask_exchange("send-fixture", &chat.id, "You", "original", None, &[seat.clone()]).unwrap();
        let id = format!("send-fixture-{}", seat.id);
        let (tx, mut events) = tokio::sync::mpsc::unbounded_channel();
        let sink: Sink = Arc::new(move |_, v| { let _ = tx.send(v); });
        let retry = || retry_reply(st.clone(), sink.clone(), id.clone());
        // A new row may already exist before the initial sender registers.
        assert!(retry().await.is_err());
        assert!(st.replies.lock().await.is_empty());
        db.finish_message(&id, "old", "done", None, None).unwrap();

        // Start both real retry futures before either may claim the row.
        let gate = st.replies.lock().await;
        let (one, two, ()) = tokio::join!(biased; retry(), retry(), async move { drop(gate) });
        assert_ne!(one.is_ok(), two.is_ok());
        let owner = st.replies.lock().await[&id].clone();
        let wait_delta = async {
            while let Some(v) = events.recv().await {
                if v["kind"] == "delta" {
                    assert_eq!(v["text"], "original");
                    return;
                }
            }
            panic!("missing fake CLI delta");
        };
        tokio::time::timeout(Duration::from_secs(5), wait_delta).await.unwrap();
        assert!(retry().await.is_err());
        stop_reply(&st, &id).await.unwrap();
        settle(&st, &chat.id).await;
        assert_eq!(db.message(&id).unwrap().status, "stopped");
        assert_eq!(db.event_count(&seat.id), 1);

        // A delayed completion of the previous attempt cannot write a
        // result or remove the replacement's stop handle.
        retry().await.unwrap();
        assert!(finish_owned(&st, &id, &owner, || false).await.is_none());
        assert_eq!(db.message(&id).unwrap().status, "running");
        stop_reply(&st, &id).await.unwrap();
        settle(&st, &chat.id).await;
        assert_eq!(db.message(&id).unwrap().status, "stopped");
        assert!(st.replies.lock().await.is_empty());
    }

    #[test]
    fn simultaneous_ask_prompts_keep_distinct_exchanges_and_retry_their_own_text() {
        let root = std::path::Path::new("/run/media/system/NVME2TB/WAR/council-test");
        let st = AppState::new(Paths::under(root), Store::in_memory().unwrap(), Settings::default());
        let db = &st.store;
        let accounts = [db.add_account(BackendKind::Claude, "First", None).unwrap()];
        let chat = db.create_chat("ask", "Concurrent").unwrap();
        let tokens = [uuid::Uuid::new_v4().to_string(), uuid::Uuid::new_v4().to_string()];
        let send = |i: usize| {
            let text = ["alpha", "beta"][i];
            let attempt = crate::outgoing::Attempt::begin(Some(&tokens[i]), (&chat.id, text)).unwrap();
            let (_, seats, exchange) = prepare_ask(&st, &attempt, Some(chat.id.clone()), text, &accounts, None).unwrap();
            (attempt.id.clone(), seats.first().map(|s| s.id.clone()), exchange)
        };
        let gate = std::sync::Barrier::new(2);
        let post = |i| { gate.wait(); send(i) };
        let rows = std::thread::scope(|scope| {
            let a = scope.spawn(|| post(0));
            let b = scope.spawn(|| post(1));
            [a.join().unwrap(), b.join().unwrap()]
        });
        assert_eq!(db.seats(&chat.id).unwrap().len(), 1);
        assert_ne!(rows[0].2, rows[1].2);
        for (i, (id, seat, exchange)) in rows.iter().enumerate() {
            assert_eq!(send(i), (id.clone(), None, *exchange));
            let seat = seat.as_ref().unwrap();
            let answer = db.message(&format!("{id}-{seat}")).unwrap();
            assert_eq!(ask_retry_prompt(db, &answer).unwrap(), ["alpha", "beta"][i]);
        }
        assert_eq!(db.messages(&chat.id).unwrap().len(), 4);
        // Existing ambiguous exchanges still use their own receipt.
        db.conn().execute("UPDATE messages SET exchange=0 WHERE chat_id=?1", [&chat.id]).unwrap();
        for (i, (id, seat, _)) in rows.iter().enumerate() {
            let seat = seat.as_ref().unwrap();
            let mut answer = db.message(&format!("{id}-{seat}")).unwrap();
            assert_eq!(ask_retry_prompt(db, &answer).unwrap(), ["alpha", "beta"][i]);
            answer.id = "legacy".into();
            assert!(ask_retry_prompt(db, &answer).is_err());
        }
    }

    #[test]
    fn first_ask_recovers_route_seats_and_prompt_after_interrupted_writes() {
        let root = std::path::Path::new("/run/media/system/NVME2TB/WAR/council-test");
        let st = AppState::new(Paths::under(root), Store::in_memory().unwrap(), Settings::default());
        let db = &st.store;
        let accounts = [
            db.add_account(BackendKind::Claude, "One", None).unwrap(),
            db.add_account(BackendKind::Codex, "Two", None).unwrap(),
        ];
        let token = uuid::Uuid::new_v4().to_string();
        let prepare = |seats: &[Account]| {
            let attempt = crate::outgoing::Attempt::begin(Some(&token), "first ask").unwrap();
            prepare_ask(&st, &attempt, None, "hello", seats, None)
        };
        db.conn().execute_batch("
            CREATE TEMP TRIGGER fail_route BEFORE INSERT ON send_routes BEGIN SELECT RAISE(ABORT, 'route'); END;
            CREATE TEMP TRIGGER fail_seat BEFORE INSERT ON seats WHEN NEW.sort = 1 BEGIN SELECT RAISE(ABORT, 'seat'); END;
            CREATE TEMP TRIGGER fail_prompt BEFORE INSERT ON messages BEGIN SELECT RAISE(ABORT, 'prompt'); END;
        ").unwrap();
        assert!(prepare(&accounts).is_err());
        assert!(db.recent_chats(10).unwrap().is_empty());
        db.conn().execute_batch("DROP TRIGGER fail_route").unwrap();
        assert!(prepare(&accounts).is_err());
        let id = db.recent_chats(10).unwrap()[0].id.clone();
        assert_eq!(db.seats(&id).unwrap().len(), 1);
        assert!(prepare(&accounts[..1]).err().unwrap().to_string().contains("Recipients changed"));
        db.conn().execute_batch("DROP TRIGGER fail_seat").unwrap();
        assert!(prepare(&accounts).is_err());
        assert_eq!(db.seats(&id).unwrap().len(), 2);
        assert!(db.messages(&id).unwrap().is_empty());
        db.conn().execute_batch("DROP TRIGGER fail_prompt").unwrap();
        db.conn().execute_batch("CREATE TEMP TRIGGER fail_last BEFORE INSERT ON messages
            WHEN NEW.speaker='seat' AND NEW.label='Two' BEGIN SELECT RAISE(ABORT, 'receipt'); END;").unwrap();
        assert!(prepare(&accounts).is_err());
        assert!(db.messages(&id).unwrap().is_empty());
        db.conn().execute_batch("DROP TRIGGER fail_last").unwrap();
        for count in [2, 0] {
            let (chat, seats, exchange) = prepare(&accounts).unwrap();
            assert_eq!(chat.id, id);
            assert_eq!((seats.len(), exchange), (count, 0));
        }
        assert_eq!(db.recent_chats(10).unwrap().len(), 1);
        assert_eq!(db.messages(&id).unwrap().len(), 3);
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
        crate::projects::seat_control::stop_fixture(&st, &c.project_id).await;

        st.store.update_project(&p.id, &{ let mut i = crate::projects::project_input(&p); i.reviewer_account_id = None; i }).unwrap();
        assert!(project_group_start(st.clone(), sink, p.id.clone(), vec![]).await.unwrap_err().to_string().contains("two models"));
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
