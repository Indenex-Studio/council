//! Says in the project chat when work waits and nothing starts, and why.
//!
//! Every other part of Council reports its own trouble. This looks only at the outcome, so it also
//! notices what nobody foresaw. It starts and stops nothing. Two things count as a stall:
//!
//! * News waits for the coordinator, and for [`STALL_MS`] it has neither taken any nor done anything.
//! * Workers are queued and for [`STALL_MS`] none has started, although Council finds nothing that holds
//!   one of them, or although nothing is at work that they could be waiting for.
//!
//! A queue that waits for running work is no stall, and neither is a paused project. A line in the chat
//! is easy to miss, so a stall is told again every [`REPEAT_MS`] while it lasts, and its end once. Queued
//! work with a known reason is told once for each worker. Nothing here is remembered across a restart:
//! the clocks then start again.
//!
//! The coordinator also hears once of editing work on Codex whose connection was lost for [`LOST_MS`]
//! (`lost`): such a task can't report its end, and Council never repeats one by itself.
use super::{autopilot, cloud, cloud_capacity, coordinator, net, note, seat_move, status, steps, web_watch, Sink};
use crate::optimization::{admission, notices};
use crate::orchestration::{overview, review_host};
use crate::state::AppState;
use crate::store::{Project, Store, Thread};
use anyhow::Result;
use rusqlite::params;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

/// Work may wait this long without anything starting.
const STALL_MS: i64 = 20 * 60_000;
/// While a stall lasts, it is told again this often.
const REPEAT_MS: i64 = 3 * 60 * 60_000;
/// Codex went on for over an hour after a lost connection before, so its work is left alone this long.
/// After a day it is no news any more.
const LOST_MS: i64 = 2 * 60 * 60_000;
const OLD_MS: i64 = 24 * 60 * 60_000;
/// Without a look for this long (the computer slept), the time says nothing about the work.
const GAP_MS: i64 = 5 * 60_000;
/// Finding out why workers wait reads a lot, so it is done at most this often.
const LOOK_MS: i64 = 5 * 60_000;
/// Queued workers whose reasons are looked up, and how many of them are named.
const LOOKED_AT: usize = 8;
const NAMED: usize = 3;
/// No launch takes this long. One that does isn't work that others wait for.
const LAUNCH_MS: i64 = 45 * 60_000;

/// What was seen of one project so far.
#[derive(Default)]
pub(crate) struct Watch {
    seen: i64,
    news_since: Option<i64>,
    /// When this stall was told first, and last.
    news_told: Option<(i64, i64)>,
    queue_since: Option<i64>,
    queue_told: Option<(i64, i64)>,
    /// Queued workers whose reason was told.
    held_told: HashSet<String>,
    looked: i64,
}

/// By project.
pub(crate) type Watches = Mutex<HashMap<String, Watch>>;

fn watches(st: &AppState) -> std::sync::MutexGuard<'_, HashMap<String, Watch>> {
    st.stalls.lock().unwrap_or_else(|p| p.into_inner())
}

pub(super) async fn check(st: &Arc<AppState>, sink: &Sink, now: i64) {
    let Ok(projects) = st.store.projects() else { return };
    watches(st).retain(|id, _| projects.iter().any(|p| p.id == *id));
    for p in projects {
        if st.settings().heartbeat_minutes == 0 || super::pause::is(st, &p.id) {
            watches(st).remove(&p.id);
            continue;
        }
        let Ok(seat) = st.store.seat_thread(&p.id, "coordinator") else { continue };
        {
            let mut w = watches(st);
            let w = w.entry(p.id.clone()).or_default();
            if now - w.seen > GAP_MS {
                (w.news_since, w.queue_since) = (None, None);
            }
            w.seen = now;
        }
        if let Some(c) = &seat {
            if let Err(e) = news(st, sink, c, now) {
                eprintln!("council: couldn't check whether the coordinator of project {} is stuck: {e:#}", p.id);
            }
        }
        if let Err(e) = queue(st, sink, &p.id, seat.as_ref(), now).await {
            eprintln!("council: couldn't check whether the queue of project {} is stuck: {e:#}", p.id);
        }
        if let Err(e) = lost(st, sink, &p, now).await {
            eprintln!("council: couldn't look for lost Codex work of project {}: {e:#}", p.id);
        }
    }
}

/// The last thing the coordinator did or took.
fn last_sign(store: &Store, id: &str) -> Result<i64> {
    Ok(store.conn().query_row(
        "SELECT coalesce(max(created_at),0) FROM thread_items WHERE thread_id=?1 AND kind IN ('assistant','tool','note','approval','denied')",
        [id], |r| r.get(0))?)
}

fn news(st: &AppState, sink: &Sink, c: &Thread, now: i64) -> Result<()> {
    let sign = last_sign(&st.store, &c.id)?;
    // Council never starts one that nobody has used, and the chat says so itself when one is out of
    // usage or has no connection.
    let expected = c.session_id.as_deref().is_some_and(|s| !s.is_empty()) && seat_move::out(st, c).is_none() && net::cut_off(st, c).is_none();
    let waits = expected && (coordinator::has_notes(st, &c.project_id) || notices::pending(st, &c.project_id));
    let (over, stuck, again) = {
        let mut w = watches(st);
        let w = w.entry(c.project_id.clone()).or_default();
        let over = w.news_told.is_some_and(|(at, _)| sign > at);
        if over || !waits {
            w.news_told = None;
        }
        w.news_since = waits.then(|| w.news_since.unwrap_or(now).max(sign));
        let told = w.news_told;
        let stuck = w.news_since.filter(|at| now - at >= STALL_MS && told.is_none_or(|(_, last)| now - last >= REPEAT_MS));
        if stuck.is_some() {
            w.news_told = Some((told.map_or(now, |(first, _)| first), now));
        }
        (over, stuck, told.is_some())
    };
    if over {
        note(st, sink, &c.id, "The coordinator is at work again.");
    }
    let Some(since) = stuck.filter(|_| coordinator::may_tell_waiting(st, &c.project_id) || again) else { return Ok(()) };
    let why = match c.status.as_str() {
        "waiting_for_you" => "It waits for your answer in this chat.".into(),
        "working" | "starting" => format!(
            "It is still in a turn{}. Council doesn't cut a turn off, because it may be a long step. If nothing moves, press Interrupt or Stop above the chat and write to it.",
            c.last_activity.as_deref().filter(|a| !a.is_empty()).map(|a| format!(" (last: {})", short(a, 120))).unwrap_or_default()),
        "failed" => format!("Its last turn failed: {}. Write to it to start it again.", short(c.error.as_deref().unwrap_or("no reason was recorded"), 200)),
        "usage_limit" => "Its account is at a usage limit.".into(),
        s => format!("It is {s}, and starting it with the news hasn't worked. Write to it to start it again."),
    };
    let text = format!("Work has stalled: news has waited for the coordinator for {} minutes, and it has done nothing since. {why}", (now - since) / 60_000);
    say(st, sink, Some(c), &text);
    Ok(())
}

fn short(text: &str, max: usize) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let line = line.trim_end_matches('.');
    if line.chars().count() > max { format!("{}…", line.chars().take(max).collect::<String>()) } else { line.to_string() }
}

fn say(st: &AppState, sink: &Sink, seat: Option<&Thread>, text: &str) {
    eprintln!("council: a project's work has stalled");
    if let Some(c) = seat {
        note(st, sink, &c.id, text);
    }
    coordinator::notify_desktop(st, "Work has stalled", text);
}

/// Queued workers, oldest first, and when the last worker started: in this project, and in any.
fn queued(store: &Store, project: &str) -> Result<(Vec<String>, i64, i64)> {
    let c = store.conn();
    let mut q = c.prepare("SELECT id FROM threads WHERE project_id=?1 AND kind='worker' AND status='queued' ORDER BY number")?;
    let ids = q.query_map([project], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    let (here, any) = c.query_row(
        "SELECT coalesce(max(CASE WHEN project_id=?1 THEN started_at END),0), coalesce(max(started_at),0) FROM threads WHERE kind='worker' AND status<>'queued'",
        [project], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok((ids, here, any))
}

async fn queue(st: &Arc<AppState>, sink: &Sink, project: &str, seat: Option<&Thread>, now: i64) -> Result<()> {
    let (ids, here, any) = queued(&st.store, project)?;
    let (over, since) = {
        let mut w = watches(st);
        let w = w.entry(project.to_string()).or_default();
        let over = w.queue_told.is_some_and(|(at, _)| here > at);
        if over || ids.is_empty() {
            w.queue_told = None;
        }
        w.held_told.retain(|id| ids.contains(id));
        w.queue_since = (!ids.is_empty()).then(|| w.queue_since.unwrap_or(now).max(here));
        let since = w.queue_since.filter(|at| now - at >= STALL_MS && now - w.looked >= LOOK_MS && w.queue_told.is_none_or(|(_, last)| now - last >= REPEAT_MS));
        if since.is_some() {
            w.looked = now;
        }
        (over, since)
    };
    if let (true, Some(c)) = (over, seat) {
        note(st, sink, &c.id, "Queued work is starting again.");
    }
    let Some(since) = since else { return Ok(()) };
    let count = ids.len();
    let (state, id) = (st.clone(), project.to_string());
    let running: Vec<String> = st.workers.lock().await.keys().cloned().collect();
    // Launches go out one at a time for all projects, so another one's may be next in line.
    let others_start = now - any < STALL_MS;
    let Some((why, held)) = tokio::task::spawn_blocking(move || reasons(&state, &id, &ids, &running, others_start, now)).await?? else { return Ok(()) };
    if let Some(w) = watches(st).get_mut(project) {
        if !held.is_empty() && held.iter().all(|id| w.held_told.contains(id)) {
            return Ok(());
        }
        w.held_told.extend(held);
        w.queue_told = Some((w.queue_told.map_or(now, |(first, _)| first), now));
    }
    let text = format!(
        "Work has stalled: {} to start, and none has started for {} minutes. {why}",
        if count == 1 { "a worker waits".into() } else { format!("{count} workers wait") }, (now - since) / 60_000);
    say(st, sink, seat, &text);
    if seat.is_some() {
        coordinator::hold_plain(st, project, format!("[Council] {text}\nThe user was told too. Settle what you can yourself, and don't repeat this to them."));
    }
    Ok(())
}

/// Why nothing starts, or None when this is no stall after all. With it the workers that something
/// known holds back.
fn reasons(st: &AppState, project: &str, ids: &[String], running: &[String], others_start: bool, now: i64) -> Result<Option<(String, Vec<String>)>> {
    let numbers: Vec<(String, i64)> = {
        let c = st.store.conn();
        let mut q = c.prepare("SELECT id,number FROM threads WHERE project_id=?1")?;
        let rows = q.query_map([project], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        rows
    };
    let numbers: HashMap<&str, i64> = numbers.iter().map(|(id, n)| (id.as_str(), *n)).collect();
    let (mut ready, mut held) = (vec![], vec![]);
    for id in ids.iter().take(LOOKED_AT) {
        let t = st.store.thread(id)?;
        if t.status != "queued" {
            return Ok(None); // It moves.
        }
        match overview::held_by(st, &t, &numbers) {
            Some(why) => held.push((t, why)),
            None => ready.push(t),
        }
    }
    if !ready.is_empty() && !others_start {
        let names = list(ready.iter().map(|t| format!("T{}", t.number)).collect());
        return Ok(Some((format!("Council finds nothing that holds {names} back. {}", obstacle(st, &ready, running, now)), vec![])));
    }
    // What they wait for is under way, or another project's launches are.
    if held.is_empty() || !ready.is_empty() || at_work(st, project, now)? {
        return Ok(None);
    }
    // A slot of this computer is only taken while other workers use it.
    held.retain(|(_, why)| !why.contains("local worker slot"));
    if held.is_empty() {
        return Ok(None);
    }
    let more = ids.len().saturating_sub(NAMED.min(held.len()));
    let mut said: Vec<String> = held.iter().take(NAMED).map(|(t, why)| format!("T{} \"{}\": {}.", t.number, short(&t.title, 80), short(why, 300))).collect();
    if more > 0 {
        said.push(format!("The Queue shows why the other {more} wait."));
    }
    let ids = held.into_iter().map(|(t, _)| t.id).collect();
    Ok(Some((format!("Nothing is at work that they could be waiting for. {}", said.join(" ")), ids)))
}

fn list(mut names: Vec<String>) -> String {
    match names.pop() {
        Some(last) if !names.is_empty() => format!("{} and {last}", names.join(", ")),
        last => last.unwrap_or_default(),
    }
}

/// What may keep workers from starting that every check lets through.
fn obstacle(st: &AppState, ready: &[Thread], running: &[String], now: i64) -> String {
    if let Some(at) = steps::since(st, "queue").filter(|at| now - at >= STALL_MS) {
        return format!("Its own check of the queue hasn't come back for {} minutes. Restarting Council frees it.", (now - at) / 60_000);
    }
    // The same check that starting it would do. It reserves nothing.
    for t in ready.iter().filter(|t| notices::enabled(st) && !review_host::assigned(t) && !running.contains(&t.id)) {
        if let Ok(Some(e)) = admission::entry(&st.store, &t.project_id, &t.id) {
            if let Err(e) = admission::preflight_review(st, t, Some(&e)) {
                return format!("The queue refuses T{}: {}.", t.number, short(&format!("{e:#}"), 300));
            }
        }
    }
    if ready.iter().all(|t| t.cloud) && st.cloud_start.try_lock().is_err() {
        return "Another cloud launch hasn't come back, and only one goes out at a time. Restarting Council frees it.".into();
    }
    "The cause isn't known. Restarting Council may free it.".into()
}

/// Tell the coordinator once about editing work whose Codex connection was lost long ago.
async fn lost(st: &Arc<AppState>, sink: &Sink, p: &Project, now: i64) -> Result<()> {
    let ids: Vec<String> = {
        let c = st.store.conn();
        let mut q = c.prepare("SELECT id FROM threads WHERE project_id=?1 AND kind='worker' AND cloud=1 AND backend='codex' AND profile<>'read_only' AND status<>'done' AND cloud_monitor IS NOT NULL")?;
        let rows = q.query_map([&p.id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        rows
    };
    for id in ids {
        let t = st.store.thread(&id)?;
        let sign = autopilot::last_sign(&t, now);
        if !(LOST_MS..OLD_MS).contains(&(now - sign)) || !cloud_capacity::lost(&st.store, &t, now)?
            || crate::orchestration::archive::is_archived(&st.store.conn(), &t.id)
        {
            continue;
        }
        let action = format!("lost-work:{sign}");
        if autopilot::completed_at(st, &t.id, "", &action).is_some() || web_watch::successor(&st.store, &t)?.is_some() {
            continue;
        }
        // Asked only now, once for each loss.
        let pushed = match cloud::remote_head(st, p, &t).await {
            Ok(Some(sha)) => format!("Its branch `{}` is on GitHub at {}: look at that first", t.branch.as_deref().unwrap_or_default(), &sha[..sha.len().min(8)]),
            Ok(None) => "Nothing of it is on GitHub".into(),
            Err(_) => "Council couldn't read its branch on GitHub: look at that first".into(),
        };
        let text = format!(
            "Thread {} \"{}\" lost its connection to Codex and has shown nothing for {} minutes. Codex may still run it, but its end won't reach Council. {pushed}. Don't wait for it any longer: have what is there reviewed if it is finished, or start a new worker for the rest whose title says \"(continues T{})\", on another account or provider if that has more usage left. The user has nothing to do.",
            t.number, t.title, (now - sign) / 60_000, t.number);
        autopilot::report_once(st, sink, &t, "", &action, &text)?;
    }
    Ok(())
}

/// Whether any worker of this project is at work, as far as Council knows. Silent cloud work isn't.
fn at_work(st: &AppState, project: &str, now: i64) -> Result<bool> {
    let ids: Vec<String> = {
        let c = st.store.conn();
        let mut q = c.prepare("SELECT id FROM threads WHERE project_id=?1 AND kind='worker' AND (status='cloud_pending' OR status IN (SELECT value FROM json_each(?2)))")?;
        let rows = q.query_map(params![project, serde_json::json!(status::RUNNING).to_string()], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        rows
    };
    for id in ids {
        let t = st.store.thread(&id)?;
        let busy = match t.status.as_str() {
            "cloud_pending" => autopilot::web_session_active(&st.store, &t)?,
            "starting" => t.started_at.is_none_or(|at| now - at < LAUNCH_MS),
            // It waits for the user, who has its card.
            "waiting_for_you" => true,
            _ => !cloud_capacity::lost(&st.store, &t, now)?,
        };
        if busy {
            return Ok(true);
        }
    }
    Ok(false)
}
