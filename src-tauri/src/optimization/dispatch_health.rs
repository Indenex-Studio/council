//! Read-only samples of T226's enrolled queue and durable coordinator journal.
//! A queue position is not a clock. Thread updates can predate the release of
//! the last prerequisite. Only the host observes when live holds clear.

use rusqlite::{params, Connection, Params, Row};

const PAGE_SIZE: usize = 32;

/// Fresh evidence for (project, task, queue generation). Include verified
/// prerequisites, planner, owner, route, approval, registry and capacity checks.
/// Reset the clock on a hold, changed assignment or lost observation history.
#[derive(Clone, Copy)]
pub(crate) enum Eligibility {
    Ready { since_ms: i64 },
    Held,
    Unknown,
}

/// A busy, dormant, absent or limited coordinator can legitimately defer a
/// wake. Its availability has no bearing on admission of an independent worker.
#[derive(Clone, Copy)]
pub(crate) enum Coordinator {
    Available,
    Held,
    Unknown,
}

/// Only these page-local aggregates may leave the host. A full page can be
/// followed by an empty page. A partial sample cannot establish project health.
#[derive(Debug, Default, PartialEq, Eq, serde::Serialize)]
pub(crate) struct DispatchHealth {
    pub ready_but_idle: usize,
    pub oldest_eligible_age_ms: Option<i64>,
    pub held_tasks: usize,
    pub unknown_tasks: usize,
    /// Outstanding send rights, ambiguous delivery and lost workers. These
    /// reservations cannot be counted as ready even with a queued thread.
    pub recovery_holds: usize,
    /// One per outstanding owner cursor, including held and unknown subsets.
    pub unacknowledged_wakes: usize,
    pub held_wakes: usize,
    pub unknown_wakes: usize,
    /// Broken replay invariants, independent of seat availability. The journal
    /// provides no timestamp or proof of which restart caused a gap.
    pub restart_gaps: usize,
    pub more: bool,
}

// T226 has UNIQUE(project,id), but no (project,seq) index. Walk that key
// even through done rows. Filtering by phase before LIMIT could scan history.
// A requeued unsent attempt may have q.generation > 0 while t.generation = 0.
const QUEUE: &str = "
    SELECT q.id, q.generation,
        CASE
          WHEN q.phase IN ('unsent','uncertain','launch_unknown','worker_missing','worker_died')
            OR (q.phase = 'running' AND t.cloud = 1 AND t.status IN ('failed','stopped'))
            THEN 'reserved'
          WHEN q.phase IN ('running','done') THEN 'skip'
          WHEN q.phase = 'queued' AND t.kind = 'worker' AND t.status = 'queued'
            AND t.generation = 0 AND t.session_id IS NULL AND t.account_id IS NOT NULL
            AND (t.cloud = 1 OR NOT EXISTS (SELECT 1 FROM orchestration_runs r WHERE r.id = t.id))
            THEN 'candidate'
          ELSE 'unknown'
        END
    FROM optimization_work_queue q
    LEFT JOIN threads t ON t.id = q.id AND t.project_id = q.project
    WHERE q.project = ?1 AND q.id > ?2 ORDER BY q.id LIMIT ?3";

// A partial consumption retains the exact high wake. Check the tail even
// when there are no notices left at all. Never infer acknowledgment from send.
const CURSORS: &str = "
    SELECT c.owner,
        c.consumed >= 0 AND c.high > c.consumed AND c.wake_through IS c.high,
        c.consumed < 0 OR c.high < c.consumed
        OR (c.high = c.consumed AND c.wake_through IS NOT NULL)
        OR (c.high > c.consumed AND (c.wake_through IS NOT c.high OR NOT EXISTS (
            SELECT 1 FROM optimization_notice n
            WHERE n.project = c.project AND n.owner = c.owner AND n.seq = c.high)))
    FROM optimization_cursor c
    WHERE c.project = ?1 AND c.owner > ?2 ORDER BY c.owner LIMIT ?3";

// Check each link by its indexed predecessor, including across page boundaries.
// Superseded outcomes and delivery receipts still occupy sequence numbers.
const NOTICES: &str = "
    SELECT n.owner, n.seq,
        c.high IS NULL OR n.seq <= c.consumed OR n.seq > c.high
        OR (n.seq > c.consumed + 1 AND NOT EXISTS (
            SELECT 1 FROM optimization_notice prev
            WHERE prev.project = n.project AND prev.owner = n.owner AND prev.seq = n.seq - 1))
    FROM optimization_notice n
    LEFT JOIN optimization_cursor c ON c.project = n.project AND c.owner = n.owner
    WHERE n.project = ?1 AND (n.owner, n.seq) > (?2, ?3)
    ORDER BY n.owner, n.seq LIMIT ?4";

/// Private, transient keyset positions. Keep one scan per project. Never log,
/// serialize or persist this state. None means that source has been exhausted.
pub(crate) struct Scan {
    project: String,
    queue: Option<String>,
    cursors: Option<String>,
    notices: Option<(String, i64)>,
}

fn read<K>(
    db: &Connection,
    sql: &str,
    args: impl Params,
    mut visit: impl FnMut(&Row<'_>) -> rusqlite::Result<K>,
) -> rusqlite::Result<Option<K>> {
    let mut stmt = db.prepare(sql)?;
    let mut rows = stmt.query(args)?;
    for i in 1..=PAGE_SIZE {
        let Some(row) = rows.next()? else {
            break;
        };
        let key = visit(row)?;
        if i == PAGE_SIZE {
            return Ok(Some(key));
        }
    }
    Ok(None)
}

impl Scan {
    pub(crate) fn new(project: &str) -> Self {
        Self {
            project: project.to_owned(),
            queue: Some(String::new()),
            cursors: Some(String::new()),
            notices: Some((String::new(), 0)),
        }
    }

    /// One SQLite snapshot, at most 32 rows per source plus indexed probes.
    /// The callback must only look up already sampled evidence, without I/O or
    /// re-entering the store. A missing schema or failed read leaves positions
    /// unchanged. The caller should treat the sample as unavailable.
    pub(crate) fn page(
        &mut self,
        db: &Connection,
        now_ms: i64,
        coordinator: Coordinator,
        eligibility: impl Fn(&str, &str, i64) -> Eligibility,
    ) -> rusqlite::Result<DispatchHealth> {
        let tx = db.unchecked_transaction()?;
        let mut health = DispatchHealth::default();
        let project = self.project.as_str();
        let mut queue = None;
        let mut cursors = None;
        let mut notices = None;
        if let Some(after) = &self.queue {
            queue = read(&tx, QUEUE, params![project, after, PAGE_SIZE], |row| {
                let id: String = row.get(0)?;
                match row.get::<_, String>(2)?.as_str() {
                    "candidate" => match eligibility(project, &id, row.get(1)?) {
                        Eligibility::Ready { since_ms } => {
                            let age = now_ms.saturating_sub(since_ms).max(0);
                            health.ready_but_idle += 1;
                            health.oldest_eligible_age_ms =
                                health.oldest_eligible_age_ms.max(Some(age));
                        }
                        Eligibility::Held => health.held_tasks += 1,
                        Eligibility::Unknown => health.unknown_tasks += 1,
                    },
                    "reserved" => health.recovery_holds += 1,
                    "skip" => {}
                    _ => health.unknown_tasks += 1,
                }
                Ok(id)
            })?;
        }
        if let Some(after) = &self.cursors {
            cursors = read(&tx, CURSORS, params![project, after, PAGE_SIZE], |row| {
                if row.get::<_, bool>(1)? {
                    health.unacknowledged_wakes += 1;
                    match coordinator {
                        Coordinator::Available => {}
                        Coordinator::Held => health.held_wakes += 1,
                        Coordinator::Unknown => health.unknown_wakes += 1,
                    }
                }
                if row.get::<_, bool>(2)? {
                    health.restart_gaps += 1;
                }
                row.get(0)
            })?;
        }
        if let Some((owner, seq)) = &self.notices {
            notices = read(&tx, NOTICES, params![project, owner, seq, PAGE_SIZE], |row| {
                if row.get::<_, bool>(2)? {
                    health.restart_gaps += 1;
                }
                Ok((row.get(0)?, row.get(1)?))
            })?;
        }
        tx.commit()?;
        health.more = queue.is_some() || cursors.is_some() || notices.is_some();
        self.queue = queue;
        self.cursors = cursors;
        self.notices = notices;
        Ok(health)
    }
}
