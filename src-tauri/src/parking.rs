//! The parking lot's automatic capture. After a conversation turn ends (a worker or the coordinator
//! goes idle, a group-chat round finishes), Council reads what's new in that conversation and asks a
//! model, once, on the coordinator's account, for ideas that were raised and then set aside: tangents,
//! "later"s, questions that got dropped when the conversation moved on. They land on the project's
//! parking lot, each pointing at the message it came from. Duplicates of cards already on the board
//! are skipped. Settings → Workers → "Catch side ideas" turns it off.

use crate::state::AppState;
use crate::store::NewParked;
use anyhow::{Context, Result};
use std::sync::Arc;
use std::time::Duration;

/// Don't scan the same conversation more often than this.
const MIN_GAP_MS: i64 = 90_000;
/// Too little new text to bother.
const MIN_CHARS: usize = 300;
const MAX_CHARS: usize = 24_000;

fn one_at_a_time() -> &'static tokio::sync::Mutex<()> {
    static M: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
    M.get_or_init(|| tokio::sync::Mutex::new(()))
}

struct Line {
    id: String,
    who: String,
    text: String,
    at: i64,
}

fn new_lines(st: &AppState, kind: &str, source_id: &str, since: i64) -> Result<Vec<Line>> {
    Ok(match kind {
        "thread" => st
            .store
            .items(source_id, Some(since + 1))?
            .into_iter()
            .filter(|i| i.kind == "user" || i.kind == "assistant")
            .map(|i| Line { id: i.id, who: if i.label.is_empty() { i.kind.clone() } else { i.label }, text: i.text, at: i.created_at })
            .collect(),
        _ => st
            .store
            .messages(source_id)?
            .into_iter()
            .filter(|m| m.created_at > since && m.status == "done" && (m.speaker == "user" || m.seat_id.is_some()))
            .map(|m| Line { id: m.id, who: m.label, text: m.text, at: m.created_at })
            .collect(),
    })
}

/// Scan a conversation in the background, if automatic capture is on.
pub fn trigger(st: &Arc<AppState>, project_id: &str, kind: &'static str, source_id: &str) {
    if !st.settings().parking_auto {
        return;
    }
    let (st, p, s) = (st.clone(), project_id.to_string(), source_id.to_string());
    tauri::async_runtime::spawn(async move {
        if let Err(e) = scan(&st, &p, kind, &s, false).await {
            eprintln!("council: parking lot scan of {s}: {e:#}");
        }
    });
}

/// Returns how many cards were added.
pub async fn scan(st: &Arc<AppState>, project_id: &str, kind: &str, source_id: &str, force: bool) -> Result<usize> {
    let _g = one_at_a_time().lock().await;
    let (since, last_run) = st.store.park_scan(source_id)?.unwrap_or((0, 0));
    if !force && crate::store::now_ms() - last_run < MIN_GAP_MS {
        return Ok(0);
    }
    let lines = new_lines(st, kind, source_id, since)?;
    let Some(last_at) = lines.iter().map(|l| l.at).max() else { return Ok(0) };
    let total: usize = lines.iter().map(|l| l.text.len()).sum();
    if total < MIN_CHARS {
        return Ok(0);
    }
    let project = st.store.project(project_id)?;
    let Some(account_id) = project.coordinator_account_id.clone() else { return Ok(0) };
    let account = st.store.account(&account_id)?;

    // Newest text first when cutting to size.
    let mut convo = String::new();
    for l in lines.iter().rev() {
        let t: String = l.text.chars().take(4000).collect();
        let block = format!("--- {}:\n{}\n", l.who, t.trim());
        if convo.len() + block.len() > MAX_CHARS {
            break;
        }
        convo.insert_str(0, &block);
    }
    let board: Vec<String> = st.store.parked(project_id)?.into_iter().filter(|p| p.status != "dropped").take(80).map(|p| format!("- {}", p.title)).collect();
    let where_ = match kind {
        "thread" => st.store.thread(source_id).map(|t| if t.kind == "coordinator" { "the project chat with the coordinator".to_string() } else { format!("worker thread {} \"{}\"", t.number, t.title) }).unwrap_or_default(),
        _ => "a group chat".into(),
    };
    let prompt = format!(
        "You keep a parking lot for a solo game developer so that side ideas never get lost. Below is the newest part of {where_} in the project \"{}\".\n\n\
         List ideas, questions or tasks that came up but were set aside: deferred (\"later\", \"park that\", \"another time\"), interrupted by a tangent, dropped when the conversation moved on, or a side path the assistant wandered into. Include ideas the user mentioned in passing.\n\
         Skip: anything done or settled in this excerpt, the current task's own routine steps, and anything already on the board.\n\
         Usually there are none or one or two.\n\n\
         Already on the board:\n{}\n\n\
         Conversation:\n{convo}\n\n\
         Reply with only JSON, no prose: [{{\"title\": \"short phrase, at most 80 characters\", \"detail\": \"one or two sentences of context: what and why it matters\", \"quote\": \"a few exact words from the message it came from\"}}], at most 5 items; [] if nothing.",
        project.name,
        if board.is_empty() { "(empty)".to_string() } else { board.join("\n") }
    );
    let dir = st.paths.new_scratch("parking")?;
    let mut spec = crate::chats::seat_spec(st, &account, dir).await?;
    spec.ephemeral = true;
    let out = crate::backends::turn::run(&spec, &prompt, tokio_util::sync::CancellationToken::new(), Duration::from_secs(240), |_, _| {}).await?;
    anyhow::ensure!(out.status == crate::backends::turn::TurnStatus::Done, "{}", out.message.unwrap_or_else(|| "no answer".into()));
    let ideas = parse(&out.text).context("the model's answer wasn't the expected list")?;
    let mut added = 0;
    for i in ideas.into_iter().take(5) {
        let q = i.quote.to_lowercase();
        let item = (!q.trim().is_empty()).then(|| lines.iter().rev().find(|l| l.text.to_lowercase().contains(q.trim()))).flatten().map(|l| l.id.clone());
        if st
            .store
            .add_parked(NewParked { project_id, title: &i.title, detail: &i.detail, source_kind: Some(if kind == "thread" { "thread" } else { "chat" }), source_id: Some(source_id), source_item: item.as_deref(), by_label: "Caught automatically" })?
            .is_some()
        {
            added += 1;
        }
    }
    st.store.set_park_scan(source_id, last_at)?;
    if added > 0 {
        changed(st, project_id);
    }
    Ok(added)
}

pub fn changed(st: &AppState, project_id: &str) {
    crate::chats::emit_raw(st, "parked-changed", serde_json::json!({"project_id": project_id}));
}

#[derive(serde::Deserialize)]
struct Idea {
    title: String,
    #[serde(default)]
    detail: String,
    #[serde(default)]
    quote: String,
}

/// The JSON list, even with a code fence or a sentence around it.
fn parse(s: &str) -> Option<Vec<Idea>> {
    let a = s.find('[')?;
    let b = s.rfind(']')?;
    let v: Vec<Idea> = serde_json::from_str(s.get(a..=b)?).ok()?;
    Some(v.into_iter().filter(|i| !i.title.trim().is_empty()).collect())
}

/// Scan the project's recent conversations now (the board's "Look for side ideas" button).
pub async fn scan_project(st: &Arc<AppState>, project_id: &str) -> Result<usize> {
    let mut n = 0;
    let threads = st.store.threads(Some(project_id))?;
    for t in threads.iter().filter(|t| t.kind == "coordinator" || t.kind == "worker").take(30) {
        n += scan(st, project_id, "thread", &t.id, true).await.unwrap_or(0);
    }
    for c in st.store.project_group_chats(project_id).unwrap_or_default().iter().take(10) {
        n += scan(st, project_id, "chat", &c.id, true).await.unwrap_or(0);
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fenced_json() {
        let v = parse("Here you go:\n```json\n[{\"title\": \"Day/night cycle\", \"detail\": \"later\", \"quote\": \"maybe a day night\"}]\n```").unwrap();
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].title, "Day/night cycle");
        assert!(parse("[]").unwrap().is_empty());
        assert!(parse("nothing").is_none());
    }
}
