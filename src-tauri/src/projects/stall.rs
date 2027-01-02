//! Says in the project chat when work waits and nothing starts, and why.
//!
//! Every other part of Council reports its own trouble. This looks only at the outcome, so it also
//! notices what nobody foresaw. It starts and stops nothing. Two things count as a stall:
//!
//! * News waits for the coordinator, and for [`STALL_MS`] it has neither taken any nor done anything.
//! * For [`STALL_MS`] nothing holds a queued worker back and it doesn't start ([`IN_LINE_MS`] while
//!   others start), or all queued work is held although nothing is at work that it could be waiting for.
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
use crate::repeats;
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
/// While other workers start, a ready one may be next in line this long.
const IN_LINE_MS: i64 = 60 * 60_000;
/// How many held workers are named with their reasons.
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
    /// Queued workers that nothing holds back, and since when.
    ready_since: HashMap<String, i64>,
    /// Since when all queued work is held although nothing is at work.
    idle_since: Option<i64>,
    queue_told: Option<Told>,
    /// Queued workers whose reason was told.
    held_told: HashSet<String>,
    looked: i64,
}

/// A stalled queue that was told: when first, when last, and the workers that could have started (none
/// when all were held).
struct Told {
    first: i64,
    last: i64,
    ready: HashSet<String>,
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
        super::rounds::watch(st, sink, &p, now);
        let Ok(seat) = st.store.seat_thread(&p.id, "coordinator") else { continue };
        {
            let mut w = watches(st);
            let w = w.entry(p.id.clone()).or_default();
            if now - w.seen > GAP_MS {
                (w.news_since, w.idle_since) = (None, None);
                w.ready_since.clear();
            }
            w.seen = now;
        }
        if let Some(c) = &seat {
            repeats::check("stall-news", &p.id, &news(st, sink, c, now), || format!("couldn't check whether the coordinator of project {} is stuck", p.id));
        }
        let looked = queue(st, sink, &p.id, seat.as_ref(), now).await;
        repeats::check("stall-queue", &p.id, &looked, || format!("couldn't check whether the queue of project {} is stuck", p.id));
        let looked = lost(st, sink, &p, now).await;
        repeats::check("stall-lost", &p.id, &looked, || format!("couldn't look for lost Codex work of project {}", p.id));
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
    let (over, look) = {
        let mut w = watches(st);
        let w = w.entry(project.to_string()).or_default();
        w.ready_since.retain(|id, _| ids.contains(id));
        w.held_told.retain(|id| ids.contains(id));
        // Over once every worker that was told of has left the queue, or, when all were held, once one starts.
        let gone = |t: &Told| if t.ready.is_empty() { here > t.first } else { !t.ready.iter().any(|id| ids.contains(id)) };
        let over = w.queue_told.as_ref().is_some_and(|t| gone(t) && here > t.first);
        if over || ids.is_empty() || w.queue_told.as_ref().is_some_and(gone) {
            w.queue_told = None;
        }
        if ids.is_empty() {
            w.idle_since = None;
        }
        let look = !ids.is_empty() && now - w.looked >= LOOK_MS;
        if look {
            w.looked = now;
        }
        (over, look)
    };
    if let (true, Some(c)) = (over, seat) {
        note(st, sink, &c.id, "Queued work is starting again.");
    }
    if !look {
        return Ok(());
    }
    let count = ids.len();
    let (state, id, seat_id) = (st.clone(), project.to_string(), seat.map(|c| c.id.clone()));
    let Look { ready, held, busy } = tokio::task::spawn_blocking(move || look_at(&state, &id, &ids, seat_id.as_deref(), now)).await??;
    // Each clock starts when Council first sees the condition itself, not when work last started.
    let (stuck, idle, since) = {
        let mut w = watches(st);
        let w = w.entry(project.to_string()).or_default();
        w.ready_since.retain(|id, _| ready.iter().any(|t| t.id == *id));
        for t in &ready {
            w.ready_since.entry(t.id.clone()).or_insert(now);
        }
        let idle = ready.is_empty() && !held.is_empty() && !busy;
        w.idle_since = idle.then(|| w.idle_since.unwrap_or(now));
        // Launches go out one at a time for all projects, so others may be next in line, but not for ever.
        let wait = if now - any < STALL_MS { IN_LINE_MS } else { STALL_MS };
        let stuck: Vec<Thread> = ready.into_iter().filter(|t| w.ready_since.get(&t.id).is_some_and(|at| now - at >= wait)).collect();
        let since = stuck.iter().filter_map(|t| w.ready_since.get(&t.id)).min().copied().or(w.idle_since).unwrap_or(now);
        let idle = w.idle_since.is_some_and(|at| now - at >= STALL_MS) && held.iter().any(|(t, _)| !w.held_told.contains(&t.id));
        let again = w.queue_told.as_ref().is_none_or(|t| t.ready.is_empty() || now - t.last >= REPEAT_MS);
        let stuck = if again { stuck } else { vec![] };
        if stuck.is_empty() && !idle {
            return Ok(());
        }
        let first = w.queue_told.as_ref().map_or(now, |t| t.first);
        w.queue_told = Some(Told { first, last: now, ready: stuck.iter().map(|t| t.id.clone()).collect() });
        if stuck.is_empty() {
            w.held_told.extend(held.iter().map(|(t, _)| t.id.clone()));
        }
        (stuck, idle, since)
    };
    let waits = if count == 1 { "a worker waits".into() } else { format!("{count} workers wait") };
    let minutes = (now - since) / 60_000;
    let text = if stuck.is_empty() {
        debug_assert!(idle);
        format!("Work has stalled: {waits} to start. Nothing has been at work for {minutes} minutes that they could be waiting for. {}", why_held(&held, count))
    } else {
        let running: Vec<String> = st.workers.lock().await.keys().cloned().collect();
        let names = list(stuck.iter().map(|t| format!("T{}", t.number)).collect());
        let state = st.clone();
        let why = tokio::task::spawn_blocking(move || obstacle(&state, &stuck, &running, now)).await?;
        format!("Work has stalled: {waits} to start. For {minutes} minutes Council has found nothing that holds {names} back. {why}")
    };
    say(st, sink, seat, &text);
    if seat.is_some() {
        coordinator::hold_plain(st, project, format!("[Council] {text}\nThe user was told too. Settle what you can yourself, and don't repeat this to them."));
    }
    Ok(())
}

/// The queue as one look finds it.
struct Look {
    /// Nothing holds these back.
    ready: Vec<Thread>,
    held: Vec<(Thread, String)>,
    /// Something is at work that the held ones could be waiting for.
    busy: bool,
}

fn look_at(st: &AppState, project: &str, ids: &[String], seat: Option<&str>, now: i64) -> Result<Look> {
    let numbers: Vec<(String, i64)> = {
        let c = st.store.conn();
        let mut q = c.prepare("SELECT id,number FROM threads WHERE project_id=?1")?;
        let rows = q.query_map([project], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        rows
    };
    let numbers: HashMap<&str, i64> = numbers.iter().map(|(id, n)| (id.as_str(), *n)).collect();
    let (mut ready, mut held) = (vec![], vec![]);
    for id in ids {
        let t = st.store.thread(id)?;
        if t.status != "queued" {
            continue; // It moves.
        }
        match overview::held_by(st, &t, &numbers) {
            Some(why) => held.push((t, why)),
            None => ready.push(t),
        }
    }
    // A slot of this computer is only taken while other workers use it.
    held.retain(|(_, why)| !why.contains("local worker slot"));
    let busy = at_work(st, project, now)? || match seat {
        Some(id) => coordinating(st, &st.store.thread(id)?, now)?,
        None => false,
    };
    Ok(Look { ready, held, busy })
}

/// The coordinator settles what others wait for. One that shows nothing for long doesn't count.
fn coordinating(st: &AppState, c: &Thread, now: i64) -> Result<bool> {
    Ok(match c.status.as_str() {
        "waiting_for_you" => true, // The user has its card.
        s if status::RUNNING.contains(&s) => now - last_sign(&st.store, &c.id)? < STALL_MS,
        _ => false,
    })
}

fn why_held(held: &[(Thread, String)], count: usize) -> String {
    let mut said: Vec<String> = held.iter().take(NAMED).map(|(t, why)| format!("T{} \"{}\": {}.", t.number, short(&t.title, 80), short(why, 300))).collect();
    let more = count.saturating_sub(said.len());
    if more > 0 {
        said.push(format!("The Queue shows why the other {more} wait."));
    }
    said.join(" ")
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
