//! Host side of T244's dispatch diagnostics. The heartbeat's queue pass supplies
//! the evidence and this reads one page per project. It never wakes, notifies or
//! starts anything. Only aggregate counts reach the log, with no project, task,
//! owner or error text.
use super::{AppState, Project};
use crate::optimization::{
    dispatch_health::{Coordinator, DispatchHealth, Eligibility, Scan},
    notices,
};
use rusqlite::Connection;
use std::{cell::Cell, collections::HashMap};

/// Project, task and queue generation.
pub(crate) type Key = (String, String, i64);

/// Workers visited by one queue pass. True passed every admission check but is
/// still waiting, false was held and None was visited without reaching a verdict.
/// A missing key was not visited.
pub(crate) type Evidence = HashMap<Key, Option<bool>>;

/// One bounded page of the global queue, and whether it touched either end.
pub(crate) struct Pass {
    pub evidence: Evidence,
    pub from_head: bool,
    pub to_tail: bool,
}

#[derive(Clone, Copy)]
enum Verdict {
    Ready { since: i64 },
    Held,
    Unknown,
}

/// What the latest visit found, and when. Later passes may look elsewhere.
struct Visit {
    verdict: Verdict,
    pass: u64,
    at: i64,
}

/// When the start checks found a worker held: first, last, and the longest time between two of them.
/// In between it may have been ready, whether or not anyone looked.
#[derive(Clone, Copy)]
pub(crate) struct Held {
    pub first: i64,
    pub last: i64,
    pub widest: i64,
}

/// A time in which every check found a worker ready to start.
struct Ready {
    since: i64,
    seen: i64,
    /// Nothing else was found since.
    open: bool,
}

/// Ready for this long is a stall. A longer time without a check says nothing about it either way,
/// for example because the computer slept.
pub(crate) const STALLED: i64 = 30 * 60 * 1000;

/// Workers remembered as held or ready, and for how long after the last time.
const HELD: usize = 2000;
const HELD_MS: i64 = 24 * 60 * 60 * 1000;

/// Totals over one complete project scan.
#[derive(Debug, Default, PartialEq, serde::Serialize)]
pub(crate) struct Total {
    #[serde(flatten)]
    pub health: DispatchHealth,
    /// Ready when last visited, but not checked again by the sampling pass.
    pub ready_at_last_visit: usize,
    /// Age at that visit. It does not grow until another visit confirms it.
    pub oldest_last_visit_age_ms: Option<i64>,
    /// Never visited, for example queued behind the current position.
    pub not_visited: usize,
}

impl Total {
    fn add(&mut self, page: Total) {
        let (sum, h) = (&mut self.health, page.health);
        sum.ready_but_idle += h.ready_but_idle;
        sum.oldest_eligible_age_ms = sum.oldest_eligible_age_ms.max(h.oldest_eligible_age_ms);
        sum.held_tasks += h.held_tasks;
        sum.unknown_tasks += h.unknown_tasks;
        sum.recovery_holds += h.recovery_holds;
        sum.unacknowledged_wakes += h.unacknowledged_wakes;
        sum.held_wakes += h.held_wakes;
        sum.unknown_wakes += h.unknown_wakes;
        sum.restart_gaps += h.restart_gaps;
        self.ready_at_last_visit += page.ready_at_last_visit;
        self.oldest_last_visit_age_ms = self.oldest_last_visit_age_ms.max(page.oldest_last_visit_age_ms);
        self.not_visited += page.not_visited;
    }

    /// Drop what moves with time or coverage alone, leaving comparable counts.
    fn comparable(mut self) -> Self {
        self.health.ready_but_idle += std::mem::take(&mut self.ready_at_last_visit);
        self.health.oldest_eligible_age_ms = None;
        self.oldest_last_visit_age_ms = None;
        self.not_visited = 0;
        self
    }
}

#[derive(Default)]
struct Progress {
    scan: Option<Scan>,
    total: Total,
    /// Comparable counts from the last complete scan.
    last: Total,
    unavailable: bool,
}

#[derive(Default)]
pub(crate) struct State {
    visits: HashMap<Key, Visit>,
    /// Outlasts the visits, so a worker's wait can be judged once it has left the queue.
    held: HashMap<Key, Held>,
    ready: HashMap<Key, Vec<Ready>>,
    pass: u64,
    cycle_start: u64,
    /// The queue was read from head to tail since the history began.
    covered: bool,
    projects: HashMap<String, Progress>,
    #[cfg(test)]
    pub(crate) lines: Vec<String>,
}

impl State {
    /// A ready clock survives passes that did not visit the worker. A visit that
    /// finds anything else, or another queue generation, restarts it.
    pub(crate) fn observe(&mut self, pass: Pass, now: i64) {
        self.pass += 1;
        // What is forgotten counts as not known.
        if self.held.len() > HELD {
            self.held.clear();
        }
        if self.ready.len() > HELD {
            self.ready.clear();
        }
        if pass.from_head {
            self.cycle_start = self.pass;
        }
        for (key, ready) in pass.evidence {
            let verdict = match (ready, self.visits.get(&key).map(|v| v.verdict)) {
                (Some(true), Some(Verdict::Ready { since })) => Verdict::Ready { since },
                (Some(true), _) => Verdict::Ready { since: now },
                (Some(false), _) => Verdict::Held,
                (None, _) => Verdict::Unknown,
            };
            if ready == Some(false) {
                let h = self.held.entry(key.clone()).or_insert(Held { first: now, last: now, widest: 0 });
                h.widest = h.widest.max(now - h.last);
                h.last = now;
            }
            self.note_ready(&key, ready == Some(true), now);
            self.visits.insert(key, Visit { verdict, pass: self.pass, at: now });
        }
        if pass.to_tail && self.cycle_start > 0 {
            self.covered = true;
            // Anything a whole cycle missed is no longer waiting.
            let start = self.cycle_start;
            self.visits.retain(|_, v| v.pass >= start);
            self.held.retain(|_, h| now - h.last < HELD_MS);
            self.ready.retain(|_, times| {
                times.retain(|t| now - t.seen < HELD_MS);
                !times.is_empty()
            });
        }
    }

    /// Only times long enough for a stall are kept once something else was found.
    fn note_ready(&mut self, key: &Key, ready: bool, now: i64) {
        if let Some(t) = self.ready.get_mut(key).and_then(|times| times.last_mut()).filter(|t| ready && t.open && now - t.seen <= STALLED) {
            t.seen = now;
            return;
        }
        if let Some(times) = self.ready.get_mut(key) {
            times.retain(|t| t.seen - t.since >= STALLED);
            times.iter_mut().for_each(|t| t.open = false);
        }
        if ready {
            self.ready.entry(key.clone()).or_default().push(Ready { since: now, seen: now, open: true });
        }
    }

    /// When workers were found ready to start for at least [`STALLED`], also since they left the
    /// queue: from the first check of that time to the last, by thread. A worker that came back to
    /// the queue in between may have one time for both waits.
    pub(crate) fn stalls(&self) -> HashMap<String, Vec<(i64, i64)>> {
        let mut out: HashMap<String, Vec<(i64, i64)>> = HashMap::new();
        for ((_, id, _), times) in &self.ready {
            for t in times.iter().filter(|t| t.seen - t.since >= STALLED) {
                out.entry(id.clone()).or_default().push((t.since, t.seen));
            }
        }
        out
    }

    /// When the start checks found workers held, by thread and queue generation.
    pub(crate) fn held(&self) -> HashMap<(String, i64), Held> {
        self.held.iter().map(|((_, id, generation), h)| ((id.clone(), *generation), *h)).collect()
    }

    /// The pass stopped early. Nothing about the queue can be carried over.
    fn lose_history(&mut self) {
        self.visits.clear();
        self.ready.values_mut().flatten().for_each(|t| t.open = false);
        self.cycle_start = 0;
        self.covered = false;
        for p in self.projects.values_mut() {
            p.scan = None;
            p.total = Total::default();
        }
    }

    fn page(
        &mut self,
        db: &Connection,
        project: &str,
        now: i64,
        coordinator: Coordinator,
    ) -> rusqlite::Result<Total> {
        let (visits, pass) = (&self.visits, self.pass);
        // T244 has one unknown bucket. Count the two separate cases here.
        let (stale, unvisited, age) = (Cell::new(0), Cell::new(0), Cell::new(None));
        let mut health = self
            .projects
            .entry(project.to_owned())
            .or_default()
            .scan
            .get_or_insert_with(|| Scan::new(project))
            .page(db, now, coordinator, |project, id, generation| {
                let Some(visit) = visits.get(&(project.to_owned(), id.to_owned(), generation)) else {
                    unvisited.set(unvisited.get() + 1);
                    return Eligibility::Unknown;
                };
                match visit.verdict {
                    Verdict::Ready { since } if visit.pass == pass => Eligibility::Ready { since_ms: since },
                    Verdict::Ready { since } => {
                        stale.set(stale.get() + 1);
                        age.set(age.get().max(Some(visit.at.saturating_sub(since).max(0))));
                        Eligibility::Unknown
                    }
                    Verdict::Held => Eligibility::Held,
                    Verdict::Unknown => Eligibility::Unknown,
                }
            })?;
        health.unknown_tasks -= stale.get() + unvisited.get();
        Ok(Total {
            health,
            ready_at_last_visit: stale.get(),
            oldest_last_visit_age_ms: age.get(),
            not_visited: unvisited.get(),
        })
    }

    /// The line to log once a complete scan differs from the previous one.
    fn report(&mut self, project: &str, sample: rusqlite::Result<Total>) -> Option<String> {
        let p = self.projects.entry(project.to_owned()).or_default();
        let Ok(page) = sample else {
            return (!std::mem::replace(&mut p.unavailable, true)).then(|| "unavailable".into());
        };
        p.unavailable = false;
        let more = page.health.more;
        p.total.add(page);
        if more {
            return None;
        }
        p.scan = None;
        let total = std::mem::take(&mut p.total);
        let line = serde_json::to_string(&total).ok();
        let total = total.comparable();
        let changed = total != p.last;
        p.last = total;
        line.filter(|_| changed)
    }

    #[cfg(test)]
    pub(crate) fn last(&self, project: &str) -> Option<&DispatchHealth> {
        self.projects.get(project).map(|p| &p.last.health)
    }
}

/// Would a wake reach this seat now? These are the checks in coordinator::wake
/// and notices::take, without consuming a page or starting the seat.
async fn seat(st: &AppState, project: &str) -> Coordinator {
    let c = match st.store.seat_thread(project, "coordinator") {
        Ok(Some(c)) => c,
        Ok(None) => return Coordinator::Held,
        Err(_) => return Coordinator::Unknown,
    };
    let registered = st.workers.lock().await.get(&c.id).map(|seat| seat.accepts_notes(c.generation));
    let open = match registered {
        Some(accepts) => accepts && c.status == "idle",
        None => c.session_id.is_some() && matches!(c.status.as_str(), "idle" | "stopped"),
    };
    let Some(owner) = c.account_id.as_deref().filter(|_| open) else {
        return Coordinator::Held;
    };
    let (Ok(account), Ok(exhausted)) = (
        st.store.account(owner),
        crate::orchestration::has_exhausted_window(&st.store, owner),
    ) else {
        return Coordinator::Unknown;
    };
    let held = exhausted
        || account.kind.as_str() != c.backend
        || crate::chats::limits(st).iter().any(|l| l.account_id == owner && l.limited)
        || st.store.check_seat(project, "coordinator", &c.id, owner, c.generation, false).is_err()
        || crate::orchestration::launch(
            &st.store,
            &st.settings(),
            &account,
            Some(project),
            Some(&c.id),
            c.model.as_deref(),
            None,
        )
        .is_err();
    if held { Coordinator::Held } else { Coordinator::Available }
}

/// One page per project on the existing heartbeat. Nothing is read until the
/// queue pass has covered the whole queue once, so a first sample is complete.
pub(super) async fn sample(st: &AppState, projects: &[Project], now: i64, pass: Option<Pass>) {
    let mut seats = Vec::with_capacity(projects.len());
    let enabled = notices::enabled(st);
    if enabled {
        for p in projects {
            // Seat availability only qualifies an outstanding wake.
            seats.push(if notices::pending(st, &p.id) { seat(st, &p.id).await } else { Coordinator::Unknown });
        }
    }
    let mut state = st.dispatch_health.lock().unwrap_or_else(|p| p.into_inner());
    if !enabled {
        *state = State::default();
        return;
    }
    state.projects.retain(|id, _| projects.iter().any(|p| p.id == *id));
    let available = pass.is_some();
    match pass {
        Some(pass) => state.observe(pass, now),
        None => state.lose_history(),
    }
    if available && !state.covered {
        return;
    }
    for (p, seat) in projects.iter().zip(seats) {
        let page = if available {
            state.page(&st.store.conn(), &p.id, now, seat)
        } else {
            Err(rusqlite::Error::QueryReturnedNoRows)
        };
        if let Some(line) = state.report(&p.id, page) {
            eprintln!("council: dispatch health {line}");
            #[cfg(test)]
            state.lines.push(line);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{ProjectInput, Store};

    /// The real schema, with `n` queued and enrolled workers in one project.
    fn queue(store: &Store, n: usize) -> (String, Vec<Key>) {
        notices::configure(store, true).unwrap();
        let p = store
            .create_project(&ProjectInput { name: format!("private-{n}"), short: format!("p{n}"), ..Default::default() })
            .unwrap();
        let mut keys = vec![];
        for _ in 0..n {
            let t = store
                .create_thread(&p.id, "private-title", "private-task", "codex", "private-owner", None, "read_only", "user")
                .unwrap();
            store.set_thread_kind_status_queued(&t.id).unwrap();
            store
                .conn()
                .execute(
                    "INSERT INTO optimization_work_queue(project,id,definition) VALUES(?,?,'{}')",
                    [&p.id, &t.id],
                )
                .unwrap();
            keys.push((p.id.clone(), t.id, 0));
        }
        (p.id, keys)
    }

    fn pass(evidence: impl IntoIterator<Item = (Key, Option<bool>)>, from_head: bool, to_tail: bool) -> Pass {
        Pass { evidence: evidence.into_iter().collect(), from_head, to_tail }
    }

    #[test]
    fn ready_clock_survives_unvisited_passes_without_claiming_freshness() {
        let store = Store::in_memory().unwrap();
        let (project, keys) = queue(&store, 1);
        let key = &keys[0];
        let mut state = State::default();
        let mut step = |now, visit: Option<Option<bool>>, from_head| {
            state.observe(pass(visit.map(|v| (key.clone(), v)), from_head, !from_head), now);
            let t = state.page(&store.conn(), &project, now, Coordinator::Unknown).unwrap();
            let counts = (t.health.ready_but_idle, t.ready_at_last_visit, t.health.held_tasks, t.health.unknown_tasks, t.not_visited);
            let ages = (t.health.oldest_eligible_age_ms, t.oldest_last_visit_age_ms);
            state.report(&project, Ok(t));
            (counts, ages)
        };
        assert_eq!(step(50, None, true), ((0, 0, 0, 0, 1), (None, None)), "not visited");
        assert_eq!(step(60, Some(None), false), ((0, 0, 0, 1, 0), (None, None)), "evaluated, unknown");
        assert_eq!(step(100, Some(Some(true)), true), ((1, 0, 0, 0, 0), (Some(0), None)));
        assert_eq!(step(160, Some(Some(true)), true), ((1, 0, 0, 0, 0), (Some(60), None)));
        assert_eq!(step(200, None, false), ((0, 1, 0, 0, 0), (None, Some(60))), "last visit only");
        assert_eq!(step(300, Some(Some(true)), true), ((1, 0, 0, 0, 0), (Some(200), None)), "clock kept");
        assert_eq!(step(400, Some(Some(false)), true), ((0, 0, 1, 0, 0), (None, None)));
        assert_eq!(step(500, Some(Some(true)), true), ((1, 0, 0, 0, 0), (Some(0), None)), "hold restarts it");
        store.conn().execute("UPDATE optimization_work_queue SET generation=1", []).unwrap();
        assert_eq!(step(600, Some(Some(true)), true), ((0, 0, 0, 0, 1), (None, None)), "another generation");
    }

    #[test]
    fn each_project_compares_only_complete_scans() {
        let store = Store::in_memory().unwrap();
        let (large, keys) = queue(&store, 33);
        let (small, other) = queue(&store, 1);
        let mut state = State::default();
        state.observe(pass(keys.into_iter().chain(other).map(|k| (k, Some(false))), true, true), 1);
        let before = store.change_count();
        let mut lines = vec![];
        for _ in 0..4 {
            for project in [&large, &small] {
                let page = state.page(&store.conn(), project, 1, Coordinator::Unknown);
                lines.push(state.report(project, page).is_some());
            }
        }
        assert_eq!(lines, [false, true, true, false, false, false, false, false]);
        assert_eq!(state.last(&large).unwrap().held_tasks, 33);
        assert_eq!(state.last(&small).unwrap().held_tasks, 1);
        assert_eq!(store.change_count(), before, "read only");
    }

    #[test]
    fn log_lines_are_redacted_and_only_follow_changes() {
        let store = Store::in_memory().unwrap();
        let (project, keys) = queue(&store, 1);
        let mut state = State::default();
        let mut step = |now, ready| {
            state.observe(pass([(keys[0].clone(), Some(ready))], true, true), now);
            let page = state.page(&store.conn(), &project, now, Coordinator::Unknown);
            state.report(&project, page)
        };
        let line = step(100, true).unwrap();
        assert!(line.contains("\"ready_but_idle\":1"), "{line}");
        assert!(!line.contains("private") && !line.contains(&keys[0].0) && !line.contains(&keys[0].1));
        assert!(step(200, true).is_none(), "only the age moved");
        assert!(step(300, false).is_some());

        assert!(state.report("quiet", Ok(Total::default())).is_none());
        let error = || Err(rusqlite::Error::InvalidColumnName("private-column".into()));
        assert_eq!(state.report(&project, error()).as_deref(), Some("unavailable"));
        assert!(state.report(&project, error()).is_none(), "reported once");
    }
}
