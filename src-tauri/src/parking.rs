//! Reading conversations after the fact, for two things at once (one short model call):
//! * the **index**: a one-line summary of each question or topic, with a category and tags, pointing
//!   at the message it starts at (every conversation: Ask, group chats, project chat, workers);
//! * the **parking lot** (project conversations only): ideas raised and then set aside: tangents,
//!   "later"s, questions dropped when the conversation moved on. Only what the user said themselves
//!   counts: agents working on their own raise side issues all day, and have `park_idea` for the ones
//!   that matter.
//!
//! It runs after a conversation turn ends (a worker or the coordinator goes idle, a group-chat round
//! or an Ask reply finishes), on the new messages since the last time (a cursor per conversation), at
//! most every 90 s per conversation and one at a time. It uses the project's coordinator account, or
//! for an Ask chat the account of its first seat. Settings → Workers switches either part off.

use crate::state::AppState;
use crate::store::{NewParked, NewTopic};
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

/// Side ideas from one reading, at most.
const MAX_IDEAS: usize = 2;
/// Titles already on the board that the model gets to see.
const BOARD_SHOWN: usize = 80;

struct Line {
    id: String,
    who: String,
    /// Sent to the agent. In a worker's thread that is mostly the coordinator.
    user: bool,
    /// Written by the person using Council.
    person: bool,
    text: String,
    at: i64,
}

fn new_lines(st: &AppState, kind: &str, source_id: &str, since: i64) -> Result<Vec<Line>> {
    let me = st.settings().user_name;
    Ok(match kind {
        "thread" => st
            .store
            .items(source_id, Some(since + 1))?
            .into_iter()
            .filter(|i| i.kind == "user" || i.kind == "assistant")
            .map(|i| Line { id: i.id, person: i.kind == "user" && (i.label == me || i.label == "You" || i.label == "User"), who: if i.label.is_empty() { i.kind.clone() } else { i.label }, user: i.kind == "user", text: i.text, at: i.created_at })
            .collect(),
        _ => st
            .store
            .messages(source_id)?
            .into_iter()
            .filter(|m| m.created_at > since && m.status == "done" && (m.speaker == "user" || m.seat_id.is_some()))
            .map(|m| Line { id: m.id, person: m.speaker == "user", user: m.speaker == "user", who: m.label, text: m.text, at: m.created_at })
            .collect(),
    })
}

/// The conversation in order, cut to size. What the person wrote goes in first: it opens a turn, so in a
/// long one it would be the first to go. Then the newest of the rest.
fn excerpt(lines: &[Line]) -> String {
    let block = |l: &Line| {
        let t: String = l.text.chars().take(4000).collect();
        format!("--- {}{}:\n{}\n", l.who, if l.user { " (the user)" } else { "" }, t.trim())
    };
    let mut blocks: Vec<Option<String>> = lines.iter().map(|_| None).collect();
    let mut left = MAX_CHARS;
    for person in [true, false] {
        for (i, l) in lines.iter().enumerate().rev().filter(|(_, l)| l.person == person) {
            let b = block(l);
            if b.len() > left {
                break;
            }
            left -= b.len();
            blocks[i] = Some(b);
        }
    }
    blocks.into_iter().flatten().collect()
}

/// Lowercase letters and digits, so a quote still matches when its spacing or punctuation differs.
fn plain(s: &str) -> String {
    s.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect()
}

/// The words that say what a title is about, plurals taken off.
fn key_words(s: &str) -> HashSet<String> {
    const FILLER: &[&str] = &["a", "an", "as", "at", "be", "by", "do", "in", "is", "it", "of", "on", "or", "s", "so", "t", "to", "we", "add", "and", "are", "for", "from", "have", "into", "its", "make", "more", "new", "that", "the", "this", "try", "use", "when", "with"];
    s.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty() && !FILLER.contains(w))
        .map(|w| match w.strip_suffix("ies") {
            Some(stem) => format!("{stem}y"),
            None if w.ends_with("ss") || w.len() < 4 => w.to_string(),
            None => w.strip_suffix('s').unwrap_or(w).to_string(),
        })
        .collect()
}

/// The same idea in nearly the same words. Strict, because a wrong yes loses an idea without a trace:
/// each has to say everything the other says, or nothing but one longer word more. "Music for the desert
/// zone" isn't "Music for the forest zone", and a short word or a number that only one of them has (2D and
/// 3D, AI, act 2) makes it another idea.
fn same_idea(a: &HashSet<String>, b: &HashSet<String>) -> bool {
    let shared = a.intersection(b).count();
    let telling = |w: &String| w.chars().count() < 3 || w.chars().any(|c| c.is_ascii_digit());
    !a.symmetric_difference(b).any(telling) && shared >= 2 && shared == a.len().min(b.len()) && shared * 5 >= a.len().max(b.len()) * 4
}

/// The board's titles that have most to do with this conversation, then the newest. A board can hold
/// thousands, and the model only needs the ones it might repeat.
fn board_near<'a>(board: &'a [String], convo: &str) -> Vec<&'a str> {
    let said = key_words(convo);
    let mut near: Vec<(usize, &str)> = board.iter().map(|t| (key_words(t).intersection(&said).count(), t.as_str())).collect();
    near.sort_by_key(|(n, _)| std::cmp::Reverse(*n));
    near.into_iter().take(BOARD_SHOWN).map(|(_, t)| t).collect()
}

/// The ideas worth a card, each with the message it came from: in the user's own words, and not on the
/// board in any column, dropped ones included.
fn worth_parking(found: Vec<Idea>, lines: &[Line], board: &[String]) -> Vec<(Idea, String)> {
    let mut known: Vec<_> = board.iter().map(|t| key_words(t)).collect();
    let mut keep = vec![];
    for i in found {
        let quote = plain(&i.quote);
        // Shorter than this turns up anywhere.
        if quote.chars().count() < 8 {
            continue;
        }
        let Some(line) = lines.iter().find(|l| l.person && plain(&l.text).contains(&quote)) else { continue };
        let words = key_words(&i.title);
        if known.iter().any(|k| same_idea(k, &words)) {
            continue;
        }
        known.push(words);
        keep.push((i, line.id.clone()));
        if keep.len() == MAX_IDEAS {
            break;
        }
    }
    keep
}

/// Scan a conversation in the background after `delay` (so replies that finish together make one scan).
pub fn trigger(st: &Arc<AppState>, project_id: Option<&str>, kind: &'static str, source_id: &str, delay: Duration) {
    // What the user asks the assistant is about projects, not one of its own.
    if project_id.is_some_and(crate::assistant::is) {
        return;
    }
    let s = st.settings();
    if !s.index_auto && !(s.parking_auto && project_id.is_some()) {
        return;
    }
    if !pending().lock().unwrap_or_else(|p| p.into_inner()).insert(source_id.to_string()) {
        return;
    }
    let (st, p, id) = (st.clone(), project_id.map(String::from), source_id.to_string());
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(delay).await;
        pending().lock().unwrap_or_else(|p| p.into_inner()).remove(&id);
        if let Err(e) = scan(&st, p.as_deref(), kind, &id, false).await {
            eprintln!("council: reading conversation {id} for the index: {e:#}");
        }
    });
}

/// Returns (topics added, ideas parked).
pub async fn scan(st: &Arc<AppState>, project_id: Option<&str>, kind: &str, source_id: &str, force: bool) -> Result<(usize, usize)> {
    let _g = one_at_a_time().lock().await;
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
    let do_park = do_park && lines.iter().any(|l| l.person);
    if !do_index && !do_park {
        return Ok((0, 0));
    }
    let project = project_id.and_then(|p| st.store.project(p).ok());
    let account_id = project
        .as_ref()
        .and_then(|p| p.coordinator_account_id.clone())
        .or_else(|| (kind == "chat").then(|| st.store.seats(source_id).ok().and_then(|s| s.first().map(|s| s.account_id.clone()))).flatten())
        .or_else(|| st.store.accounts().ok().and_then(|a| a.first().map(|a| a.id.clone())));
    let Some(account_id) = account_id else { return Ok((0, 0)) };

    let convo = excerpt(&lines);
    let where_ = match kind {
        "thread" => st.store.thread(source_id).map(|t| if t.kind == "coordinator" { "the project chat with the coordinator".to_string() } else { format!("worker thread {} \"{}\"", t.number, t.title) }).unwrap_or_default(),
        _ => st.store.chat(source_id).map(|c| format!("the chat \"{}\"", c.title)).unwrap_or_else(|_| "a chat".into()),
    };
    let in_project = project.as_ref().map(|p| format!(" in the project \"{}\"", p.name)).unwrap_or_default();

    // Every column counts, dropped too: an idea that was turned down shouldn't come back.
    let board: Vec<String> = match (do_park, project_id) {
        (true, Some(p)) => st.store.parked(p)?.into_iter().map(|p| p.title).collect(),
        _ => vec![],
    };
    let me = settings.user_name.trim();
    let me = if me.is_empty() { "You" } else { me };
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
        let near = board_near(&board, &convo);
        asks.push(format!(
            "\"ideas\": side ideas for the project's parking lot. Only what {me} (the person) raised in their own words and then left: put off (\"later\", \"park that\"), or mentioned in passing and never picked up. Each must be something {me} would want to come back to weeks from now. Never include: anything only the assistant, the coordinator or another agent brought up; anything asked for, started, done, answered or settled here; steps, bugs, checks or follow-ups of the current task; status, reviews, tests, branches or releases; and anything already on the board, in other words too. Nearly always there are none, so when unsure leave it out; at most {MAX_IDEAS}. Each: \"title\" (at most 80 characters), \"detail\" (one or two sentences: what and why), \"quote\" (4 to 12 exact words in a row from {me}'s message that raised it).{}",
            if near.is_empty() { String::new() } else { format!(" Already on the board: {}.", near.join(" | ")) }
        ));
    }
    let prompt = format!(
        "You keep a solo game developer's conversations easy to find again. Below is the newest part of {where_}{in_project}.\n\nReturn only a JSON object, no prose, with:\n- {}\n\nUse [] for a list with nothing in it.\n\nConversation:\n{convo}",
        asks.join("\n- ")
    );
    let (text, _) = crate::knowledge::quick_any(st, Some(&account_id), &prompt, Duration::from_secs(240)).await?;
    let found = parse(&text).context("the model's answer wasn't the expected JSON")?;
    if retitle {
        if let Some(t) = found.chat_title.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
            let t: String = t.trim_matches('"').chars().take(80).collect();
            if st.store.rename_chat(source_id, &t).is_ok() {
                crate::chats::emit_raw(st, "chat-event", serde_json::json!({"kind": "changed", "chat_id": source_id}));
            }
        }
    }

    let find = |quote: &str, user_only: bool| -> Option<&Line> {
        let q = quote.trim().to_lowercase();
        if q.is_empty() {
            return None;
        }
        lines.iter().filter(|l| !user_only || l.user).find(|l| l.text.to_lowercase().contains(&q))
    };
    let mut topics = 0;
    if do_index {
        for t in found.topics.into_iter().take(12) {
            let line = find(&t.quote, true).or_else(|| find(&t.quote, false)).or_else(|| lines.iter().find(|l| l.user));
            if st
                .store
                .add_topic(NewTopic { project_id, source_kind: kind, source_id, item_id: line.map(|l| l.id.as_str()), title: &t.title, category: &t.category, tags: t.tags, at: line.map(|l| l.at).unwrap_or(last_at) })?
                .is_some()
            {
                topics += 1;
            }
        }
    }
    let mut ideas = 0;
    if let (true, Some(pid)) = (do_park, project_id) {
        for (i, item) in worth_parking(found.ideas, &lines, &board) {
            if st
                .store
                .add_parked(NewParked { project_id: pid, title: &i.title, detail: &i.detail, source_kind: Some(if kind == "thread" { "thread" } else { "chat" }), source_id: Some(source_id), source_item: Some(&item), by_label: "Caught automatically" })?
                .is_some()
            {
                ideas += 1;
            }
        }
        if ideas > 0 {
            changed(st, pid);
        }
    }
    st.store.set_park_scan(source_id, last_at)?;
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
    for c in st.store.project_group_chats(project_id).unwrap_or_default().iter().take(10) {
        n += scan(st, Some(project_id), "chat", &c.id, true).await.map(|r| r.1).unwrap_or(0);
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
        if (t.kind == "coordinator" || t.kind == "worker") && !crate::assistant::is(&t.project_id) {
            todo.push((t.updated_at.unwrap_or(0), Some(t.project_id.clone()), "thread", t.id));
        }
    }
    todo.retain(|(_, _, _, id)| st.store.park_scan(id).ok().flatten().is_none());
    todo.sort_by(|a, b| b.0.cmp(&a.0));
    let mut n = 0;
    for (_, p, kind, id) in todo.into_iter().take(limit) {
        match scan(st, p.as_deref(), kind, &id, true).await {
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

    fn idea(title: &str, quote: &str) -> Idea {
        Idea { title: title.into(), detail: String::new(), quote: quote.into() }
    }
    fn line(id: &str, person: bool, text: &str) -> Line {
        Line { id: id.into(), who: String::new(), user: true, person, text: text.into(), at: 1 }
    }
    fn titles(kept: Vec<(Idea, String)>) -> Vec<String> {
        kept.into_iter().map(|(i, _)| i.title).collect()
    }

    #[test]
    fn only_the_users_own_words_make_an_idea() {
        let lines = [
            line("brief", false, "Fix the queue. A retry limit would be nice to have later."),
            line("said", true, "Fix the lanterns first.\nMaybe a day/night  cycle later, not now."),
        ];
        let found = vec![
            idea("Queue retry limit", "a retry limit would be nice"),
            idea("Invented", "words that nobody wrote"),
            idea("Too short to place", "later"),
            idea("Day/night cycle", "maybe a day/night cycle later"),
        ];
        let kept = worth_parking(found, &lines, &[]);
        assert_eq!(kept.iter().map(|(i, from)| (i.title.as_str(), from.as_str())).collect::<Vec<_>>(), [("Day/night cycle", "said")]);
    }

    #[test]
    fn repeats_and_extras_are_left_out() {
        let lines = [line("m", true, "some other time perhaps")];
        let said = |title: &str| idea(title, "some other time perhaps");
        let board = ["Limit coordinator retries".to_string(), "Guild bank tabs".to_string()];
        assert!(worth_parking(vec![said("Add coordinator retry limits")], &lines, &board).is_empty());
        // Close, but another idea.
        assert_eq!(titles(worth_parking(vec![said("Guild bank permissions")], &lines, &board)), ["Guild bank permissions"]);
        assert_eq!(titles(worth_parking(vec![said("Seasonal fishing spots"), said("Fishing spots, seasonal"), said("Boss music"), said("Pet names")], &lines, &board)), ["Seasonal fishing spots", "Boss music"]);
    }

    #[test]
    fn a_short_word_or_number_can_make_it_another_idea() {
        let same = |a: &str, b: &str| same_idea(&key_words(a), &key_words(b));
        assert!(same("A 3D level editor", "Level editor in 3D"));
        assert!(!same("2D level editor", "3D level editor"));
        assert!(!same("Boss tactics", "AI boss tactics"));
        assert!(!same("Rework the shop prices in act 1", "Rework the shop prices in act 2"));
        assert!(same("Rework shop prices for boss drops", "Rework the shop prices of boss drop"));
        assert!(!same("Ambient night music for the desert zone", "Ambient night music for the forest zone"));
        assert!(!same("Let players sell fish at the harbour market", "Let players buy fish at the harbour market"));
        assert!(same("Ambient night music for the desert zone", "Looping ambient night music for the desert zone"));
    }

    #[test]
    fn a_long_turn_keeps_what_the_person_wrote() {
        let mut lines = vec![line("said", true, "Maybe a day/night cycle later.")];
        lines.extend((0..20).map(|n| line("work", false, &format!("step {n} {}", "x".repeat(3000)))));
        let text = excerpt(&lines);
        assert!(text.len() <= MAX_CHARS);
        assert!(text.contains("day/night cycle later") && text.contains("step 19 ") && !text.contains("step 0 "));
        assert!(text.find("day/night") < text.find("step 19 "), "still in order");
    }

    #[test]
    fn a_long_board_shows_the_model_the_related_titles() {
        let mut board: Vec<String> = (0..3600).map(|n| format!("Unrelated thing {n}")).collect();
        board.push("Lantern flicker at dusk".into());
        let near = board_near(&board, "the lanterns flicker again");
        assert_eq!((near.len(), near[0], near[1]), (BOARD_SHOWN, "Lantern flicker at dusk", "Unrelated thing 0"));
    }

    #[test]
    fn a_coordinators_brief_is_not_the_user() {
        let dir = tempfile::tempdir().unwrap();
        let st = AppState::new(crate::paths::Paths::under(dir.path()), crate::store::Store::in_memory().unwrap(), crate::settings::Settings { user_name: "Dana".into(), ..Default::default() });
        let p = st.store.create_project(&crate::store::ProjectInput { name: "P".into(), short: "p".into(), ..Default::default() }).unwrap();
        let t = st.store.create_thread(&p.id, "Fix", "task", "claude", "a", None, "read_only", "user").unwrap();
        for (kind, label) in [("user", "Coordinator"), ("user", "Council"), ("assistant", "Claude"), ("note", "Council"), ("user", "User"), ("user", "You"), ("user", st.settings().user_name.as_str())] {
            st.store.add_item(&t.id, kind, label, "text", None, None, None).unwrap();
        }
        let lines = new_lines(&st, "thread", &t.id, 0).unwrap();
        assert_eq!(lines.iter().map(|l| l.person).collect::<Vec<_>>(), [false, false, false, true, true, true]);
    }
}
