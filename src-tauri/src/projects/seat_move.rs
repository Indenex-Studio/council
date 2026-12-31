//! A coordinator whose account is out of usage goes on with an account that has some left.
//!
//! Its session can't move, so the new one starts with a summary of the project chat (`Handover`). A
//! line that says so waits like any other note for the coordinator, ahead of the others, until the new
//! session works (`coordinator::settle_summary`). So a restart or a failed start doesn't lose it. The account it moves to
//! becomes the project's coordinator account, as if the user had picked it in Seats. It stays there
//! until that one runs out too. With no account left it keeps its session and waits, and the
//! project chat says so (`Out`).
use super::{coordinator, status, Sink, Thread};
use crate::backends::Account;
use crate::state::AppState;
use crate::store::Item;
use anyhow::Result;
use serde::Serialize;
use std::sync::Arc;

/// How the waiting line starts. It is found again by this, also after a restart.
const OPENING: &str = "[Council] You are taking over as this project's coordinator from ";
/// How much of the chat the summary carries, in characters, newest first.
const CHAT_CHARS: usize = 24_000;
const USER_CHARS: usize = 6_000;
const REPLY_CHARS: usize = 1_500;
/// What happened since the user's last message: this many notes and tool calls.
const RECENT: usize = 25;

/// The coordinator has no usage left and no account to move to.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Out {
    /// When the first account it could use has usage again (unix ms), if that is known.
    pub until: Option<i64>,
    /// The project is paused, so the coordinator also waits for the user to resume it.
    pub paused: bool,
}

pub(super) fn is_summary(text: &str) -> bool {
    text.starts_with(OPENING)
}

/// Not in a turn, on an account without usage.
pub(super) fn spent(st: &AppState, c: &Thread) -> bool {
    c.kind == "coordinator" && !status::RUNNING.contains(&c.status.as_str())
        && c.account_id.as_deref().is_some_and(|a| crate::chats::exhausted(st, a))
}

/// The accounts the coordinator may run on besides its own, best first: its own provider before the
/// other, and the second seat's account last. A model chosen for it means nothing to the other provider.
fn others(st: &AppState, c: &Thread) -> Result<Vec<Account>> {
    let reviewer = st.store.project(&c.project_id)?.reviewer_account_id;
    let mut all: Vec<Account> = st.store.accounts()?.into_iter()
        .filter(|a| c.account_id.as_deref() != Some(&a.id))
        // Routing policies and pinned accounts hold here as for any other start.
        .filter(|a| crate::orchestration::launch(&st.store, &st.settings(), a, Some(&c.project_id), Some(&c.id), model_on(c, a), None).is_ok())
        .collect();
    all.sort_by_key(|a| (reviewer.as_deref() == Some(&a.id), a.kind.as_str() != c.backend));
    Ok(all)
}

fn model_on<'a>(c: &'a Thread, a: &Account) -> Option<&'a str> {
    c.model.as_deref().filter(|_| a.kind.as_str() == c.backend)
}

/// What the project chat shows while nothing can take the coordinator's next turn.
pub(super) fn out(st: &AppState, c: &Thread) -> Option<Out> {
    if !spent(st, c) {
        return None;
    }
    let passed = coordinator::passed_over(st, &c.project_id);
    let others: Vec<Account> = others(st, c).unwrap_or_default().into_iter().filter(|a| !passed.contains(&a.id)).collect();
    if others.iter().any(|a| !crate::chats::nearly_out(st, &a.id)) {
        return None;
    }
    let own = c.account_id.as_deref().and_then(|a| crate::chats::usage_back(st, a, 0.));
    let until = others.iter().filter_map(|a| crate::chats::usage_back(st, &a.id, crate::orchestration::NEARLY_OUT_PCT)).chain(own).min();
    Some(Out { until, paused: super::pause::is(st, &c.project_id) })
}

/// Give the coordinator an account with usage left. False when there is none, or when somebody else
/// changed the coordinator meanwhile. Its summary then waits for `coordinator::wake`.
pub(super) async fn go(st: &Arc<AppState>, sink: &Sink, c: &Thread) -> Result<bool> {
    let Some(from) = c.account_id.clone().filter(|_| spent(st, c)) else { return Ok(false) };
    let mut to = None;
    let mut passed = vec![];
    for a in others(st, c)?.into_iter().filter(|a| !crate::chats::nearly_out(st, &a.id)) {
        if crate::signin::may_take_work(st, &a).await {
            to = Some(a);
            break;
        }
        passed.push(a.id);
    }
    coordinator::pass_over(st, &c.project_id, passed);
    let Some(to) = to else { return Ok(false) };
    {
        // Messages are sent under this lock, so none goes to the old process after this.
        let workers = st.workers.lock().await;
        let now = st.store.thread(&c.id)?;
        if now.generation != c.generation || now.account_id != c.account_id || !spent(st, &now) {
            return Ok(false);
        }
        // If Council closes before the move is done, this says at the next start that it has to go on.
        coordinator::hold_limit_over(st, &now);
        if let Some(entry) = workers.get(&c.id) {
            let _ = entry.send_for_generation(c.generation, super::worker::Cmd::Stop);
        }
    }
    super::wait_stopped(st, &c.id, super::STOP_CONFIRM).await?;
    let old = st.store.account(&from).map(|a| a.name).unwrap_or_else(|_| "another account".into());
    let text = format!(
        "{OPENING}{old}. That account is out of usage and its session can't be moved, so this is what you need to go on. \
         Its workers, reviews, queue, follow-ups and Knowledge are all still there and are yours now.{}",
        if c.status == "usage_limit" { " Its last turn was cut off in the middle." } else { "" }
    );
    {
        let workers = st.workers.lock().await;
        if workers.contains_key(&c.id) {
            return Ok(false);
        }
        let Some(seq) = st.store.move_coordinator(c, &to, model_on(c, &to), &text, coordinator::LIMIT_OVER)? else { return Ok(false) };
        coordinator::moved(st, &c.project_id, seq, text);
    }
    let said = format!("{old} is out of usage, so Council moved the coordinator to {}. It goes on there with a summary of this chat. Workers aren't stopped by this.", to.name);
    eprintln!("council: the coordinator of project {} moved to another account: its own is out of usage", c.project_id);
    super::note(st, sink, &c.id, &said);
    coordinator::notify_desktop(st, "Coordinator moved to another account", &said);
    // The chat page and the Seats list go by the project's account.
    sink("projects-changed", serde_json::json!({}));
    Ok(true)
}

fn cut(text: &str, max: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= max { text.to_string() } else { format!("{} [cut off here]", text.chars().take(max).collect::<String>()) }
}

/// What a session that wasn't there reads: the project chat and what went on since. Written from
/// the timeline without a model, only as it is sent, so it is right after a failed start too.
pub(super) struct Handover {
    pub text: String,
    /// The pictures of the user's last message.
    pub images: Vec<std::path::PathBuf>,
}

impl Handover {
    pub(super) fn read(st: &AppState, c: &Thread) -> Result<Self> {
        let mut items = st.store.items(&c.id, None)?;
        // The user was told that these didn't go through, and may send them again.
        items.retain(|i| !(i.kind == "user" && i.status.as_deref() == Some("failed")));
        let ids: Vec<String> = items.iter().rfind(|i| i.kind == "user").and_then(|i| i.data.as_ref())
            .and_then(|d| serde_json::from_value(d["images"].clone()).ok()).unwrap_or_default();
        let images = crate::visuals::attachment_paths(&st.paths.data, &ids).unwrap_or_default();
        Ok(Self { text: summary(st, c, &items)?, images })
    }
}

fn summary(st: &AppState, c: &Thread, items: &[Item]) -> Result<String> {
    let mut s = "\n\nThe project chat so far, oldest first (you are \"Coordinator\"):\n".to_string();
    let mut left = CHAT_CHARS;
    let mut lines = vec![];
    for i in items.iter().rev().filter(|i| matches!(i.kind.as_str(), "user" | "assistant")) {
        let user = i.kind == "user";
        let mut line = format!("{}: {}", if user { i.label.as_str() } else { "Coordinator" }, cut(&i.text, if user { USER_CHARS } else { REPLY_CHARS }));
        let files = coordinator::sent_files(i);
        if !files.is_empty() {
            line.push_str(&format!(" [with the text file {}, which isn't in this summary: ask for it again if you need it]", files.join(", ")));
        }
        if i.data.as_ref().is_some_and(|d| d["images"].as_array().is_some_and(|v| !v.is_empty())) {
            line.push_str(" [with pictures]");
        }
        let size = line.chars().count();
        if size > left {
            lines.push("(Earlier messages are left out.)".into());
            break;
        }
        left -= size;
        lines.push(line);
    }
    s.push_str(&lines.into_iter().rev().map(|l| format!("- {l}\n")).collect::<String>());
    let since = items.iter().rposition(|i| i.kind == "user").unwrap_or(0);
    let recent: Vec<&Item> = items[since..].iter().filter(|i| matches!(i.kind.as_str(), "note" | "tool")).collect();
    if !recent.is_empty() {
        s.push_str("\nCouncil's notes and your tool calls since the user's last message, oldest first:\n");
        for i in &recent[recent.len().saturating_sub(RECENT)..] {
            s.push_str(&match i.kind.as_str() {
                "tool" => format!("- tool call: {} [{}]\n", cut(&i.text, 200), i.status.as_deref().unwrap_or("unknown")),
                _ => format!("- {}\n", cut(&i.text, 600)),
            });
        }
    }
    let asked: Vec<String> = st.store.decisions(&c.project_id)?.iter()
        .filter(|d| d.thread_id == c.id && d.answer.is_none()).map(|d| format!("- {}\n", cut(&d.question, 300))).collect();
    if !asked.is_empty() {
        s.push_str(&format!("\nQuestions the user still has open. The answers come to you, so don't ask again:\n{}", asked.concat()));
    }
    s.push_str("\nCheck where the work stands (list_workers), then go on. What is listed above as done stands: don't do it twice.");
    s.push_str(" If the user's last message has no full answer above, answer it.");
    Ok(s)
}
