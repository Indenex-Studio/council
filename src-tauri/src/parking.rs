//! Reading conversations after the fact, for two things at once (one short model call):
//! * the **index**: a one-line summary of each question or topic, with a category and tags, pointing
//!   at the message it starts at (every conversation: Ask, group chats, project chat, workers);
//! * the **parking lot** (project conversations only): ideas raised and then set aside: tangents,
//!   "later"s, questions dropped when the conversation moved on.
//!
//! It runs after a conversation turn ends (a worker or the coordinator goes idle, a group-chat round
//! or an Ask reply finishes), on the new messages since the last time (a cursor per conversation), at
//! most every 90 s per conversation and one at a time. It uses the project's coordinator account, or
//! for an Ask chat the account of its first seat. Settings → Workers switches either part off.

use crate::state::AppState;
use crate::store::{NewParked, NewTopic, ScanTarget};
use anyhow::{Context, Result};
use std::collections::HashSet;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

/// Don't scan the same conversation more often than this.
const MIN_GAP_MS: i64 = 90_000;
/// Too little new text to bother.
const MIN_CHARS: usize = 120;
const MAX_CHARS: usize = 24_000;
const DEFAULT_CATEGORIES: &str = "Gameplay, Combat, Economy, World, Quests, Art, Animation, Audio, UI, Networking, Server, Tools, Pipeline, Bugs, Performance, Design, Story, Planning, Business, Council, Other";

fn one_at_a_time() -> &'static tokio::sync::Mutex<()> {
    static M: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    M.get_or_init(|| tokio::sync::Mutex::new(()))
}
/// Conversations with a scan waiting, so bursts of triggers make one scan.
fn pending() -> &'static Mutex<HashSet<String>> {
    static P: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    P.get_or_init(|| Mutex::new(HashSet::new()))
}

struct Line {
    id: String,
    who: String,
    user: bool,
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
            .map(|i| Line { id: i.id, who: if i.label.is_empty() { i.kind.clone() } else { i.label }, user: i.kind == "user", text: i.text, at: i.created_at })
            .collect(),
        _ => st
            .store
            .messages(source_id)?
            .into_iter()
            .filter(|m| m.created_at > since && m.status == "done" && (m.speaker == "user" || m.seat_id.is_some()))
            .map(|m| Line { id: m.id, user: m.speaker == "user", who: m.label, text: m.text, at: m.created_at })
            .collect(),
    })
}

/// Scan a conversation in the background after `delay` (so replies that finish together make one scan).
pub fn trigger(st: &Arc<AppState>, project_id: Option<&str>, kind: &'static str, source_id: &str, delay: Duration) {
    let s = st.settings();
    if !s.index_auto && !(s.parking_auto && project_id.is_some()) {
        return;
    }
    let Ok(target) = st.store.scan_target(project_id, kind, source_id) else { return };
    if !pending().lock().unwrap_or_else(|p| p.into_inner()).insert(source_id.to_string()) {
        return;
    }
    let (st, id) = (st.clone(), source_id.to_string());
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(delay).await;
        pending().lock().unwrap_or_else(|p| p.into_inner()).remove(&id);
        if let Err(e) = scan_target(&st, target, false).await {
            eprintln!("council: reading conversation {id} for the index: {e:#}");
        }
    });
}

/// Returns (topics added, ideas parked).
pub async fn scan(st: &Arc<AppState>, project_id: Option<&str>, kind: &str, source_id: &str, force: bool) -> Result<(usize, usize)> {
    let target = st.store.scan_target(project_id, kind, source_id)?;
    scan_target(st, target, force).await
}

async fn scan_target(st: &Arc<AppState>, target: ScanTarget, force: bool) -> Result<(usize, usize)> {
    let _g = one_at_a_time().lock().await;
    st.store.check_scan(&target)?;
    let (project_id, kind, source_id) = (target.project.as_deref(), target.kind.as_str(), target.id.as_str());
    let settings = st.settings();
    let do_index = settings.index_auto || force;
    let do_park = project_id.is_some() && (settings.parking_auto || force);
    if !do_index && !do_park {
        return Ok((0, 0));
    }
    let (since, last_run) = st.store.park_scan(source_id)?.unwrap_or((0, 0));
    if !force && crate::store::now_ms() - last_run < MIN_GAP_MS {
        return Ok((0, 0));
    }
    let lines = new_lines(st, kind, source_id, since)?;
    let Some(last_at) = lines.iter().map(|l| l.at).max() else { return Ok((0, 0)) };
    let total: usize = lines.iter().map(|l| l.text.len()).sum();
    if total < MIN_CHARS {
        return Ok((0, 0));
    }
    let project = project_id.map(|p| st.store.project(p)).transpose()?;

    // Newest text first when cutting to size.
    let mut convo = String::new();
    for l in lines.iter().rev() {
        let t: String = l.text.chars().take(4000).collect();
        let block = format!("--- {}{}:\n{}\n", l.who, if l.user { " (the user)" } else { "" }, t.trim());
        if convo.len() + block.len() > MAX_CHARS {
            break;
        }
        convo.insert_str(0, &block);
    }
    let where_ = match kind {
        "thread" => st.store.thread(source_id).map(|t| if t.kind == "coordinator" { "the project chat with the coordinator".to_string() } else { format!("worker thread {} \"{}\"", t.number, t.title) }).unwrap_or_default(),
        _ => st.store.chat(source_id).map(|c| format!("the chat \"{}\"", c.title)).unwrap_or_else(|_| "a chat".into()),
    };
    let in_project = project.as_ref().map(|p| format!(" in the project \"{}\"", p.name)).unwrap_or_default();

    let mut asks = vec![];
    // An Ask chat still named after the start of its first message gets a real title.
    let retitle = kind == "chat"
        && st.store.chat(source_id).ok().is_some_and(|c| {
            c.kind == "ask" && st.store.messages(source_id).ok().and_then(|ms| ms.into_iter().find(|m| m.speaker == "user")).is_some_and(|m| crate::chats::title_from(&m.text) == c.title)
        });
    if retitle {
        asks.push("\"chat_title\": a short, specific title for this whole conversation (at most 60 characters; name the subject, not \"Question about…\")".to_string());
    }
    if do_index {
        let mut cats: Vec<String> = st.store.topic_categories()?.into_iter().take(25).map(|c| c.0).collect();
        if cats.len() < 6 {
            cats = DEFAULT_CATEGORIES.split(", ").map(String::from).collect();
        }
        let done = st.store.topic_titles(source_id)?;
        asks.push(format!(
            "\"topics\": an index entry for each distinct question or topic the user raised in this excerpt (usually one per question; merge follow-ups on the same thing). Each: \"title\": a one-line summary someone could scan later to find it (at most 90 characters, specific: name the system, feature or problem), \"category\": one of [{}] (or a new short one only if none fits), \"tags\": 1 to 4 lowercase topic words, \"quote\": a few exact words from the user's message where it starts. Skip greetings and trivial acknowledgements.{}",
            cats.join(", "),
            if done.is_empty() { String::new() } else { format!(" Already indexed for this conversation (don't repeat): {}.", done.join(" | ")) }
        ));
    }
    if do_park {
        let board: Vec<String> = st.store.parked(project_id.unwrap_or_default())?.into_iter().filter(|p| p.status != "dropped").take(80).map(|p| p.title).collect();
        asks.push(format!(
            "\"ideas\": side ideas for the project's parking lot: things that came up but were set aside, deferred (\"later\", \"park that\"), interrupted by a tangent, dropped when the conversation moved on, or a side path the assistant wandered into; include ideas the user mentioned in passing. Skip anything done or settled here, the current task's routine steps, and anything already on the board. Usually none or one or two, at most 5. Each: \"title\" (at most 80 characters), \"detail\" (one or two sentences: what and why), \"quote\" (a few exact words from the message it came from).{}",
            if board.is_empty() { String::new() } else { format!(" Already on the board: {}.", board.join(" | ")) }
        ));
    }
    let prompt = format!(
        "You keep a solo game developer's conversations easy to find again. Below is the newest part of {where_}{in_project}.\n\nReturn only a JSON object, no prose, with:\n- {}\n\nUse [] for a list with nothing in it.\n\nConversation:\n{convo}",
        asks.join("\n- ")
    );
    // Background scans must not fall back to another account on errors
    // or usage limits. The captured account owns this prompt.
    let account = &target.account;
    let now = crate::store::now_ms();
    if st.limits.lock().unwrap_or_else(|p| p.into_inner()).get(&account.id)
        .is_some_and(|l| l.limited && l.resets_at.map(|r| r > now).unwrap_or(true)) {
        return Ok((0, 0));
    }
    st.store.check_scan(&target)?;
    let mut spec = crate::chats::seat_spec(st, account, st.paths.new_scratch("quick")?).await?;
    spec.ephemeral = true;
    let (state, expected) = (st.clone(), target.clone());
    use crate::backends::turn::{run_checked, TurnStatus};
    let out = run_checked(
        &spec, &prompt, tokio_util::sync::CancellationToken::new(), Duration::from_secs(240),
        |_, _| {}, move || state.store.check_scan(&expected),
    ).await?;
    if out.status == TurnStatus::UsageLimit {
        crate::chats::set_limit(st, &st.sink(), &account.id, true, out.resets_at);
    }
    anyhow::ensure!(out.status == TurnStatus::Done, "Scan did not finish");
    let found = parse(&out.text).context("the model's answer wasn't the expected JSON")?;
    let title = found.chat_title.as_deref().filter(|_| retitle)
        .map(|t| t.trim().trim_matches('"').chars().take(80).collect::<String>())
        .filter(|t| !t.trim().is_empty());

    let find = |quote: &str, user_only: bool| -> Option<&Line> {
        let q = quote.trim().to_lowercase();
        if q.is_empty() {
            return None;
        }
        lines.iter().filter(|l| !user_only || l.user).find(|l| l.text.to_lowercase().contains(&q))
    };
    let mut topics = Vec::new();
    if do_index {
        for t in found.topics.iter().take(12) {
            let line = find(&t.quote, true).or_else(|| find(&t.quote, false)).or_else(|| lines.iter().find(|l| l.user));
            topics.push(NewTopic {
                project_id, source_kind: kind, source_id, item_id: line.map(|l| l.id.as_str()),
                title: &t.title, category: &t.category, tags: t.tags.clone(), at: line.map(|l| l.at).unwrap_or(last_at),
            });
        }
    }
    let mut ideas = Vec::new();
    if let (true, Some(pid)) = (do_park, project_id) {
        for i in found.ideas.iter().take(5) {
            ideas.push(NewParked {
                project_id: pid, title: &i.title, detail: &i.detail, source_kind: Some(kind), source_id: Some(source_id),
                source_item: find(&i.quote, false).map(|l| l.id.as_str()), by_label: "Caught automatically",
            });
        }
    }
    let (topics, ideas) = st.store.commit_scan(&target, title.as_deref(), topics, ideas, last_at)?;
    if title.is_some() {
        crate::chats::emit_raw(st, "chat-event", serde_json::json!({"kind": "changed", "chat_id": source_id}));
    }
    if let Some(pid) = project_id.filter(|_| ideas > 0) {
        changed(st, pid);
    }
    if topics > 0 {
        crate::chats::emit_raw(st, "index-changed", serde_json::json!({}));
    }
    Ok((topics, ideas))
}

pub fn changed(st: &AppState, project_id: &str) {
    crate::chats::emit_raw(st, "parked-changed", serde_json::json!({"project_id": project_id}));
}

#[derive(serde::Deserialize, Default)]
struct Found {
    #[serde(default)]
    topics: Vec<TopicOut>,
    #[serde(default)]
    ideas: Vec<Idea>,
    #[serde(default)]
    chat_title: Option<String>,
}

#[derive(serde::Deserialize)]
struct TopicOut {
    title: String,
    #[serde(default)]
    category: String,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    quote: String,
}

#[derive(serde::Deserialize)]
struct Idea {
    title: String,
    #[serde(default)]
    detail: String,
    #[serde(default)]
    quote: String,
}

/// The JSON object, even with a code fence or a sentence around it.
fn parse(s: &str) -> Option<Found> {
    let a = s.find('{')?;
    let b = s.rfind('}')?;
    let mut f: Found = serde_json::from_str(s.get(a..=b)?).ok()?;
    f.topics.retain(|t| !t.title.trim().is_empty());
    f.ideas.retain(|i| !i.title.trim().is_empty());
    Some(f)
}

/// Read the project's recent conversations now (the parking lot's "Look for side ideas" button).
pub async fn scan_project(st: &Arc<AppState>, project_id: &str) -> Result<usize> {
    let mut n = 0;
    let threads = st.store.threads(Some(project_id))?;
    for t in threads.iter().filter(|t| t.kind == "coordinator" || t.kind == "worker").take(30) {
        n += scan(st, Some(project_id), "thread", &t.id, true).await.map(|r| r.1).unwrap_or(0);
    }
    let queued: Vec<_> = st.store.project_group_chats(project_id)?.iter().take(10)
        .filter_map(|c| st.store.scan_target(Some(project_id), "chat", &c.id).ok()).collect();
    for target in queued {
        n += scan_target(st, target, true).await.map(|r| r.1).unwrap_or(0);
    }
    Ok(n)
}

/// Index conversations that haven't been read yet (the index's "Index older conversations"):
/// up to `limit` of the most recent. Returns topics added.
pub async fn backfill(st: &Arc<AppState>, limit: usize) -> Result<usize> {
    let mut todo: Vec<(i64, Option<String>, &'static str, String)> = vec![];
    for c in st.store.recent_chats(200)? {
        if c.kind != "project" {
            todo.push((c.updated_at, c.project_id.clone(), "chat", c.id));
        }
    }
    for t in st.store.threads(None)? {
        if t.kind == "coordinator" || t.kind == "worker" {
            todo.push((t.updated_at.unwrap_or(0), Some(t.project_id.clone()), "thread", t.id));
        }
    }
    todo.retain(|(_, _, _, id)| st.store.park_scan(id).ok().flatten().is_none());
    todo.sort_by(|a, b| b.0.cmp(&a.0));
    let mut n = 0;
    let queued: Vec<_> = todo.into_iter().take(limit)
        .filter_map(|(_, p, kind, id)| st.store.scan_target(p.as_deref(), kind, &id).ok()).collect();
    for target in queued {
        let id = target.id.clone();
        match scan_target(st, target, true).await {
            Ok((t, _)) => n += t,
            Err(e) => eprintln!("council: indexing {id}: {e:#}"),
        }
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fenced_json() {
        let v = parse("Here you go:\n```json\n{\"topics\": [{\"title\": \"Loot rarity rolls\", \"category\": \"Economy\", \"tags\": [\"loot\"], \"quote\": \"how should loot\"}], \"ideas\": [{\"title\": \"Day/night cycle\", \"detail\": \"later\", \"quote\": \"maybe a day night\"}]}\n```").unwrap();
        assert_eq!(v.topics.len(), 1);
        assert_eq!(v.ideas[0].title, "Day/night cycle");
        let only = parse("{\"topics\": []}").unwrap();
        assert!(only.topics.is_empty() && only.ideas.is_empty());
        assert!(parse("nothing").is_none());
    }
}
