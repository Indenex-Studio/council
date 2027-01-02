//! What Council is doing across every project, for Settings → Optimization.
//!
//! The Orchestration page shows one project's tasks. This shows what those projects share: worker
//! slots, this computer, and the accounts. It is derived on read and never writes, wakes or starts
//! anything, so it is safe to poll. Something Council can't measure is None, and the page says why.
//! It names projects and accounts, so it stays on the desktop: the command
//! refuses other windows, and DESKTOP_ONLY in scripts/gen-remote-dispatch.py keeps it off Council Remote.
use crate::projects::{self, status::RUNNING, throughput};
use crate::state::AppState;
use crate::store::{now_ms, Thread};
use anyhow::Result;
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};

/// Finished work and waits are measured over this long.
const WINDOW_MS: i64 = 24 * 60 * 60 * 1000;
/// Queued workers asked why they wait, per read. Each one runs the planner.
const MAX_EXPLAINED: usize = 32;
/// Pause between two readings of the processor counters when there is no recent one to compare with.
const CPU_PAUSE: std::time::Duration = std::time::Duration::from_millis(500);

#[derive(Debug, Serialize)]
pub struct Overview {
    pub generated_at: i64,
    /// Start of the measured time: 24 hours ago, or when Council's records begin. None without any.
    pub measured_from: Option<i64>,
    pub projects: Vec<Project>,
    pub computer: Computer,
    /// The other computers from Settings → Devices. Only their workers are known here.
    pub devices: Vec<Device>,
    pub accounts: Vec<Account>,
    /// How often the connection to Codex is lost, since Council keeps it.
    pub codex: crate::projects::codex_health::Health,
}

#[derive(Debug, Serialize)]
pub struct Worker {
    pub id: String,
    pub number: i64,
}

#[derive(Debug, Serialize)]
pub struct Waiting {
    pub reason: String,
    pub workers: Vec<Worker>,
}

#[derive(Debug, Default, Serialize)]
pub struct Project {
    pub id: String,
    pub name: String,
    /// Working on this computer or another device.
    pub local: usize,
    pub cloud: usize,
    pub needs_you: usize,
    /// Cloud workers that are still open but went silent, so they are not counted as running.
    pub quiet: usize,
    pub queued: usize,
    /// Why the queued workers wait, most common first.
    pub waiting: Vec<Waiting>,
    /// Queued workers left out of `waiting` because there are too many to check at once.
    pub unchecked: usize,
    pub finished: usize,
    /// Typical wait from being ready to starting. None when nothing left the queue.
    pub median_wait_ms: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct Computer {
    /// Council reads processor and memory use from Linux only.
    pub supported: bool,
    pub cpu_used_pct: Option<f64>,
    pub memory_used_pct: Option<f64>,
    pub memory_total_bytes: Option<u64>,
    pub slots_used: usize,
    pub slots: u32,
    /// Share of the slot time that was used, 0 to 1.
    pub slot_use: Option<f64>,
    /// Slot time that stayed free while local work was ready to start.
    pub idle_while_ready_ms: i64,
    /// Builds and tests that Council runs here now, and those waiting for a turn.
    pub builds: u64,
    pub builds_waiting: u64,
}

#[derive(Debug, Serialize)]
pub struct Device {
    pub name: String,
    pub running: usize,
}

#[derive(Debug, Serialize)]
pub struct Model {
    pub name: String,
    pub workers: usize,
    /// The provider reported this model for every one of them. Otherwise it is what Council asked for.
    pub confirmed: bool,
}

#[derive(Debug, Serialize)]
pub struct Account {
    pub id: String,
    pub name: String,
    pub kind: &'static str,
    pub running: usize,
    pub models: Vec<Model>,
    pub limited: bool,
    /// When the limit ends (ms), if the provider said.
    pub limited_until: Option<i64>,
    /// Used share of the short and the weekly window (0 to 100), and when each starts over.
    pub short_used_pct: Option<f64>,
    pub short_resets_at: Option<i64>,
    pub weekly_used_pct: Option<f64>,
    pub weekly_resets_at: Option<i64>,
    pub usage_read_at: Option<i64>,
}

/// What a worker is doing now, as far as Council knows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Now {
    Running,
    NeedsYou,
    Quiet,
    Queued,
    Over,
}

/// For a Claude web session, `web_watch::web_session` says more: when it last gave a sign, and what it said.
pub(crate) fn now_of(st: &AppState, t: &Thread, now: i64) -> Now {
    match t.status.as_str() {
        "queued" => Now::Queued,
        "waiting_for_you" => Now::NeedsYou,
        // Council lost its view of this Codex task long ago.
        "starting" | "working" if projects::cloud_capacity::lost(&st.store, t, now).unwrap_or(false) => Now::Quiet,
        "starting" | "working" => Now::Running,
        // A Claude web session keeps this status until it is marked done. One that said it finished
        // waits for its review or for the user, like any other worker whose turn is over.
        "cloud_pending" => match projects::web_watch::web_session(&st.store, t, now).map(|s| s.state) {
            Ok("finished" | "stopped") => Now::Over,
            Ok("quiet") => Now::Quiet,
            Ok("unread") if !projects::autopilot::web_session_active(&st.store, t).unwrap_or(true) => Now::Quiet,
            _ => Now::Running,
        },
        _ => Now::Over,
    }
}

pub fn read(st: &AppState) -> Result<Overview> {
    // Before any database read: the first reading pauses.
    let load = sample();
    let now = now_ms();
    let settings = st.settings();
    let threads = st.store.threads(None)?;
    let archived = super::archive::archived(&st.store.conn(), None)?;
    let numbers: HashMap<&str, i64> = threads.iter().map(|t| (t.id.as_str(), t.number)).collect();
    let workers: Vec<(&Thread, Now)> = threads.iter()
        .filter(|t| t.kind == "worker" && !archived.contains(&t.id))
        .map(|t| (t, now_of(st, t, now)))
        .collect();

    let events = throughput::events(&st.store.conn(), now)?;
    // Never before the first record: time without records would count as unused slots.
    let measured_from = events.first().map(|e| e.at.max(now - WINDOW_MS));
    let from = measured_from.unwrap_or(now);
    let mut budget = MAX_EXPLAINED;
    let mut projects = Vec::new();
    for p in crate::assistant::others(st)? {
        let mine: Vec<_> = events.iter().filter(|e| e.project == p.id).cloned().collect();
        let measured = throughput::report(&mine, from, now);
        let mut row = Project {
            finished: measured.completions,
            median_wait_ms: measured.ready_to_launch.median_ms,
            id: p.id,
            name: p.name,
            ..Default::default()
        };
        let mut waiting: BTreeMap<String, Vec<Worker>> = BTreeMap::new();
        for (t, state) in workers.iter().filter(|(t, _)| t.project_id == row.id) {
            match state {
                Now::Running if t.cloud => row.cloud += 1,
                Now::Running => row.local += 1,
                Now::NeedsYou => row.needs_you += 1,
                Now::Quiet => row.quiet += 1,
                Now::Queued => {
                    row.queued += 1;
                    if budget == 0 {
                        row.unchecked += 1;
                        continue;
                    }
                    budget -= 1;
                    waiting.entry(why_queued(st, t, &numbers)).or_default().push(Worker { id: t.id.clone(), number: t.number });
                }
                Now::Over => {}
            }
        }
        row.waiting = waiting.into_iter().map(|(reason, workers)| Waiting { reason, workers }).collect();
        row.waiting.sort_by_key(|w| std::cmp::Reverse(w.workers.len()));
        projects.push(row);
    }

    let slots = throughput::report(&events, from, now);
    let lanes = crate::verify::lanes_in_use(&st.paths.data).unwrap_or(Value::Null);
    let builds = |key: &str| ["heavy", "light"].iter().filter_map(|l| lanes[*l][key].as_u64()).sum();
    let computer = Computer {
        supported: cfg!(target_os = "linux"),
        cpu_used_pct: load["cpu_percent"].as_f64(),
        memory_used_pct: memory_used(&load),
        memory_total_bytes: load["memory_total_bytes"].as_u64(),
        slots_used: threads.iter().filter(|t| t.kind == "worker" && !t.cloud && RUNNING.contains(&t.status.as_str())).count(),
        slots: settings.max_workers,
        slot_use: slots.utilization,
        idle_while_ready_ms: slots.idle_slot_ms_while_ready,
        builds: builds("running"),
        builds_waiting: builds("waiting"),
    };
    let on_device = |t: &Thread| t.worktree_path.as_deref().and_then(crate::devices::split).map(|(d, _)| d.to_owned());
    let devices = settings.devices.iter().map(|d| Device {
        name: d.name.clone(),
        running: workers.iter().filter(|(t, s)| !t.cloud && *s == Now::Running && on_device(t).as_deref() == Some(d.name.as_str())).count(),
    }).collect();
    let accounts = accounts(st, &workers)?;
    Ok(Overview {
        generated_at: now,
        measured_from,
        projects,
        computer,
        devices,
        accounts,
        codex: crate::projects::codex_health::read(&st.store)?,
    })
}

/// One reading of this computer. Processor use is a difference between two readings, so without a
/// recent one this takes a second after a short pause.
fn sample() -> Value {
    use crate::optimization::resources;
    let first = resources::sample();
    if !cfg!(target_os = "linux") || first["cpu_percent"].is_number() {
        return first;
    }
    std::thread::sleep(CPU_PAUSE);
    let second = resources::sample();
    if second["sampled_at_ms"].is_null() { first } else { second }
}

fn memory_used(load: &Value) -> Option<f64> {
    let (total, free) = (load["memory_total_bytes"].as_f64()?, load["memory_available_bytes"].as_f64()?);
    (total > 0.).then(|| (total - free) * 100. / total)
}

/// The accounts as they are now, with how many of `threads` run on each.
pub(crate) fn accounts_now(st: &AppState, threads: &[Thread]) -> Result<Vec<Account>> {
    let now = now_ms();
    let workers: Vec<(&Thread, Now)> = threads.iter().filter(|t| t.kind == "worker" && t.status != "done").map(|t| (t, now_of(st, t, now))).collect();
    accounts(st, &workers)
}

fn accounts(st: &AppState, workers: &[(&Thread, Now)]) -> Result<Vec<Account>> {
    let limits = crate::chats::limits(st);
    let confirmed = confirmed_models(st)?;
    let mut out = Vec::new();
    for a in st.store.accounts()? {
        let mut models: BTreeMap<String, (usize, bool)> = BTreeMap::new();
        let mut running = 0;
        for (t, _) in workers.iter().filter(|(t, s)| *s == Now::Running && t.account_id.as_deref() == Some(a.id.as_str())) {
            running += 1;
            let known = confirmed.get(&(t.id.clone(), t.generation));
            let Some(name) = known.or(t.model.as_ref()) else { continue };
            let e = models.entry(name.clone()).or_insert((0, true));
            e.0 += 1;
            e.1 &= known.is_some();
        }
        let limit = limits.iter().find(|l| l.account_id == a.id);
        // A balance that can't be read is shown as missing, like one that never came.
        let usage = super::open_windows(&st.store, &a).ok().flatten().unwrap_or(Value::Null);
        let used = |key: &str| usage[key].as_f64().map(|left| (100. - left).clamp(0., 100.));
        let time = |key: &str| usage[key].as_i64().filter(|t| *t > 0);
        // The stored balance holds the account in the queue too (see `queue::waiting_for`).
        let limited = limit.is_some_and(|l| l.limited) || super::has_exhausted_window(&st.store, &a.id).unwrap_or(false);
        out.push(Account {
            running,
            models: models.into_iter().map(|(name, (workers, confirmed))| Model { name, workers, confirmed }).collect(),
            limited,
            // The command-line tools report seconds.
            limited_until: limit.filter(|_| limited).and_then(|l| l.resets_at).map(|s| s.saturating_mul(1000)),
            short_used_pct: used("remaining_pct"),
            short_resets_at: time("reset_at_ms"),
            weekly_used_pct: used("weekly_remaining_pct"),
            weekly_resets_at: time("weekly_reset_at_ms"),
            usage_read_at: time("observed_at_ms"),
            kind: a.kind.as_str(),
            id: a.id,
            name: a.name,
        });
    }
    Ok(out)
}

/// The model each run's provider reported, by thread and generation.
fn confirmed_models(st: &AppState) -> Result<HashMap<(String, i64), String>> {
    let c = st.store.conn();
    let mut q = c.prepare(
        "SELECT r.id, r.generation, json_extract(r.body,'$.confirmed_model') FROM orchestration_runs r
         JOIN threads t ON t.id=r.id AND t.generation=r.generation
         WHERE json_valid(r.body) AND json_type(r.body,'$.confirmed_model')='text'",
    )?;
    let rows = q.query_map([], |r| Ok(((r.get(0)?, r.get(1)?), r.get(2)?)))?.collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

/// One plain sentence on what holds a queued worker now.
fn why_queued(st: &AppState, t: &Thread, numbers: &HashMap<&str, i64>) -> String {
    held_by(st, t, numbers).unwrap_or_else(|| "These checks found nothing that holds it, so it should start soon".into())
}

/// The same, or None when these checks find nothing that holds it.
pub(crate) fn held_by(st: &AppState, t: &Thread, numbers: &HashMap<&str, i64>) -> Option<String> {
    match projects::queue::waiting_for(st, t) {
        Some(block) => Some(explain(&block, numbers)),
        // The queue has checks of its own on prerequisites, which the planner doesn't see.
        None => match crate::optimization::prerequisites::report(&st.store, t) {
            Some(r) if r["blockers"].as_array().is_some_and(|b| !b.is_empty()) => {
                let ids: Vec<_> = r["blockers"].as_array().into_iter().flatten().map(|b| b["id"].clone()).collect();
                Some(format!("Waiting for the accepted result of {}", named(&ids, numbers)))
            }
            _ => None,
        },
    }
}

/// "T4, T7 and a removed worker".
fn named(ids: &[Value], numbers: &HashMap<&str, i64>) -> String {
    let mut names: Vec<_> = ids.iter()
        .map(|id| id.as_str().and_then(|id| numbers.get(id)).map_or("a removed worker".into(), |n| format!("T{n}")))
        .collect();
    names.dedup();
    match names.pop() {
        None => "other work".into(),
        Some(last) if names.is_empty() => last,
        Some(last) => format!("{} and {last}", names.join(", ")),
    }
}

fn explain(block: &Value, numbers: &HashMap<&str, i64>) -> String {
    let reason = block["reason"].as_str().unwrap_or("not ready");
    let capacity = &block["capacity"];
    let provider = match capacity["provider"].as_str() {
        Some("codex") => "Codex",
        Some("claude") => "Claude",
        _ => "this provider",
    };
    match (reason, capacity["limit"].as_str()) {
        ("dependencies", _) => format!("Waiting for {} to finish", named(block["waiting_for"].as_array().map_or(&[][..], Vec::as_slice), numbers)),
        (_, Some("paused")) => "New work is paused: this project's limit of parallel workers is 0".into(),
        (_, Some("project_cap")) => format!("The project is at its limit of {} parallel workers", capacity["max_parallel"]),
        (_, Some("provider_paused")) => format!("This project gives {provider} no workers"),
        (_, Some("provider_cap")) => format!("The project is at its limit of {} {provider} workers", capacity["provider_cap"]),
        (_, Some("local_workers")) => "Every local worker slot on this computer is in use".into(),
        ("file_conflict", _) => {
            let owner = named(std::slice::from_ref(&block["owner"]), numbers);
            match block["path"].as_str() {
                _ if capacity["undeclared"] == true => format!("It didn't say which files it changes, so it waits for {owner} and every other worker that is changing files"),
                Some("." | "") | None => format!("{owner} has the whole repository reserved"),
                // Silent cloud work keeps its files for a day (`dispatch::KEEP_FILES_MS`).
                Some(path) if capacity["owner_state"] == "files_only" => format!("{owner} went silent and still holds the same files ({path}), for up to a day after its last sign"),
                Some(path) => format!("{owner} has the same files reserved ({path})"),
            }
        }
        ("resource_limit", _) => format!("Another worker is using {}", block["resource"].as_str().unwrap_or("something it needs")),
        ("retries_exhausted", _) => "It failed too often to be started again by itself".into(),
        ("stalled_correction", _) => "Its corrections made no progress, so it needs a decision".into(),
        ("missing_dependency", _) => "A worker it depends on no longer exists".into(),
        ("cycle", _) => "It and another worker wait for each other".into(),
        ("overtaken", _) => "Newer workers were started while this one was stuck, so it is held back".into(),
        // The other reasons are sentences already, or codes that read well enough without the dashes.
        (other, _) => {
            let text = other.replace('_', " ");
            let mut c = text.chars();
            c.next().map_or(String::new(), |f| f.to_uppercase().chain(c).collect())
        }
    }
}

#[cfg(test)]
#[path = "overview_tests.rs"]
mod tests;
