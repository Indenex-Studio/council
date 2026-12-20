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
use std::collections::HashMap;

/// Project, task and queue generation.
pub(crate) type Key = (String, String, i64);

/// Verdicts from one queue pass. True passed every admission check but is still
/// waiting, false was held. A missing key was not evaluated and stays unknown.
pub(crate) type Evidence = HashMap<Key, bool>;

#[derive(Default)]
struct Progress {
    scan: Option<Scan>,
    /// Position in the current scan and the last counts seen at each position.
    page: usize,
    seen: Vec<DispatchHealth>,
    unavailable: bool,
}

#[derive(Default)]
pub(crate) struct State {
    ready_since: HashMap<Key, i64>,
    projects: HashMap<String, Progress>,
}

impl State {
    /// A clock survives only while consecutive passes find the same queue
    /// generation ready. A hold or an unevaluated pass restarts it.
    fn observe(&mut self, evidence: &Evidence, now: i64) {
        self.ready_since = evidence
            .iter()
            .filter(|(_, ready)| **ready)
            .map(|(key, _)| (key.clone(), self.ready_since.get(key).copied().unwrap_or(now)))
            .collect();
    }

    fn page(
        &mut self,
        db: &Connection,
        project: &str,
        now: i64,
        coordinator: Coordinator,
        evidence: &Evidence,
    ) -> rusqlite::Result<DispatchHealth> {
        let ready_since = &self.ready_since;
        self.projects
            .entry(project.to_owned())
            .or_default()
            .scan
            .get_or_insert_with(|| Scan::new(project))
            .page(db, now, coordinator, |project, id, generation| {
                let key = (project.to_owned(), id.to_owned(), generation);
                match (ready_since.get(&key), evidence.get(&key)) {
                    (Some(&since_ms), _) => Eligibility::Ready { since_ms },
                    (None, Some(_)) => Eligibility::Held,
                    (None, None) => Eligibility::Unknown,
                }
            })
    }

    /// The line to log, if these counts changed. Ages always move, so they are
    /// reported but never count as a change.
    fn report(&mut self, project: &str, sample: rusqlite::Result<DispatchHealth>) -> Option<String> {
        let p = self.projects.entry(project.to_owned()).or_default();
        let Ok(mut health) = sample else {
            return (!std::mem::replace(&mut p.unavailable, true)).then(|| "unavailable".into());
        };
        p.unavailable = false;
        let line = serde_json::to_string(&health).ok();
        let (page, more) = (p.page, health.more);
        health.oldest_eligible_age_ms = None;
        let changed = match p.seen.get_mut(page) {
            Some(last) => std::mem::replace(last, health) != p.seen[page],
            None => {
                let noteworthy = health != DispatchHealth::default();
                p.seen.push(health);
                noteworthy
            }
        };
        if more {
            p.page += 1;
        } else {
            p.seen.truncate(page + 1);
            p.page = 0;
            p.scan = None;
        }
        line.filter(|_| changed)
    }

    #[cfg(test)]
    pub(crate) fn first_page(&self, project: &str) -> Option<&DispatchHealth> {
        self.projects.get(project)?.seen.first()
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

/// One page per project on the existing heartbeat. Missing evidence (the pass
/// stopped early) makes every candidate unknown and restarts the clocks.
pub(super) async fn sample(st: &AppState, projects: &[Project], now: i64, evidence: Option<Evidence>) {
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
    let evidence = evidence.unwrap_or_default();
    state.observe(&evidence, now);
    state.projects.retain(|id, _| projects.iter().any(|p| p.id == *id));
    for (p, seat) in projects.iter().zip(seats) {
        let page = state.page(&st.store.conn(), &p.id, now, seat, &evidence);
        if let Some(line) = state.report(&p.id, page) {
            eprintln!("council: dispatch health {line}");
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

    #[test]
    fn ready_clock_needs_consecutive_passes_on_one_generation() {
        let store = Store::in_memory().unwrap();
        let (project, keys) = queue(&store, 1);
        let key = &keys[0];
        let mut state = State::default();
        let mut pass = |now, evidence: Evidence| {
            state.observe(&evidence, now);
            let health = state.page(&store.conn(), &project, now, Coordinator::Unknown, &evidence).unwrap();
            let counts = (health.ready_but_idle, health.held_tasks, health.unknown_tasks);
            let age = health.oldest_eligible_age_ms;
            state.report(&project, Ok(health));
            (counts, age)
        };
        let ready = || Evidence::from([(key.clone(), true)]);
        assert_eq!(pass(100, ready()), ((1, 0, 0), Some(0)));
        assert_eq!(pass(160, ready()), ((1, 0, 0), Some(60)));
        assert_eq!(pass(200, Evidence::from([(key.clone(), false)])), ((0, 1, 0), None));
        assert_eq!(pass(300, ready()), ((1, 0, 0), Some(0)), "a hold restarts the clock");
        assert_eq!(pass(400, Evidence::new()), ((0, 0, 1), None), "unevaluated is never ready");
        assert_eq!(pass(500, ready()), ((1, 0, 0), Some(0)), "lost history restarts the clock");
        let stale = (key.0.clone(), key.1.clone(), 1);
        assert_eq!(pass(600, Evidence::from([(stale, true)])), ((0, 0, 1), None), "another generation");
    }

    #[test]
    fn each_project_keeps_its_own_scan_position() {
        let store = Store::in_memory().unwrap();
        let (large, keys) = queue(&store, 33);
        let (small, other) = queue(&store, 1);
        let evidence: Evidence = keys.into_iter().chain(other).map(|key| (key, false)).collect();
        let mut state = State::default();
        let before = store.change_count();
        for (held, more) in [(32, true), (1, false), (32, true)] {
            for (project, expected) in [(&large, (held, more)), (&small, (1, false))] {
                let health = state.page(&store.conn(), project, 1, Coordinator::Unknown, &evidence).unwrap();
                assert_eq!((health.held_tasks, health.more), expected);
                state.report(project, Ok(health));
            }
        }
        assert_eq!(store.change_count(), before, "read only");
    }

    #[test]
    fn log_lines_are_redacted_and_only_follow_changes() {
        let store = Store::in_memory().unwrap();
        let (project, keys) = queue(&store, 1);
        let mut state = State::default();
        let mut pass = |now, evidence: Evidence| {
            state.observe(&evidence, now);
            let page = state.page(&store.conn(), &project, now, Coordinator::Unknown, &evidence);
            state.report(&project, page)
        };
        let line = pass(100, Evidence::from([(keys[0].clone(), true)])).unwrap();
        assert!(line.contains("\"ready_but_idle\":1"), "{line}");
        assert!(!line.contains("private") && !line.contains(&keys[0].0) && !line.contains(&keys[0].1));
        assert!(pass(200, Evidence::from([(keys[0].clone(), true)])).is_none(), "only the age moved");
        assert!(pass(300, Evidence::from([(keys[0].clone(), false)])).is_some());

        assert!(state.report("quiet", Ok(DispatchHealth::default())).is_none());
        let error = || Err(rusqlite::Error::InvalidColumnName("private-column".into()));
        assert_eq!(state.report(&project, error()).as_deref(), Some("unavailable"));
        assert!(state.report(&project, error()).is_none(), "reported once");
    }
}
