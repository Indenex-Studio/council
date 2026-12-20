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
            OR (q.phase = 'running' AND t.cloud = 1 AND t.status IN ('failed','stopped','done'))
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

#[cfg(test)]
mod tests {
    use super::*;

    // Minimal projections of the 4a28bde3 tables and their lookup keys. The
    // same INSERTs also run on the complete T226 schema without a Council host.
    const TABLES: &str = "
        CREATE TABLE projects(id TEXT PRIMARY KEY, name TEXT, created_at INTEGER);
        CREATE TABLE threads(id TEXT PRIMARY KEY, project_id TEXT, task TEXT, title TEXT,
            profile TEXT, backend TEXT, created_by TEXT, kind TEXT DEFAULT 'worker',
            status TEXT, account_id TEXT, generation INTEGER DEFAULT 0,
            cloud INTEGER DEFAULT 0, session_id TEXT);
        CREATE TABLE orchestration_runs(id TEXT PRIMARY KEY);
        CREATE TABLE optimization_work_queue(seq INTEGER PRIMARY KEY, project TEXT, id TEXT,
            definition TEXT, generation INTEGER DEFAULT 0, phase TEXT DEFAULT 'queued',
            starts INTEGER DEFAULT 0, UNIQUE(project,id)) STRICT;
        CREATE TABLE optimization_cursor(project TEXT, owner TEXT, high INTEGER,
            consumed INTEGER DEFAULT 0, wake_through INTEGER, PRIMARY KEY(project,owner));
        CREATE TABLE optimization_notice(project TEXT, owner TEXT, seq INTEGER, worker TEXT,
            generation INTEGER, turn TEXT, status TEXT, revision TEXT, attempt INTEGER,
            seat TEXT, recipient TEXT, current INTEGER DEFAULT 1, PRIMARY KEY(project,owner,seq));";

    fn fixture(data: &str) -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(TABLES).unwrap();
        db.execute_batch(data).unwrap();
        db.execute_batch("PRAGMA query_only = ON").unwrap();
        db
    }

    const SCOPES: &str = "
        INSERT INTO projects(id,name,created_at) VALUES ('A','private-A',1),('B','private-B',1);
        INSERT INTO optimization_work_queue(project,id,definition,generation,phase) VALUES
            ('A','private-first','private-definition',2,'queued'),
            ('A','private-second','{}',0,'queued'), ('A','hold','{}',0,'queued'),
            ('A','missing','{}',0,'queued'), ('A','reserved','{}',1,'uncertain'),
            ('A','prior','{}',0,'queued'), ('A','closed','{}',1,'done'),
            ('B','other','{}',0,'queued');
        INSERT INTO threads(id,project_id,title,task,backend,profile,status,created_by,account_id)
            SELECT id,project,'private-title','private-task','codex','read_only','queued',
                   'fixture','private-owner' FROM optimization_work_queue;
        INSERT INTO orchestration_runs(id) VALUES ('prior');
        INSERT INTO optimization_work_queue(project,id,definition)
            VALUES ('B','private-first','{}');
        INSERT INTO optimization_cursor(project,owner,high,consumed,wake_through) VALUES
            ('A','private-owner',3,1,3), ('A','private-peer',1,0,1),
            ('B','private-owner',3,3,NULL);
        INSERT INTO optimization_notice(project,owner,seq,status,turn,current) VALUES
            ('A','private-owner',2,'idle','private-turn',0),
            ('A','private-owner',3,'unpublished',NULL,1),
            ('A','private-peer',1,'failed',NULL,1);";

    #[test]
    fn two_projects_separate_eligibility_from_wakes_and_holds() {
        let db = fixture(SCOPES);
        let before = db.total_changes();
        let evidence = |project: &str, id: &str, attempt: i64| match (project, id, attempt) {
            ("A", "private-first", 2) => Eligibility::Ready { since_ms: 70 },
            ("A", "private-second", 0) => Eligibility::Ready { since_ms: 20 },
            ("A", "hold", 0) | ("B", "other", 0) => Eligibility::Held,
            ("A", "missing", 0) => Eligibility::Unknown,
            _ => panic!("unexpected candidate"),
        };
        let a = Scan::new("A")
            .page(&db, 100, Coordinator::Held, evidence)
            .unwrap();
        assert_eq!(
            a,
            DispatchHealth {
                ready_but_idle: 2,
                oldest_eligible_age_ms: Some(80),
                held_tasks: 1,
                unknown_tasks: 2,
                recovery_holds: 1,
                unacknowledged_wakes: 2,
                held_wakes: 2,
                ..Default::default()
            }
        );
        assert!(!serde_json::to_string(&a).unwrap().contains("private"));
        let b = Scan::new("B")
            .page(&db, 100, Coordinator::Available, evidence)
            .unwrap();
        assert_eq!(
            b,
            DispatchHealth {
                held_tasks: 1,
                unknown_tasks: 1,
                ..Default::default()
            }
        );

        // Losing all volatile observations cannot acknowledge a saved wake.
        let again = Scan::new("A")
            .page(&db, 120, Coordinator::Unknown, |_, _, _| Eligibility::Unknown)
            .unwrap();
        assert_eq!(again.unacknowledged_wakes, 2);
        assert_eq!(again.unknown_wakes, 2);
        assert_eq!(again.ready_but_idle, 0);
        assert_eq!(again.oldest_eligible_age_ms, None);
        assert_eq!(db.total_changes(), before);
    }

    const PAGES: &str = "
        INSERT INTO projects(id,name,created_at) VALUES ('A','fixture',1);
        WITH RECURSIVE ids(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM ids WHERE n<33)
        INSERT INTO threads(id,project_id,title,task,backend,profile,status,created_by,account_id)
            SELECT printf('t%02d',n),'A','','','codex','read_only','queued','fixture','a' FROM ids;
        INSERT INTO optimization_work_queue(project,id,definition)
            SELECT project_id,id,'{}' FROM threads;
        INSERT INTO optimization_cursor(project,owner,high,consumed)
            SELECT project_id,id,1,1 FROM threads;
        UPDATE optimization_cursor SET high=34,consumed=0,wake_through=34 WHERE owner='t01';
        UPDATE optimization_cursor SET consumed=0,wake_through=1 WHERE owner='t33';
        INSERT INTO optimization_notice(project,owner,seq)
            SELECT 'A','t01',seq FROM optimization_work_queue WHERE seq<=32;
        INSERT INTO optimization_notice(project,owner,seq) VALUES ('A','t01',34),('A','t33',1);";

    #[test]
    fn all_three_sources_resume_after_a_full_held_page() {
        let db = fixture(PAGES);
        let mut scan = Scan::new("A");
        let first = scan
            .page(&db, 20, Coordinator::Available, |_, _, _| Eligibility::Held)
            .unwrap();
        assert_eq!(first.held_tasks, PAGE_SIZE);
        assert_eq!(first.unacknowledged_wakes, 1);
        assert_eq!(first.restart_gaps, 0);
        assert!(first.more);

        let last = scan
            .page(&db, 20, Coordinator::Available, |_, id, _| {
                assert_eq!(id, "t33");
                Eligibility::Ready { since_ms: 21 }
            })
            .unwrap();
        assert_eq!(last.ready_but_idle, 1);
        assert_eq!(last.oldest_eligible_age_ms, Some(0));
        assert_eq!(last.unacknowledged_wakes, 1);
        assert_eq!(last.restart_gaps, 1); // Sequence 33 is missing.
        assert!(!last.more);
    }

    #[test]
    fn pages_seek_into_each_project_without_scanning_or_sorting() {
        let db = fixture(PAGES);
        for sql in [QUEUE, CURSORS, NOTICES] {
            let mut plan = db.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
            let bindings = vec![0; plan.parameter_count()];
            let mut rows = plan.query(rusqlite::params_from_iter(bindings)).unwrap();
            while let Some(row) = rows.next().unwrap() {
                let detail: String = row.get(3).unwrap();
                assert!(!detail.contains("SCAN ") && !detail.contains("TEMP B-TREE"));
            }
        }
    }

    const GAPS: &str = "
        INSERT INTO projects(id,name,created_at) VALUES ('A','fixture',1);
        INSERT INTO optimization_cursor(project,owner,high,consumed,wake_through) VALUES
            ('A','lost',1,0,NULL), ('A','stale',1,1,1), ('A','backwards',1,2,NULL),
            ('A','tail',2,0,2);
        INSERT INTO optimization_notice(project,owner,seq) VALUES
            ('A','lost',1), ('A','tail',1), ('A','orphan',1);";

    #[test]
    fn broken_replay_is_visible_even_with_a_busy_coordinator() {
        let db = fixture(GAPS);
        let health = Scan::new("A")
            .page(&db, 100, Coordinator::Held, |_, _, _| unreachable!())
            .unwrap();
        assert_eq!(health.restart_gaps, 5);
        assert_eq!(health.unacknowledged_wakes, 1);
        assert_eq!(health.held_wakes, 1);
    }
}
