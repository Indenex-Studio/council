//! Reading conversations after the fact, for:
//! * the **index**: a one-line summary of each question or topic, with a category and tags, pointing
//!   at the message it starts at (every conversation: Ask, group chats, project chat, workers);
//! * the **parking lot** (project conversations only): side ideas the user raised in their own words;
//! * **overlooked requests** (`missed`): on the parking lot too, but in a group of their own.
//!
//! It runs after a conversation turn ends (a worker or the coordinator goes idle, a group-chat round
//! or an Ask reply finishes), on the new messages since the last time, at most every 90 s per
//! conversation and one at a time. The index and the ideas each keep their own cursor and share one
//! short model call when they are at the same place. It uses the project's coordinator account, or
//! for an Ask chat the account of its first seat. Settings → Workers switches either part off.
//!
//! A model only suggests. Code checks that a card rests on words the user typed in this project
//! (`evidence`, `Store::add_proposed`). Nothing here ever starts work. See docs/parking-lot.md.

pub(crate) mod evidence;
mod missed;
#[cfg(test)]
mod tests;

use crate::state::AppState;
use crate::store::{scan_key, NewTopic, Proposal, Said, MINE};
use anyhow::{Context, Result};
use std::collections::HashSet;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

/// Don't scan the same conversation more often than this.
const MIN_GAP_MS: i64 = 90_000;
/// Too little new text to bother.
const MIN_CHARS: usize = 120;
const MAX_CHARS: usize = 24_000;
/// How much of one message of the user's is read for ideas.
const USER_CHARS: usize = 5_000;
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

#[derive(Clone)]
struct Line {
    id: String,
    who: String,
    /// Stored as the user's side of the conversation. That includes briefs and prompts Council wrote.
    user: bool,
    /// The user typed and sent it themselves, in this project.
    human: bool,
    /// The project's second seat, answering in its own thread.
    second: bool,
    /// Written while the conversation belonged to this project.
    ours: bool,
    /// A summary of the conversation. Nobody said it, so it neither asks nor answers anything.
    generated: bool,
    /// The user's one send. A message to both seats is stored in each seat's thread.
    send: Option<String>,
    text: String,
    at: i64,
    /// When it got through. Later than `at` for a message that failed first or took its time.
    delivered: i64,
}

fn new_lines(st: &AppState, project: Option<&str>, kind: &str, source_id: &str, since: i64) -> Result<Vec<Line>> {
    let human = match project {
        Some(p) => st.store.human_items(p, kind, source_id)?,
        None => Default::default(),
    };
    let ours = match project {
        _ if kind == "chat" => Some(st.store.messages_of(project, source_id)?),
        _ => None,
    };
    let delivered = if kind == "thread" { st.store.deliveries(source_id)? } else { Default::default() };
    Ok(match kind {
        "thread" => st
            .store
            .items(source_id, Some(since + 1))?
            .into_iter()
            // A message that is still being sent, or failed, hasn't been said. It must not count as read:
            // it keeps its time, and may be sent again while a scan is reading.
            .filter(|i| i.kind == "assistant" || (i.kind == "user" && !matches!(i.status.as_deref(), Some("sending" | "failed"))))
            .map(|i| Line { delivered: delivered.get(&i.id).map_or(i.created_at, |&at| at.max(i.created_at)), human: human.contains(&i.id), second: false, ours: true, generated: false, send: i.ref_, id: i.id, who: if i.label.is_empty() { i.kind.clone() } else { i.label }, user: i.kind == "user", text: i.text, at: i.created_at })
            .collect(),
        _ => st
            .store
            .messages(source_id)?
            .into_iter()
            .filter(|m| m.created_at > since && m.status == "done" && (m.speaker == "user" || m.seat_id.is_some()))
            .map(|m| Line { delivered: m.created_at, human: human.contains(&m.id), second: false, ours: ours.as_ref().is_none_or(|v| v.contains(&m.id)), generated: m.speaker == "summary", send: None, id: m.id, user: m.speaker == "user", who: m.label, text: m.text, at: m.created_at })
            .collect(),
    })
}

/// Scan a conversation in the background after `delay` (so replies that finish together make one scan).
pub fn trigger(st: &Arc<AppState>, project_id: Option<&str>, kind: &'static str, source_id: &str, delay: Duration) {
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
        if let Err(e) = scan(&st, p.as_deref(), kind, &id, For::Turn).await {
            eprintln!("council: reading conversation {id} for the index: {e:#}");
        }
    });
}

/// Something was said that no scan follows, such as an answer from the second seat: see whether it
/// settles an overlooked request in this conversation.
pub fn trigger_review(st: &Arc<AppState>, project_id: &str, kind: &'static str, source_id: &str) {
    let key = format!("missed:{source_id}");
    if !st.settings().parking_auto || !pending().lock().unwrap_or_else(|p| p.into_inner()).insert(key.clone()) {
        return;
    }
    let (st, p, id) = (st.clone(), project_id.to_string(), source_id.to_string());
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(5)).await;
        pending().lock().unwrap_or_else(|p| p.into_inner()).remove(&key);
        let _g = one_at_a_time().lock().await;
        if let Err(e) = missed::review(&st, &p, kind, &id, false).await {
            eprintln!("council: looking for overlooked requests in {id}: {e:#}");
        }
    });
}

/// What a conversation is read for.
#[derive(Clone, Copy, PartialEq)]
pub enum For {
    /// A turn ended: whatever the settings switch on.
    Turn,
    /// The user asked to look for ideas and overlooked requests now.
    Parking,
    /// The user asked to index older conversations.
    Index,
}

/// The conversation belongs to this project right now.
fn belongs(st: &AppState, project: &str, kind: &str, source_id: &str) -> bool {
    match kind {
        "thread" => st.store.thread(source_id).is_ok_and(|t| t.project_id == project),
        _ => st.store.chat(source_id).is_ok_and(|c| c.project_id.as_deref() == Some(project)),
    }
}

/// Returns (topics added, cards added).
pub async fn scan(st: &Arc<AppState>, project_id: Option<&str>, kind: &str, source_id: &str, why: For) -> Result<(usize, usize)> {
    let _g = one_at_a_time().lock().await;
    let settings = st.settings();
    let do_index = why == For::Index || (why == For::Turn && settings.index_auto);
    let parks = project_id.filter(|p| (why == For::Parking || (why == For::Turn && settings.parking_auto)) && belongs(st, p, kind, source_id));
    let (index_from, index_ran) = st.store.index_scan(project_id, source_id)?.unwrap_or((0, 0));
    let (ideas_from, ideas_ran) = match parks {
        Some(p) => st.store.park_scan(&scan_key("ideas", p, source_id))?.unwrap_or((0, 0)),
        None => (0, 0),
    };
    let ran = if do_index { index_ran } else { 0 }.max(if parks.is_some() { ideas_ran } else { 0 });
    let soon = why == For::Turn && crate::store::now_ms() - ran < MIN_GAP_MS;
    let read_all = async {
        let mut n = (0, 0);
        if do_index && parks.is_some() && index_from == ideas_from {
            n = read(st, project_id, kind, source_id, index_from, true, true).await?;
        } else {
            if do_index {
                n.0 = read(st, project_id, kind, source_id, index_from, true, false).await?.0;
            }
            if parks.is_some() {
                n.1 = read(st, project_id, kind, source_id, ideas_from, false, true).await?.1;
            }
        }
        anyhow::Ok(n)
    };
    let mut n = if soon { Ok((0, 0)) } else { read_all.await };
    // Also when the rest was read a moment ago or couldn't be: a reply may settle something.
    if let Some(p) = parks {
        match missed::review(st, p, kind, source_id, why == For::Parking).await {
            Ok(m) => if let Ok(n) = &mut n { n.1 += m },
            Err(e) => eprintln!("council: looking for overlooked requests in {source_id}: {e:#}"),
        }
    }
    n
}

/// Read what is new since `since`, for the index, for ideas, or for both with one model call.
async fn read(st: &Arc<AppState>, project_id: Option<&str>, kind: &str, source_id: &str, since: i64, do_index: bool, do_park: bool) -> Result<(usize, usize)> {
    let mut lines = new_lines(st, project_id, kind, source_id, since)?;
    let mut read: HashSet<String> = lines.iter().map(|l| l.id.clone()).collect();
    // What was said for another project is neither shown to the model nor filed under this one.
    lines.retain(|l| l.ours);
    // Nor is anything read past a reply that is still being written: the place kept below would pass it.
    if let Some(open) = st.store.first_unfinished(kind, source_id)? {
        lines.retain(|l| l.at < open);
    }
    let Some(mut last_at) = lines.iter().map(|l| l.at).max() else {
        // Nothing here is this project's. It has been looked at all the same.
        if do_index && st.store.index_scan(project_id, source_id)?.is_none() && st.store.first_unfinished(kind, source_id)?.is_none() {
            st.store.set_index_scan(project_id, source_id, since)?;
        }
        return Ok((0, 0));
    };
    let total: usize = lines.iter().map(|l| l.text.len()).sum();
    if total < MIN_CHARS {
        return Ok((0, 0));
    }
    let ideas_key = scan_key("ideas", project_id.unwrap_or_default(), source_id);
    // Nothing the user typed: no ideas to look for.
    let park = do_park && lines.iter().any(|l| l.human);
    if do_park && !park {
        st.store.finish_scan(&[ideas_key.clone()], kind, source_id, &read, since, last_at)?;
    }
    if !do_index && !park {
        return Ok((0, 0));
    }
    let project = project_id.and_then(|p| st.store.project(p).ok());
    let account_id = project
        .as_ref()
        .and_then(|p| p.coordinator_account_id.clone())
        .or_else(|| (kind == "chat").then(|| st.store.seats(source_id).ok().and_then(|s| s.first().map(|s| s.account_id.clone()))).flatten())
        .or_else(|| st.store.accounts().ok().and_then(|a| a.first().map(|a| a.id.clone())));
    let Some(account_id) = account_id else { return Ok((0, 0)) };

    // Every message of the user's is read for ideas. Too much for one call: the answers are cut
    // shorter, and then the later messages are left for the next scan.
    let mut most = 4000;
    if park {
        let size = |lines: &[Line], most: usize| lines.iter().map(|l| l.text.chars().take(if l.human { USER_CHARS } else { most }).map(char::len_utf8).sum::<usize>() + l.who.len() + 50).sum::<usize>();
        most = [4000, 1000, 300, 60].into_iter().find(|&n| size(&lines, n) <= MAX_CHARS).unwrap_or(60);
        while size(&lines, most) > MAX_CHARS {
            // Messages of the same millisecond stay together, however long: the place kept is a time, and
            // the next scan would begin after all of them.
            let end = lines.iter().map(|l| l.at).max().unwrap_or(0);
            if lines.iter().all(|l| l.at == end) {
                break;
            }
            lines.retain(|l| l.at < end || !read.remove(&l.id));
        }
        last_at = lines.iter().map(|l| l.at).max().unwrap_or(last_at);
    }
    // Newest text first when cutting to size.
    let mut convo = String::new();
    for (i, l) in lines.iter().enumerate().rev() {
        let t: String = l.text.chars().take(if park && l.human { USER_CHARS } else { most }).collect();
        let mark = if park && l.human { format!(" [source {}]", i + 1) } else { String::new() };
        let block = format!("--- {}{}{mark}:\n{}\n", l.who, if l.user { " (the user)" } else { "" }, t.trim());
        if convo.len() + block.len() > MAX_CHARS && !park {
            break;
        }
        convo.insert_str(0, &block);
    }
    let where_ = match kind {
        "thread" => st.store.thread(source_id).map(|t| if t.kind == "coordinator" { "the project chat with the coordinator".to_string() } else { format!("worker thread {} \"{}\"", t.number, t.title) }).unwrap_or_default(),
        // A title may be from when the chat was in another project, or in none. Only a chat that was never
        // linked or moved has one that is certain to be from here.
        _ => match st.store.chat(source_id)? {
            c if project_id.is_none() && c.project_id.is_none() && c.association_generation == 0 && new_lines(st, None, kind, source_id, -1)?.iter().all(|l| l.ours) => format!("the chat \"{}\"", c.title),
            c if c.kind == "group" => "a group chat".into(),
            _ => "a chat".into(),
        },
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
        let mut cats: Vec<String> = st.store.project_categories(project_id)?;
        if cats.len() < 6 {
            cats = DEFAULT_CATEGORIES.split(", ").map(String::from).collect();
        }
        let done = st.store.topic_titles(source_id, project_id)?;
        asks.push(format!(
            "\"topics\": an index entry for each distinct question or topic the user raised in this excerpt (usually one per question; merge follow-ups on the same thing). Each: \"title\": a one-line summary someone could scan later to find it (at most 90 characters, specific: name the system, feature or problem), \"category\": one of [{}] (or a new short one only if none fits), \"tags\": 1 to 4 lowercase topic words, \"quote\": a few exact words from the user's message where it starts. Skip greetings and trivial acknowledgements.{}",
            cats.join(", "),
            if done.is_empty() { String::new() } else { format!(" Already indexed for this conversation (don't repeat): {}.", done.join(" | ")) }
        ));
    }
    if park {
        let pid = project_id.unwrap_or_default();
        let board: Vec<String> = st.store.parked(pid)?.into_iter().map(|p| p.title).chain(st.store.park_deleted(pid)?.into_iter().map(|d| d.title)).take(120).collect();
        asks.push(format!(
            "\"ideas\": side ideas the user themselves raised for the project's parking lot: something they said they want but not now (\"later\", \"park that\"), or an idea of theirs for something other than the current task. Only from messages marked [source N], and only in the user's own words there. Never an assistant's suggestion, plan, to-do or open question, nothing the user only quoted or pasted, no routine step of the current task, no request to do something now, nothing they say they don't want, nothing done or settled here, and nothing already on the board. If you aren't sure, leave it out. Usually none, at most 5. Each: \"source\": N, \"title\" (at most 80 characters, in the user's own words where possible), \"detail\" (one or two sentences: what and why), \"quote\": the user's exact words that raise it, copied from that message.{}",
            if board.is_empty() { String::new() } else { format!(" Already on the board, or dismissed by the user: {}.", board.join(" | ")) }
        ));
    }
    let prompt = format!(
        "You keep a solo game developer's conversations easy to find again. Below is the newest part of {where_}{in_project}.\n\nReturn only a JSON object, no prose, with:\n- {}\n\nUse [] for a list with nothing in it.\n\nConversation:\n{convo}",
        asks.join("\n- ")
    );
    let (text, _) = crate::knowledge::quick_any(st, Some(&account_id), &prompt, Duration::from_secs(240)).await?;
    // It moved while the model was reading. Nothing is kept, so it is all read again if it comes back.
    let here = match project_id {
        Some(p) => belongs(st, p, kind, source_id),
        None => kind == "thread" || st.store.chat(source_id)?.project_id.is_none(),
    };
    if !here {
        return Ok((0, 0));
    }
    let found: Found = parse(&text).context("the model's answer wasn't the expected JSON")?;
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
    if let (true, Some(pid)) = (park, project_id) {
        ideas = add_ideas(st, pid, kind, source_id, &lines, found.ideas);
        if ideas > 0 {
            changed(st, pid);
        }
        st.store.finish_scan(&[ideas_key], kind, source_id, &read, since, last_at)?;
    }
    if do_index {
        // The plain key says that the index has read it at all.
        let keys: Vec<String> = project_id.map(|p| scan_key("index", p, source_id)).into_iter().chain([source_id.to_string()]).collect();
        st.store.finish_scan(&keys, kind, source_id, &read, since, last_at)?;
    }
    if topics > 0 {
        crate::chats::emit_raw(st, "index-changed", serde_json::json!({}));
    }
    Ok((topics, ideas))
}

/// The n-th of a list the model saw numbered from 1.
fn number<T>(v: &[T], n: usize) -> Option<&T> {
    v.get(n.checked_sub(1)?)
}

/// Park the ideas that hold up. Returns how many.
fn add_ideas(st: &AppState, project: &str, kind: &str, source_id: &str, lines: &[Line], ideas: Vec<Idea>) -> usize {
    let mut added = 0;
    for i in ideas.into_iter().take(5) {
        let Some(line) = number(lines, i.source).filter(|l| l.human) else { continue };
        if !stands(st, project, kind, source_id, line, &i.title, &i.quote) {
            continue;
        }
        let card = st.store.add_proposed(&Proposal {
            project_id: project, title: &i.title, detail: &i.detail, category: MINE, kind, source_id, item: &line.id,
            said: Said::ByUser, quote: &i.quote, by_label: "Caught automatically", seen: None,
        });
        match card {
            Ok(Some(_)) => added += 1,
            Ok(None) => {}
            Err(e) => eprintln!("council: not parking an idea: {e:#}"),
        }
    }
    added
}

/// No assistant in the project wrote the words before the user sent them, as when they paste them, and
/// they didn't take the idea back since, in whichever conversation of the project.
fn stands(st: &AppState, project: &str, kind: &str, source_id: &str, line: &Line, title: &str, quote: &str) -> bool {
    let word = quote.split(|c: char| !c.is_ascii_alphanumeric()).max_by_key(|w| w.len()).unwrap_or("").to_lowercase();
    let check = || -> Result<bool> {
        if st.store.assistants_said(project, source_id, &word, line.at)?.iter().any(|(t, near)| evidence::echoes(t, &line.text, quote, *near)) {
            return Ok(false);
        }
        let all = new_lines(st, Some(project), kind, source_id, line.at - 1)?;
        let next = all.iter().skip_while(|l| l.id != line.id).skip(1).find(|l| l.human);
        Ok(!next.is_some_and(|l| evidence::takes_back(&l.text, title, quote, true, false))
            && !st.store.user_said_since(project, line.at, &line.id, line.send.as_deref())?.iter().any(|t| evidence::takes_back(t, title, quote, false, false)))
    };
    check().unwrap_or(false)
}

/// `park_idea`: park something the user said in the caller's own conversation. `quote` has to be
/// their words. The newest message that holds them is the card's source.
pub fn park_said(st: &AppState, project: &str, thread: &str, title: &str, detail: &str, quote: &str, by: &str) -> Result<Option<crate::store::Parked>> {
    const NOT_THEIRS: &str = "Not parked: the user doesn't propose that in this conversation, in words they typed themselves. An instruction, a question, a quote or something they turned down isn't a proposal. Only the user's own ideas go on the parking lot. Mention it to the user instead; they can park any message themselves.";
    let lines = new_lines(st, Some(project), "thread", thread, -1)?;
    // They may have said it more than once, and the last time only in answer to an assistant's words.
    let line = lines.iter().rev().filter(|l| l.human && evidence::proposes(&l.text, title, quote))
        .find(|l| stands(st, project, "thread", thread, l, title, quote)).context(NOT_THEIRS)?;
    let card = st.store.add_proposed(&Proposal {
        project_id: project, title, detail, category: MINE, kind: "thread", source_id: thread, item: &line.id,
        said: Said::ByUser, quote, by_label: by, seen: None,
    })?;
    if card.is_some() {
        changed(st, project);
    }
    Ok(card)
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
    #[serde(default)]
    source: usize,
    title: String,
    #[serde(default)]
    detail: String,
    #[serde(default)]
    quote: String,
}

/// The JSON object, even with a code fence or a sentence around it.
fn json<T: serde::de::DeserializeOwned>(s: &str) -> Option<T> {
    let a = s.find('{')?;
    let b = s.rfind('}')?;
    serde_json::from_str(s.get(a..=b)?).ok()
}

fn parse(s: &str) -> Option<Found> {
    let mut f: Found = json(s)?;
    f.topics.retain(|t| !t.title.trim().is_empty());
    f.ideas.retain(|i| !i.title.trim().is_empty());
    Some(f)
}

/// Read the project's recent conversations now (the parking lot's "Look for side ideas" button).
pub async fn scan_project(st: &Arc<AppState>, project_id: &str) -> Result<usize> {
    let mut n = 0;
    let threads = st.store.threads(Some(project_id))?;
    for t in threads.iter().filter(|t| t.kind == "coordinator" || t.kind == "worker").take(30) {
        n += scan(st, Some(project_id), "thread", &t.id, For::Parking).await.map(|r| r.1).unwrap_or(0);
    }
    for c in st.store.project_group_chats(project_id).unwrap_or_default().iter().take(10) {
        n += scan(st, Some(project_id), "chat", &c.id, For::Parking).await.map(|r| r.1).unwrap_or(0);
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
    for (_, p, kind, id) in todo.into_iter().take(limit) {
        match scan(st, p.as_deref(), kind, &id, For::Index).await {
            Ok((t, _)) => n += t,
            Err(e) => eprintln!("council: indexing {id}: {e:#}"),
        }
    }
    Ok(n)
}
