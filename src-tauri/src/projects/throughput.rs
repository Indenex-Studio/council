//! Queue throughput and slot utilization, measured from worker status changes.
//!
//! The supervisor records one row per transition that matters for capacity:
//! a worker entering the queue, a queued worker launching, any worker entering
//! or leaving a running status, and a worker marked done. [`report`] replays
//! those rows into aggregate measurements. Recording never blocks or changes
//! dispatch: a failed write is dropped.
//!
//! Local slots are this computer's `max_workers` at the time of each event. Cloud workers and
//! workers on another computer never take one, so they count toward launches and latency only.
use super::{status::RUNNING, AppState, Thread};
use anyhow::Result;
use rusqlite::{params, Connection};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};

/// Rows older than this are pruned when new ones are written.
const RETAIN_MS: i64 = 14 * 24 * 60 * 60 * 1000;

pub(crate) fn init(c: &Connection) -> Result<()> {
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS throughput_events (
            seq INTEGER PRIMARY KEY,
            at INTEGER NOT NULL,
            project TEXT NOT NULL,
            thread TEXT NOT NULL,
            generation INTEGER NOT NULL,
            kind TEXT NOT NULL,
            local INTEGER NOT NULL,
            capacity INTEGER NOT NULL,
            deps TEXT NOT NULL DEFAULT '[]'
        );
        CREATE INDEX IF NOT EXISTS throughput_events_at ON throughput_events(at);",
    )?;
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// Entered the queue, or returned to it.
    Queued,
    /// Left the queue for a running status. Also takes a slot.
    Launch,
    /// Entered a running status from anything but the queue, e.g. a follow-up turn.
    Busy,
    /// Left a running status.
    Free,
    /// Marked done. Releases dependents.
    Done,
    /// Council started. Startup recovery stops every local worker without a
    /// status change, so no slot stays busy across it.
    Restart,
}

impl Kind {
    fn as_str(self) -> &'static str {
        match self {
            Kind::Queued => "queued",
            Kind::Launch => "launch",
            Kind::Busy => "busy",
            Kind::Free => "free",
            Kind::Done => "done",
            Kind::Restart => "restart",
        }
    }
    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "queued" => Kind::Queued,
            "launch" => Kind::Launch,
            "busy" => Kind::Busy,
            "free" => Kind::Free,
            "done" => Kind::Done,
            "restart" => Kind::Restart,
            _ => return None,
        })
    }
}

/// The capacity events one status change produces, in order.
pub(crate) fn classify(old: &str, new: &str) -> Vec<Kind> {
    let was = RUNNING.contains(&old);
    let is = RUNNING.contains(&new);
    let mut out = vec![];
    if was && !is {
        out.push(Kind::Free);
    }
    if new == "queued" && old != "queued" {
        out.push(Kind::Queued);
    }
    if !was && is {
        out.push(if old == "queued" { Kind::Launch } else { Kind::Busy });
    }
    if new == "done" && old != "done" {
        out.push(Kind::Done);
    }
    out
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Event {
    pub at: i64,
    /// Empty for a restart, which touches every project.
    pub project: String,
    pub thread: String,
    pub generation: i64,
    pub kind: Kind,
    pub local: bool,
    pub capacity: u32,
    pub deps: Vec<String>,
}

fn dependencies(st: &AppState, id: &str) -> Vec<String> {
    crate::orchestration::dispatch::facts(&st.store, id)
        .ok()
        .and_then(|f| f["dependencies"].as_array().cloned())
        .into_iter()
        .flatten()
        .filter_map(|d| d.as_str().map(str::to_owned))
        .collect()
}

fn write(st: &AppState, t: &Thread, kind: Kind, at: i64) -> Result<()> {
    let deps = if kind == Kind::Launch { dependencies(st, &t.id) } else { vec![] };
    let local = super::computers::Places::read(st).of(t) == super::computers::Place::Here;
    let c = st.store.conn();
    init(&c)?;
    c.execute(
        "INSERT INTO throughput_events(at,project,thread,generation,kind,local,capacity,deps)
         VALUES (?,?,?,?,?,?,?,?)",
        params![
            at,
            t.project_id,
            t.id,
            t.generation,
            kind.as_str(),
            local,
            st.settings().max_workers,
            serde_json::to_string(&deps)?
        ],
    )?;
    c.execute("DELETE FROM throughput_events WHERE at < ?", [at - RETAIN_MS])?;
    Ok(())
}

/// Record one worker status change. Never fails the caller.
pub(crate) fn observe(st: &AppState, t: &Thread, old: &str, new: &str) {
    if t.kind != "worker" {
        return;
    }
    let at = crate::store::now_ms();
    for kind in classify(old, new) {
        if let Err(e) = write(st, t, kind, at) {
            eprintln!("council: couldn't record a throughput event: {e:#}");
            return;
        }
    }
}

/// Call once at startup, alongside marking interrupted threads.
pub(crate) fn restarted(c: &Connection, capacity: u32) -> Result<()> {
    init(c)?;
    c.execute(
        "INSERT INTO throughput_events(at,project,thread,generation,kind,local,capacity)
         VALUES (?,'','',0,'restart',1,?)",
        params![crate::store::now_ms(), capacity],
    )?;
    Ok(())
}

/// A new queue entry has no status change of its own.
pub(crate) fn queued(st: &AppState, t: &Thread) {
    if t.kind == "worker" {
        if let Err(e) = write(st, t, Kind::Queued, crate::store::now_ms()) {
            eprintln!("council: couldn't record a throughput event: {e:#}");
        }
    }
}

pub(crate) fn events(c: &Connection, until: i64) -> Result<Vec<Event>> {
    init(c)?;
    let mut stmt = c.prepare(
        "SELECT at,thread,generation,kind,local,capacity,deps,project FROM throughput_events
         WHERE at <= ? ORDER BY at, seq",
    )?;
    let rows = stmt.query_map([until], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, i64>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, bool>(4)?,
            r.get::<_, u32>(5)?,
            r.get::<_, String>(6)?,
            r.get::<_, String>(7)?,
        ))
    })?;
    let mut out = vec![];
    for row in rows {
        let (at, thread, generation, kind, local, capacity, deps, project) = row?;
        let Some(kind) = Kind::parse(&kind) else { continue };
        let deps = serde_json::from_str(&deps).unwrap_or_default();
        out.push(Event { at, project, thread, generation, kind, local, capacity, deps });
    }
    Ok(out)
}

#[derive(Debug, Default, PartialEq, Serialize)]
pub(crate) struct Latency {
    pub count: usize,
    pub median_ms: Option<i64>,
    pub p90_ms: Option<i64>,
    pub max_ms: Option<i64>,
}

impl Latency {
    fn of(mut v: Vec<i64>) -> Self {
        v.sort_unstable();
        let rank = |p: usize| v.get(((v.len() * p).div_ceil(100)).saturating_sub(1)).copied();
        Latency { count: v.len(), median_ms: rank(50), p90_ms: rank(90), max_ms: v.last().copied() }
    }
}

#[derive(Debug, Default, PartialEq, Serialize)]
pub(crate) struct Report {
    pub from_ms: i64,
    pub until_ms: i64,
    /// Local worker slots (max_workers) at the end of the window.
    pub local_slots: u32,
    pub busy_slots_now: u32,
    pub peak_busy_slots: u32,
    /// Running local worker time inside the window.
    pub busy_slot_ms: i64,
    pub capacity_slot_ms: i64,
    /// busy_slot_ms / capacity_slot_ms, 0 to 1.
    pub utilization: Option<f64>,
    /// Free local slot time while launched work was already ready and waiting.
    pub idle_slot_ms_while_ready: i64,
    /// Local workers that left the queue. Direct starts never waited and count only as busy time.
    pub launches: usize,
    /// Workers in the cloud or on another computer that left the queue. They take no slot here.
    pub cloud_launches: usize,
    pub completions: usize,
    /// A second launch of the same worker generation, or a running worker entering a running status again.
    pub duplicate_launches: usize,
    /// From the later of queueing and the last prerequisite's completion to launch.
    pub ready_to_launch: Latency,
    /// From the last prerequisite's completion to the dependent's launch.
    pub prerequisite_to_launch: Latency,
}

/// Replay events into measurements for `[from, until]`. Events before `from`
/// set the state at its start. Waits count only for launches inside the window.
pub(crate) fn report(events: &[Event], from: i64, until: i64) -> Report {
    let mut r = Report { from_ms: from, until_ms: until, ..Default::default() };
    // First pass: when each worker last entered the queue and finished.
    let mut done: HashMap<&str, i64> = HashMap::new();
    let mut queued: HashMap<&str, i64> = HashMap::new();
    let mut launched: HashSet<(&str, i64)> = HashSet::new();
    // Local wait intervals, as +1/-1 steps on the timeline.
    let mut waits: BTreeMap<i64, i64> = BTreeMap::new();
    let (mut ready_samples, mut prereq_samples) = (vec![], vec![]);
    for e in events {
        match e.kind {
            Kind::Queued => {
                queued.insert(&e.thread, e.at);
            }
            Kind::Done => {
                done.insert(&e.thread, e.at);
            }
            Kind::Launch => {
                let duplicate = !launched.insert((&e.thread, e.generation));
                let in_window = (from..=until).contains(&e.at);
                if in_window && duplicate {
                    r.duplicate_launches += 1;
                }
                let prereq = e.deps.iter().map(|d| done.get(d.as_str()).copied()).collect::<Option<Vec<_>>>();
                let prereq = prereq.and_then(|v| v.into_iter().max());
                let ready = match (queued.remove(e.thread.as_str()), prereq) {
                    (Some(q), Some(p)) => Some(q.max(p)),
                    (q, p) => q.or(p),
                }
                .filter(|&at| at <= e.at);
                if in_window && !duplicate {
                    if e.local {
                        r.launches += 1;
                    } else {
                        r.cloud_launches += 1;
                    }
                    if let Some(p) = prereq.filter(|&p| p <= e.at && !e.deps.is_empty()) {
                        prereq_samples.push(e.at - p);
                    }
                    if let Some(ready) = ready {
                        ready_samples.push(e.at - ready);
                    }
                }
                if e.local && !duplicate {
                    if let Some(ready) = ready {
                        *waits.entry(ready).or_default() += 1;
                        *waits.entry(e.at).or_default() -= 1;
                    }
                }
            }
            Kind::Busy | Kind::Free | Kind::Restart => {}
        }
    }
    r.ready_to_launch = Latency::of(ready_samples);
    r.prerequisite_to_launch = Latency::of(prereq_samples);

    // Second pass: integrate busy slots, capacity and ready waits over time.
    let mut busy: HashSet<&str> = HashSet::new();
    let mut capacity = events.first().map(|e| e.capacity).unwrap_or(0);
    let mut waiting = 0i64;
    let mut waits = waits.into_iter().peekable();
    let mut t = i64::MIN;
    let advance = |to: i64, busy: usize, capacity: u32, waiting: i64, r: &mut Report, t: &mut i64| {
        let (a, b) = ((*t).max(from), to.min(until));
        if b > a {
            let dt = b - a;
            let busy = busy as i64;
            r.busy_slot_ms += busy.min(capacity as i64) * dt;
            r.capacity_slot_ms += capacity as i64 * dt;
            r.idle_slot_ms_while_ready += (capacity as i64 - busy).max(0).min(waiting.max(0)) * dt;
        }
        *t = to;
    };
    let mut entered = false;
    for e in events.iter().filter(|e| e.local) {
        if e.at >= from && !entered {
            entered = true;
            r.peak_busy_slots = busy.len() as u32;
        }
        while let Some((at, _)) = waits.peek().filter(|(at, _)| *at <= e.at) {
            let at = *at;
            advance(at, busy.len(), capacity, waiting, &mut r, &mut t);
            waiting += waits.next().unwrap().1;
        }
        advance(e.at, busy.len(), capacity, waiting, &mut r, &mut t);
        capacity = e.capacity;
        match e.kind {
            Kind::Launch | Kind::Busy => {
                if !busy.insert(&e.thread) && (from..=until).contains(&e.at) && e.kind == Kind::Busy {
                    r.duplicate_launches += 1;
                }
            }
            Kind::Free | Kind::Done => {
                busy.remove(e.thread.as_str());
            }
            Kind::Restart => busy.clear(),
            Kind::Queued => {}
        }
        if (from..=until).contains(&e.at) {
            r.peak_busy_slots = r.peak_busy_slots.max(busy.len() as u32);
        }
        if e.kind == Kind::Done && (from..=until).contains(&e.at) {
            r.completions += 1;
        }
    }
    for (at, step) in waits {
        advance(at, busy.len(), capacity, waiting, &mut r, &mut t);
        waiting += step;
    }
    advance(until, busy.len(), capacity, waiting, &mut r, &mut t);
    r.completions += events
        .iter()
        .filter(|e| !e.local && e.kind == Kind::Done && (from..=until).contains(&e.at))
        .count();
    if !entered {
        r.peak_busy_slots = busy.len() as u32;
    }
    r.local_slots = capacity;
    r.busy_slots_now = busy.len() as u32;
    r.utilization = (r.capacity_slot_ms > 0).then(|| r.busy_slot_ms as f64 / r.capacity_slot_ms as f64);
    r
}

/// Longest window a caller may ask for, matching retention.
pub(crate) const MAX_WINDOW_MINUTES: u32 = 14 * 24 * 60;

/// Measurements for the last `minutes` (default one hour), across all projects
/// because local slots are shared. Aggregate counts only.
pub(crate) fn summary(st: &AppState, minutes: Option<u32>) -> Result<Report> {
    let minutes = minutes.unwrap_or(60).clamp(1, MAX_WINDOW_MINUTES);
    let until = crate::store::now_ms();
    let events = events(&st.store.conn(), until)?;
    let mut r = report(&events, until - minutes as i64 * 60_000, until);
    // The slot count may have changed since the last event.
    r.local_slots = st.settings().max_workers;
    Ok(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(at: i64, thread: &str, kind: Kind) -> Event {
        Event { at, project: String::new(), thread: thread.into(), generation: 0, kind, local: true, capacity: 2, deps: vec![] }
    }

    fn launch(at: i64, thread: &str, deps: &[&str]) -> Event {
        Event { deps: deps.iter().map(|d| d.to_string()).collect(), ..ev(at, thread, Kind::Launch) }
    }

    #[test]
    fn classifies_status_changes() {
        assert_eq!(classify("queued", "starting"), [Kind::Launch]);
        assert_eq!(classify("idle", "working"), [Kind::Busy]);
        assert_eq!(classify("working", "idle"), [Kind::Free]);
        assert_eq!(classify("working", "done"), [Kind::Free, Kind::Done]);
        assert_eq!(classify("failed", "queued"), [Kind::Queued]);
        assert_eq!(classify("working", "waiting_for_you"), []);
        assert_eq!(classify("idle", "done"), [Kind::Done]);
    }

    #[test]
    fn measures_utilization_idle_slots_and_release_latency() {
        // Two slots. A runs 0..100 and finishes. B depends on A and is queued
        // at 0, but launches only at 130: 30 ms of a free slot while ready.
        // C is independent, queued at 0 and launched at 10.
        let events = vec![
            ev(0, "a", Kind::Queued),
            ev(0, "b", Kind::Queued),
            ev(0, "c", Kind::Queued),
            launch(0, "a", &[]),
            launch(10, "c", &[]),
            ev(100, "a", Kind::Free),
            ev(100, "a", Kind::Done),
            launch(130, "b", &["a"]),
            ev(200, "b", Kind::Free),
            ev(200, "c", Kind::Free),
        ];
        let r = report(&events, 0, 200);
        assert_eq!(r.capacity_slot_ms, 400);
        // a 100 + c 190 + b 70.
        assert_eq!(r.busy_slot_ms, 360);
        assert_eq!(r.utilization, Some(0.9));
        // c waited 0..10 with one free slot; b waited 100..130 with one free slot.
        assert_eq!(r.idle_slot_ms_while_ready, 40);
        assert_eq!((r.launches, r.completions, r.duplicate_launches), (3, 1, 0));
        assert_eq!(r.peak_busy_slots, 2);
        assert_eq!(r.busy_slots_now, 0);
        assert_eq!(r.prerequisite_to_launch, Latency { count: 1, median_ms: Some(30), p90_ms: Some(30), max_ms: Some(30) });
        assert_eq!(r.ready_to_launch.count, 3);
        assert_eq!(r.ready_to_launch.max_ms, Some(30));
    }

    #[test]
    fn full_slots_are_not_idle_and_duplicates_are_counted() {
        let mut events = vec![
            ev(0, "a", Kind::Queued),
            ev(0, "b", Kind::Queued),
            ev(0, "c", Kind::Queued),
            launch(0, "a", &[]),
            launch(0, "b", &[]),
            // Both slots busy: c waits without any idle slot.
            ev(50, "a", Kind::Free),
            launch(50, "c", &[]),
            // A second launch of the same generation.
            launch(60, "c", &[]),
        ];
        events.push(ev(70, "b", Kind::Busy));
        let r = report(&events, 0, 100);
        assert_eq!(r.idle_slot_ms_while_ready, 0);
        assert_eq!(r.duplicate_launches, 2);
        assert_eq!(r.launches, 3);
        assert_eq!(r.busy_slots_now, 2);
    }

    #[test]
    fn window_clips_history_and_cloud_takes_no_slot() {
        let mut cloud = launch(20, "z", &[]);
        cloud.local = false;
        let events = vec![launch(0, "a", &[]), cloud, ev(150, "a", Kind::Free)];
        let r = report(&events, 100, 200);
        assert_eq!(r.busy_slot_ms, 50);
        assert_eq!(r.capacity_slot_ms, 200);
        assert_eq!(r.peak_busy_slots, 1);
        // Launches before the window are state, not counts.
        assert_eq!((r.launches, r.cloud_launches), (0, 0));
        let r = report(&events, 0, 200);
        assert_eq!((r.launches, r.cloud_launches), (1, 1));
    }

    #[test]
    fn restart_frees_every_local_slot() {
        let events = vec![launch(0, "a", &[]), ev(0, "b", Kind::Busy), ev(40, "", Kind::Restart)];
        let r = report(&events, 0, 100);
        assert_eq!(r.busy_slot_ms, 80);
        assert_eq!(r.busy_slots_now, 0);
        assert_eq!(r.peak_busy_slots, 2);
    }

    #[test]
    fn empty_history() {
        let r = report(&[], 0, 100);
        assert_eq!(r.utilization, None);
        assert_eq!(r.ready_to_launch, Latency::default());
    }

    #[test]
    fn events_round_trip() {
        let c = Connection::open_in_memory().unwrap();
        init(&c).unwrap();
        c.execute(
            "INSERT INTO throughput_events(at,project,thread,generation,kind,local,capacity,deps)
             VALUES (5,'p','t',1,'launch',1,3,'[\"d\"]'), (6,'p','t',1,'bogus',1,3,'[]')",
            [],
        )
        .unwrap();
        let e = events(&c, 10).unwrap();
        assert_eq!(e, [Event { at: 5, project: "p".into(), thread: "t".into(), generation: 1, kind: Kind::Launch, local: true, capacity: 3, deps: vec!["d".into()] }]);
    }
}
