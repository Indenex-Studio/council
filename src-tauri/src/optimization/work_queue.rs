//! Opt-in, private work queue for Council's host. No workers, timers or IPC.
//!
//! Call [init] on the owner's SQLite connection, then [enqueue] immutable tasks
//! in prerequisite order. IDs belong to one project. Use new IDs for changed
//! inputs and affected consumers. Replaying an identical definition is safe.
//! The host supplies canonical owners and full Git object IDs or content digests.
//! Never use a moving ref, short SHA, model-supplied status or inferred approval.
//!
//! Treat notifications as hints. On startup and after missed events, inspect
//! [entries] and [reconcile] each outstanding [Attempt] with durable host facts.
//! Only a successful, single-use [begin_launch] permits the host to send. Keep
//! reservations until reconciled, including after timeouts and process restarts.
//! This module neither authorizes external work nor performs it.
//!
//! # Host integration
//!
//! 1. Register `optimization::work_queue` only in the opting-in host. Implement
//!    [Host] with T191's effective limits, T193's pure planner and the host's
//!    current route, approval and resource checks. Keep review, retry and
//!    publication authority with Council. Persist no positive gate decisions.
//! 2. Account for existing workers and outstanding claims before admitting new
//!    work. Under the registry lock call [claim_next], save the returned
//!    [Entry::attempt] with the worker, then recheck with [begin_launch]. A
//!    crash after that transaction requires provider evidence, even if the
//!    actual send might never have started.
//! 3. On verified success call [record_completion] with that original attempt
//!    and a fresh input revision. On [Change::Applied] wake the scheduler.
//!    Repeat [inspect] on recovery or gate changes. It derives readiness
//!    directly from the committed rows, so a missing wakeup loses no work.
//! 4. For T224, a recheck proposal is a hint. Match the project, owner,
//!    task, current version and registered worker before accepting verified
//!    success. Keep the original queue attempt across worker reconnects. The
//!    worker generation, journal sequence and output SHA never substitute for
//!    the queue generation or input revision. Use [record_completion_in] or
//!    [claim_next_in] when the host needs to commit related state atomically.
//!    Signal only after commit. T226 must exclude these tasks from its other
//!    dispatcher.
//! 5. To disable, stop claiming and reconcile outstanding attempts. Leave
//!    the table intact. Never feed unresolved work to a second dispatcher.
//!
//! # Bounded admission for T226
//!
//! Use [entries_page] for recovery. For dispatch scan [queued_page] or use
//! [lookup] for a worker selected by the host FIFO. Under the registry lock
//! verify the host's worker generation and route, then [claim_candidate_in]
//! and persist the worker-to-attempt mapping together. Recheck live evidence
//! at [begin_launch_candidate]. Queue generation counts reservations. Worker
//! generation belongs to the host and may change on monitor reconnect.
//!
//! Page reads return up to 32 rows. Keyed admission uses [MAX_CONTEXT] rows
//! including the candidate, direct prerequisites and all live reservations.
//! Open entries that reserve nothing any more ([Host::reserves]) don't count.
//! Limits count rows, not bytes or work done by host callbacks. [entries],
//! [inspect], [claim_next], [claim_next_in] and [begin_launch] still read the
//! full inventory. [enqueue] validates each changed project's entire graph.
//! Keep those global calls off a bounded heartbeat or recovery pass.

use anyhow::{ensure, Result};
use rusqlite::{params, Connection, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

/// A flat T191 worker. `facts` contains T193 inputs such as provider (required),
/// files, risk, priority and resources. The host resolves writable scope and
/// expands groups before enqueueing. Dependencies name workers in this project.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Task {
    pub project: String,
    pub id: String,
    /// Canonical, nonzero 40- or 64-character lowercase hex identifier.
    pub input_revision: String,
    pub owner: String,
    pub next_action: String,
    pub dependencies: Vec<String>,
    pub facts: Value,
}

/// Persist this correlation key with the host worker. Never reconstruct an
/// incoming result's generation or revision from the latest queue row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attempt {
    pub project: String,
    pub id: String,
    pub input_revision: String,
    pub generation: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Queued,
    Unsent,
    /// The right to send has been consumed. Delivery may or may not have happened.
    Uncertain,
    Running,
    LaunchUnknown,
    WorkerMissing,
    WorkerDied,
    Done,
}

impl Phase {
    /// Stable remediation for stalled work, also recoverable after a lost alert.
    pub fn remedy(self) -> Option<&'static str> {
        match self {
            Self::LaunchUnknown => Some("Check delivery with the provider before retrying"),
            Self::WorkerMissing => Some("Locate the worker and verify its result or termination"),
            Self::WorkerDied => {
                Some("Inspect partial effects and clear reservations before retrying")
            }
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub task: Task,
    pub generation: i64,
    pub phase: Phase,
    /// Confirmed starts. Reclaiming an unsent attempt costs no planner retry.
    pub starts: i64,
}

impl Entry {
    pub fn attempt(&self) -> Attempt {
        Attempt {
            project: self.task.project.clone(),
            id: self.task.id.clone(),
            input_revision: self.task.input_revision.clone(),
            generation: self.generation,
        }
    }
}

/// Explicit opt-in. No change to user_version, numbered migrations or startup.
pub fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS optimization_work_queue (
            seq INTEGER PRIMARY KEY,
            project TEXT NOT NULL,
            id TEXT NOT NULL,
            definition TEXT NOT NULL,
            generation INTEGER NOT NULL DEFAULT 0 CHECK(generation >= 0),
            phase TEXT NOT NULL DEFAULT 'queued',
            starts INTEGER NOT NULL DEFAULT 0 CHECK(starts BETWEEN 0 AND generation),
            UNIQUE(project, id)
        ) STRICT;
        CREATE INDEX IF NOT EXISTS optimization_work_queued
            ON optimization_work_queue(seq) WHERE phase='queued';
        CREATE INDEX IF NOT EXISTS optimization_work_reserved
            ON optimization_work_queue(seq) WHERE phase NOT IN ('queued','done');",
    )?;
    db.execute_batch(RETIRED)?;
    Ok(())
}

/// Send-once tombstones for removed workers, with the phase at removal.
/// A held row also keeps its reservation in the queue. Never a completion.
const RETIRED: &str = "CREATE TABLE IF NOT EXISTS optimization_retired (
    project TEXT NOT NULL,
    id TEXT NOT NULL,
    definition TEXT NOT NULL,
    generation INTEGER NOT NULL,
    phase TEXT NOT NULL,
    starts INTEGER NOT NULL,
    held INTEGER NOT NULL,
    PRIMARY KEY(project, id)
) STRICT;";

/// Release the reservations of one worker, or of a whole project, in the
/// host's deletion transaction. Call *before* deleting the thread rows, whose
/// launch evidence decides between a release and a hold. The host must have
/// stopped local workers first. A store without a queue is left alone.
pub fn retire_in(tx: &Transaction<'_>, project: &str, id: Option<&str>) -> Result<()> {
    let installed: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='optimization_work_queue')",
        [],
        |r| r.get(0),
    )?;
    if !installed {
        return Ok(());
    }
    // The queue may predate tombstones and be disabled, so init never ran.
    tx.execute_batch(RETIRED)?;
    if let Some(id) = id {
        return retire(tx, project, id);
    }
    let ids = tx
        .prepare("SELECT id FROM optimization_work_queue WHERE project=? AND phase<>'done'")?
        .query_map([project], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for id in ids {
        retire(tx, project, &id)?;
    }
    Ok(())
}

// Local workers register against their thread row before any process starts,
// and a cloud launch consumes its 'configured' row before contacting the
// provider. Without that row neither can start later. Only a consumed cloud
// launch with no trusted session, or an orphan with no evidence left, stays
// ambiguous. A dependent of removed work keeps waiting: its parent is not done.
fn retire(tx: &Transaction<'_>, project: &str, id: &str) -> Result<()> {
    tx.execute(
        "INSERT INTO optimization_retired(project,id,definition,generation,phase,starts,held)
         SELECT q.project,q.id,q.definition,q.generation,q.phase,q.starts,
            q.phase IN ('uncertain','launch_unknown') AND (t.id IS NULL OR (t.cloud=1 AND
                (t.cloud_phase='conflict' OR
                 (t.cloud_phase='sent' AND length(trim(coalesce(t.session_id,'')))=0))))
         FROM optimization_work_queue q
         LEFT JOIN threads t ON t.id=q.id AND t.project_id=q.project
         WHERE q.project=?1 AND q.id=?2 AND q.phase<>'done'
         ON CONFLICT(project,id) DO NOTHING",
        [project, id],
    )?;
    tx.execute(
        "DELETE FROM optimization_work_queue WHERE project=?1 AND id=?2 AND phase<>'done'
         AND EXISTS(SELECT 1 FROM optimization_retired WHERE project=?1 AND id=?2 AND held=0)",
        [project, id],
    )?;
    Ok(())
}

/// Retire reservations whose worker was deleted by an older version. At most
/// [MAX_CONTEXT] per call. Held orphans are recorded once and then skipped,
/// so they cannot starve later rows. Writes nothing when there is no orphan.
pub fn repair_orphans(db: &mut Connection) -> Result<()> {
    let orphans = db
        .prepare(
            "SELECT q.project,q.id
             FROM optimization_work_queue q INDEXED BY optimization_work_reserved
             LEFT JOIN threads t ON t.id=q.id AND t.project_id=q.project
             LEFT JOIN optimization_retired r ON r.project=q.project AND r.id=q.id
             WHERE q.phase NOT IN ('queued','done') AND t.id IS NULL AND r.id IS NULL
             ORDER BY q.seq LIMIT ?",
        )?
        .query_map([MAX_CONTEXT], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if orphans.is_empty() {
        return Ok(());
    }
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    for (project, id) in &orphans {
        retire(&tx, project, id)?;
    }
    tx.commit()?;
    Ok(())
}

fn canonical(s: &str) -> bool {
    !s.is_empty() && s.trim() == s && !s.chars().any(char::is_control)
}

/// Move work that was never claimed to another owner and provider, in the
/// host's transaction. The one exception to immutable definitions: no attempt,
/// send right or reservation exists yet, so nothing can be correlated with the
/// old revision. Its place in the FIFO, prerequisites and other facts stay.
pub fn reassign_in(
    tx: &Transaction<'_>,
    project: &str,
    id: &str,
    owner: &str,
    input_revision: &str,
    provider: &str,
) -> Result<()> {
    ensure!(canonical(owner), "unknown owner");
    ensure!(matches!(provider, "claude" | "codex"), "unknown provider");
    ensure!(
        matches!(input_revision.len(), 40 | 64)
            && input_revision
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            && !input_revision.bytes().all(|b| b == b'0'),
        "expected an exact input revision"
    );
    let mut stmt = tx.prepare(&format!("{SELECT} WHERE project=? AND id=?"))?;
    let mut rows = stmt.query([project, id])?;
    let Some(row) = rows.next()? else { return Ok(()) };
    let current = entry(row)?;
    drop(rows);
    ensure!(
        current.phase == Phase::Queued && current.generation == 0 && current.starts == 0,
        "claimed work cannot change owner"
    );
    let mut task = current.task;
    task.owner = owner.to_owned();
    task.input_revision = input_revision.to_owned();
    task.facts["provider"] = json!(provider);
    let definition = serde_json::to_string(&task)?;
    let changed = tx.execute(
        "UPDATE optimization_work_queue SET definition=? WHERE project=? AND id=?
         AND phase='queued' AND generation=0 AND starts=0",
        params![definition, project, id],
    )?;
    ensure!(changed == 1, "claimed work cannot change owner");
    Ok(())
}

/// Insert a batch atomically. Requiring each edge to point to an existing
/// immutable row rules out cycles, cross-project edges and missing parents.
/// The host checks its own registry and runs T193 validation before commit.
/// Include every implicit T193 integration prerequisite as a durable edge.
/// Returns the number of new tasks. An identical replay preserves FIFO position,
/// phase and generation. Any conflict or invalid project rolls back the batch.
pub fn enqueue(db: &mut Connection, tasks: &[Task], host: &impl Host) -> Result<usize> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut added = 0;
    let mut changed = BTreeSet::new();
    for task in tasks {
        ensure!(
            canonical(&task.project) && canonical(&task.id),
            "invalid work key"
        );
        let retired: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM optimization_retired WHERE project=? AND id=?)",
            params![task.project, task.id],
            |r| r.get(0),
        )?;
        ensure!(!retired, "removed work cannot be queued again");
        ensure!(
            canonical(&task.owner) && host.known_owner(&task.project, &task.owner),
            "unknown owner"
        );
        ensure!(canonical(&task.next_action), "invalid next action");
        let revision = &task.input_revision;
        ensure!(
            matches!(revision.len(), 40 | 64)
                && revision
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                && !revision.bytes().all(|b| b == b'0'),
            "expected an exact input revision"
        );
        ensure!(
            matches!(task.facts["provider"].as_str(), Some("claude" | "codex"))
                && [
                    "id",
                    "units",
                    "dependencies",
                    "status",
                    "attempts",
                    "objective"
                ]
                .iter()
                .all(|k| task.facts.get(k).is_none()),
            "expected flat planner facts with a fixed provider"
        );
        let mut seen = BTreeSet::new();
        for dep in &task.dependencies {
            ensure!(seen.insert(dep), "duplicate prerequisite");
            let exists: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM optimization_work_queue WHERE project=? AND id=?)",
                params![task.project, dep],
                |r| r.get(0),
            )?;
            ensure!(exists, "unknown prerequisite in project");
        }

        let definition = serde_json::to_string(task)?;
        // Reject definitions that cannot be read back, including excessive nesting.
        ensure!(
            serde_json::from_str::<Task>(&definition)? == *task,
            "unstable definition"
        );
        let count = tx.execute(
            "INSERT INTO optimization_work_queue(project,id,definition) VALUES(?,?,?)
             ON CONFLICT(project,id) DO NOTHING",
            params![task.project, task.id, definition],
        )?;
        if count == 0 {
            let previous: String = tx.query_row(
                "SELECT definition FROM optimization_work_queue WHERE project=? AND id=?",
                params![task.project, task.id],
                |r| r.get(0),
            )?;
            ensure!(
                serde_json::from_str::<Task>(&previous)? == *task,
                "conflicting task definition"
            );
        } else {
            changed.insert(&task.project);
        }
        added += count;
    }

    for project in changed {
        let mut stmt = tx.prepare(&format!("{SELECT} WHERE project=? ORDER BY seq"))?;
        let mut rows = stmt.query([project])?;
        let mut tasks = Vec::new();
        while let Some(row) = rows.next()? {
            tasks.push(planner_row(&entry(row)?, false));
        }
        let plan = host.plan(project, tasks);
        ensure!(
            plan["blocked"]
                .as_array()
                .is_some_and(|blocks| blocks.iter().all(|b| b["reason"] != "invalid_input")),
            "invalid planner input"
        );
        ensure!(
            plan["cycles"].as_array().is_some_and(Vec::is_empty),
            "planner cycle"
        );
        if let Some(join) = plan["integration_task"].as_str() {
            // A later append must not silently add inputs to an existing join.
            let expected: Vec<String> =
                serde_json::from_value(plan["briefs"][join]["dependencies"].clone())?;
            let task: String = tx.query_row(
                "SELECT definition FROM optimization_work_queue WHERE project=? AND id=?",
                params![project, join],
                |r| r.get(0),
            )?;
            let mut declared = serde_json::from_str::<Task>(&task)?.dependencies;
            declared.sort();
            ensure!(
                declared == expected,
                "declare integration prerequisites explicitly"
            );
        }
    }
    tx.commit()?;
    Ok(added)
}

fn entry(row: &rusqlite::Row<'_>) -> Result<Entry> {
    let task: Task = serde_json::from_str(&row.get::<_, String>(0)?)?;
    ensure!(
        task.project == row.get::<_, String>(1)? && task.id == row.get::<_, String>(2)?,
        "inconsistent work key"
    );
    Ok(Entry {
        task,
        generation: row.get(3)?,
        phase: serde_json::from_value(Value::String(row.get(4)?))?,
        starts: row.get(5)?,
    })
}

const SELECT: &str =
    "SELECT definition,project,id,generation,phase,starts,seq FROM optimization_work_queue";

/// One FIFO page. Pass `next` as the next call's `after`, including when
/// every row was held. A full final page can be followed by an empty one.
/// The cursor is a queue position, never a generation or an event sequence.
pub struct Page {
    pub entries: Vec<Entry>,
    pub next: Option<i64>,
}

pub const PAGE_SIZE: usize = 32;

/// Read a bounded slice of every phase, including uncertain reservations.
/// For a stable recovery inventory read pages within one SQLite snapshot.
/// Restart at None on a new pass. Requeues move to the tail.
pub fn entries_page(db: &Connection, after: Option<i64>) -> Result<Page> {
    page(db, after, false)
}

/// Scan only queued workers. Host holds are dynamic, so these are candidates,
/// never send rights. Use [claim_candidate_in] for the actual eligibility check.
pub fn queued_page(db: &Connection, after: Option<i64>) -> Result<Page> {
    page(db, after, true)
}

fn page(db: &Connection, after: Option<i64>, queued: bool) -> Result<Page> {
    let filter = if queued {
        "INDEXED BY optimization_work_queued WHERE phase='queued' AND"
    } else {
        "WHERE"
    };
    let mut stmt = db.prepare(&format!(
        "{SELECT} {filter} seq>? ORDER BY seq LIMIT {PAGE_SIZE}"
    ))?;
    let mut rows = stmt.query([after.unwrap_or(0)])?;
    let mut entries = Vec::new();
    let mut next = None;
    while let Some(row) = rows.next()? {
        entries.push(entry(row)?);
        if entries.len() == PAGE_SIZE {
            next = Some(row.get(6)?);
        }
    }
    Ok(Page { entries, next })
}

/// Indexed point lookup for a host that already paged its own worker table.
/// Use the stable worker ID in this project, never the display number.
pub fn lookup(db: &Connection, project: &str, id: &str) -> Result<Option<Entry>> {
    let mut stmt = db.prepare(&format!("{SELECT} WHERE project=? AND id=?"))?;
    let mut rows = stmt.query([project, id])?;
    rows.next()?.map(entry).transpose()
}

/// Durable state in FIFO order, including every live reservation. Requeued
/// attempts move to the tail, behind other projects already waiting.
pub fn entries(db: &Connection) -> Result<Vec<Entry>> {
    let mut stmt = db.prepare(&format!("{SELECT} ORDER BY seq"))?;
    let mut rows = stmt.query([])?;
    let mut work = Vec::new();
    while let Some(row) = rows.next()? {
        work.push(entry(row)?);
    }
    Ok(work)
}

/// The caller holds an IMMEDIATE transaction from the read through this write.
fn save(tx: &Transaction<'_>, work: &Entry, phase: Phase, starts: i64) -> Result<i64> {
    let generation = work
        .generation
        .checked_add(i64::from(phase == Phase::Unsent))
        .ok_or_else(|| anyhow::anyhow!("generation exhausted"))?;
    let changed = tx.execute(
        "UPDATE optimization_work_queue SET phase=?1,generation=?2,starts=?3,
            seq=CASE WHEN ?1='queued' THEN (SELECT max(seq)+1 FROM optimization_work_queue) ELSE seq END
         WHERE project=? AND id=? AND generation=? AND phase=?",
        params![
            json!(phase).as_str(),
            generation,
            starts,
            work.task.project,
            work.task.id,
            work.generation,
            json!(work.phase).as_str()
        ],
    )?;
    ensure!(changed == 1, "lost work reservation");
    Ok(generation)
}

/// Fresh, positive host observations for this exact task and provider. The
/// owner must still exist. Unknown evidence is a hold, never a default grant.
pub struct Eligibility {
    pub owner: String,
    pub input_revision: String,
    pub capable: bool,
    pub approved: bool,
    pub resources: bool,
}

/// Run these pure callbacks under the host's registry lock. They also run
/// inside SQLite transactions, so never re-enter the store or perform I/O.
/// Include outstanding reservations from *all* projects in resource limits.
/// At launch, credit the candidate's own reservation exactly once.
pub trait Host {
    fn known_owner(&self, project: &str, owner: &str) -> bool;

    /// Whether another worker's open entry still reserves anything. An entry
    /// stays open when its result was never verified, long after its worker
    /// ended. Such entries are left out of the bounded context and its limit.
    /// Must hold for every entry that `eligibility` or `plan` counts.
    fn reserves(&self, _project: &str, _id: &str) -> bool {
        true
    }

    /// The bounded path supplies the candidate, its done parents and every
    /// reservation across projects. Count each exactly once. The host still
    /// owns external capacity, worker identity and worker generation checks.
    fn eligibility(&self, candidate: &Entry, queue: &[Entry]) -> Option<Eligibility>;

    /// Set `snapshot["tasks"] = Value::Array(tasks)` on this project's
    /// current T191 limits and external reservations, then return
    /// `orchestration::planner::plan(&snapshot)` unchanged. Do not cache waves.
    /// For a single candidate, retain external dependencies and merge every
    /// project reservation, including cloud and uncertain launches. Deduplicate
    /// only confirmed matches with the host's live inventory.
    fn plan(&self, project: &str, tasks: Vec<Value>) -> Value;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    /// Zero-based position in this project's T193 ready list.
    Ready(usize),
    /// Missing owner, stale inputs or a host veto.
    Held(&'static str),
    /// IDs of this project's remaining prerequisites.
    Waiting(Vec<String>),
    /// T193 reason or a mismatched assignment.
    Blocked(String),
    Reserved(Phase),
    Stalled(&'static str),
    Done,
}

#[derive(Debug)]
pub struct Decision {
    pub work: Entry,
    pub status: Status,
}

fn hold(host: &impl Host, work: &Entry, all: &[Entry]) -> Option<&'static str> {
    if !host.known_owner(&work.task.project, &work.task.owner) {
        return Some("unknown_owner");
    }
    match host.eligibility(work, all) {
        None => Some("missing_host_evidence"),
        Some(e) if e.owner != work.task.owner => Some("unknown_owner"),
        Some(e) if e.input_revision != work.task.input_revision => Some("stale_revision"),
        Some(e) if !e.capable => Some("capability"),
        Some(e) if !e.approved => Some("approval"),
        Some(e) if !e.resources => Some("resources"),
        Some(_) => None,
    }
}

fn planner_row(work: &Entry, held: bool) -> Value {
    let mut row = work.task.facts.clone();
    // A finished join is a regular prerequisite for future waves. T193
    // permits just one integration owner and expands its implicit edges.
    if work.phase == Phase::Done && row["task_kind"] == "integration" {
        row["task_kind"] = Value::Null;
    }
    row["id"] = json!(work.task.id);
    row["dependencies"] = json!(work.task.dependencies);
    row["objective"] = json!(work.task.next_action);
    row["attempts"] = json!(work.starts);
    row["status"] = json!(match work.phase {
        Phase::Queued if held => "hold",
        Phase::Queued => "pending",
        Phase::Unsent | Phase::Running => "active",
        Phase::Uncertain => "uncertain",
        Phase::LaunchUnknown | Phase::WorkerMissing | Phase::WorkerDied => "stalled",
        Phase::Done => "done",
    });
    row
}

fn proposed(plan: &Value, task: &Task) -> Status {
    let blocked = plan["blocked"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|b| b["id"] == task.id || b["reason"] == "invalid_input");
    if let Some(reason) = blocked {
        return Status::Blocked(reason["reason"].as_str().unwrap_or("planner_hold").into());
    }
    let Some(rank) = plan["ready"]
        .as_array()
        .and_then(|ids| ids.iter().position(|id| id == &task.id))
    else {
        return Status::Blocked("not_ready".into());
    };
    if plan["assignments"][&task.id] != task.facts["provider"] {
        return Status::Blocked("provider_mismatch".into());
    }
    Status::Ready(rank)
}

/// Read-only view in persistent FIFO order. [claim_next] repeats this entire
/// check under a write lock. Completing a prerequisite changes the next view
/// directly, with no event delivery, polling loop or cached ready bit required.
pub fn inspect(db: &Connection, host: &impl Host) -> Result<Vec<Decision>> {
    let all = entries(db)?;
    let mut projects = BTreeMap::<_, Vec<usize>>::new();
    let mut status = Vec::with_capacity(all.len());
    for (i, work) in all.iter().enumerate() {
        projects.entry(&work.task.project).or_default().push(i);
        status.push(match work.phase {
            Phase::Queued => hold(host, work, &all).map(Status::Held),
            Phase::Done => Some(Status::Done),
            phase => Some(
                phase
                    .remedy()
                    .map(Status::Stalled)
                    .unwrap_or(Status::Reserved(phase)),
            ),
        });
    }
    for (project, indices) in projects {
        if indices.iter().all(|&i| status[i].is_some()) {
            continue;
        }
        let rows = indices
            .iter()
            .map(|&i| planner_row(&all[i], matches!(status[i], Some(Status::Held(_)))))
            .collect();
        let plan = host.plan(project, rows);
        let done: BTreeSet<_> = indices
            .iter()
            .map(|&i| &all[i])
            .filter(|w| w.phase == Phase::Done)
            .map(|w| &w.task.id)
            .collect();
        for i in indices {
            if status[i].is_some() {
                continue;
            }
            let task = &all[i].task;
            // Even an optimistic or outdated proposal cannot bypass the durable DAG.
            let waiting: Vec<_> = task
                .dependencies
                .iter()
                .filter(|dep| !done.contains(dep))
                .cloned()
                .collect();
            status[i] = Some(if waiting.is_empty() {
                proposed(&plan, task)
            } else {
                Status::Waiting(waiting)
            });
        }
    }
    Ok(all
        .into_iter()
        .zip(status)
        .map(|(work, status)| Decision {
            work,
            status: status.expect("each queued work item has a project"),
        })
        .collect())
}

/// Atomically reserve at most one worker. T193 orders each project's wave.
/// Among the first eligible entries of those waves the oldest queue position wins.
/// Hold the host registry lock through accounting for the returned reservation.
/// A successful claim is still unsent. Persist [Entry::attempt] before calling
/// [begin_launch]. A duplicate wakeup must call this again with fresh evidence.
pub fn claim_next(db: &mut Connection, host: &impl Host) -> Result<Option<Entry>> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let claim = claim_next_in(&tx, host)?;
    tx.commit()?;
    Ok(claim)
}

/// Host-transaction variant of [claim_next]. Start an IMMEDIATE transaction
/// under the registry lock. Persist the returned attempt with the host worker
/// in the same transaction. Discard it on rollback or commit failure. Call
/// [begin_launch] only after commit, never from within this transaction.
pub fn claim_next_in(tx: &Transaction<'_>, host: &impl Host) -> Result<Option<Entry>> {
    let decisions = inspect(tx, host)?;
    let mut heads = BTreeMap::new();
    for (i, decision) in decisions.iter().enumerate() {
        if let Status::Ready(rank) = decision.status {
            let head = heads
                .entry(&decision.work.task.project)
                .or_insert((rank, i));
            *head = (*head).min((rank, i));
        }
    }
    let Some(i) = heads.values().map(|&(_, i)| i).min() else {
        return Ok(None);
    };
    let mut work = decisions[i].work.clone();
    work.generation = save(tx, &work, Phase::Unsent, work.starts)?;
    work.phase = Phase::Unsent;
    Ok(Some(work))
}

/// Maximum number of distinct queue entries used for one targeted check.
/// An overflow is an error. Keep the hold and reconcile or use a complete
/// snapshot. A truncated set could make a busy worker or resource look free.
pub const MAX_CONTEXT: usize = 256;

/// T191 single-candidate check for the host's FIFO selection. Re-read the
/// queued project, worker, generation, owner and revision. No other worker can
/// be substituted. Ok(None) covers stale selections, holds and waiting rows.
/// The caller must start an IMMEDIATE transaction, bind the returned attempt
/// to the verified worker generation and commit before attempting a send.
pub fn claim_candidate_in(
    tx: &Transaction<'_>,
    selected: &Entry,
    host: &impl Host,
) -> Result<Option<Entry>> {
    let Some(mut work) = lookup(tx, &selected.task.project, &selected.task.id)? else {
        return Ok(None);
    };
    if work.phase != Phase::Queued || work != *selected || !bounded_ready(tx, &work, host)? {
        return Ok(None);
    }
    work.generation = save(tx, &work, Phase::Unsent, work.starts)?;
    work.phase = Phase::Unsent;
    Ok(Some(work))
}

/// Bounded [begin_launch] for the same single-candidate host. Only Ok(true)
/// consumes a matching unsent reservation. On a hold, abandon an unsent claim
/// explicitly. A missing response after commit is always uncertain.
pub fn begin_launch_candidate(
    db: &mut Connection,
    attempt: &Attempt,
    host: &impl Host,
) -> Result<bool> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let Some(work) = lookup(&tx, &attempt.project, &attempt.id)? else {
        return Ok(false);
    };
    if work.phase != Phase::Unsent
        || work.attempt() != *attempt
        || !bounded_ready(&tx, &work, host)?
    {
        return Ok(false);
    }
    save(&tx, &work, Phase::Uncertain, work.starts)?;
    tx.commit()?;
    Ok(true)
}

// Project-local done parents carry their full planner evidence. Other queued
// workers do not compete in T191's single-candidate registration check.
fn bounded_ready(tx: &Transaction<'_>, work: &Entry, host: &impl Host) -> Result<bool> {
    ensure!(
        work.task.dependencies.len() < MAX_CONTEXT,
        "too many queue prerequisites"
    );
    let mut context = vec![work.clone()];
    for dep in &work.task.dependencies {
        let Some(parent) = lookup(tx, &work.task.project, dep)? else {
            return Ok(false);
        };
        if parent.phase != Phase::Done {
            return Ok(false);
        }
        context.push(parent);
    }

    // Force the partial index so a long history of unrelated completed or
    // queued tasks cannot turn a keyed claim into a full scan. Our own
    // reservation is excluded at send. The limit counts what the host says
    // still reserves something: a row that holds nothing must not fill it.
    let mut stmt = tx.prepare(&format!(
        "{SELECT} INDEXED BY optimization_work_reserved
         WHERE phase NOT IN ('queued','done') AND NOT (project=? AND id=?)
         ORDER BY seq"
    ))?;
    let mut rows = stmt.query(params![work.task.project, work.task.id])?;
    while let Some(row) = rows.next()? {
        if !host.reserves(&row.get::<_, String>(1)?, &row.get::<_, String>(2)?) {
            continue;
        }
        ensure!(
            context.len() < MAX_CONTEXT,
            "too many outstanding queue reservations"
        );
        context.push(entry(row)?);
    }
    Ok(can_register(host, work, &context))
}

/// Consume the send right *before* attempting any external launch. Only the
/// caller receiving Ok(true) may send, and only once. On false or error do
/// nothing. Reconcile an abandoned unsent claim or investigate uncertain
/// delivery. Never treat a missing acknowledgement as permission to resend.
pub fn begin_launch(db: &mut Connection, attempt: &Attempt, host: &impl Host) -> Result<bool> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let all = entries(&tx)?;
    let Some(work) = all
        .iter()
        .find(|w| w.phase == Phase::Unsent && w.attempt() == *attempt)
    else {
        return Ok(false);
    };
    if !can_register(host, work, &all) {
        return Ok(false);
    }
    save(&tx, work, Phase::Uncertain, work.starts)?;
    tx.commit()?;
    Ok(true)
}

fn can_register(host: &impl Host, work: &Entry, all: &[Entry]) -> bool {
    if hold(host, work, all).is_some() {
        return false;
    }
    // Repeat T191's single-candidate registration check, crediting our
    // reservation but retaining all other active or uncertain workers.
    let rows = all
        .iter()
        .filter(|w| w.task.project == work.task.project)
        .map(|w| {
            let mut row = planner_row(w, true);
            if w.task.id == work.task.id {
                row["status"] = json!("pending");
            }
            row
        })
        .collect();
    let plan = host.plan(&work.task.project, rows);
    matches!(proposed(&plan, &work.task), Status::Ready(_))
}

/// Current, trusted observations for a particular generation. Never infer
/// non-delivery, death, release or successful completion from elapsed time.
#[derive(Clone, Copy, Debug)]
pub enum Observation<'a> {
    /// The original dispatcher is gone. Safe only before begin_launch.
    AbandonedUnsent,
    /// Positive proof that a send did not happen and cannot still happen.
    NeverLaunched,
    Running,
    /// Lost contact, including restart without an authoritative launch result.
    Missing,
    /// Confirmed termination without a verified result.
    WorkerDied,
    /// The owner resolved partial effects, released reservations and authorized
    /// a fresh attempt. T193 retry limits and all host gates still apply.
    RetryCleared,
    /// Host-verified completion for the recorded attempt and current input.
    Completed {
        current_revision: &'a str,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub enum Change {
    Applied,
    Unchanged,
    Stale,
    /// Notify the named owner only on this transition. Use [Phase::remedy] to
    /// reconstruct the outstanding action without emitting another alert.
    Stalled {
        owner: String,
        action: &'static str,
    },
}

/// Apply a host observation to one exact attempt. Repeat after restart, or
/// replay a lost completion from the host's verified worker inventory. No
/// automatic retry of uncertain or interrupted work, even if it is very old.
pub fn reconcile(
    db: &mut Connection,
    attempt: &Attempt,
    observed: Observation<'_>,
) -> Result<Change> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let change = reconcile_in(&tx, attempt, observed)?;
    tx.commit()?;
    Ok(change)
}

fn reconcile_in(
    tx: &Transaction<'_>,
    attempt: &Attempt,
    observed: Observation<'_>,
) -> Result<Change> {
    use Phase::*;
    let Some(work) = lookup(tx, &attempt.project, &attempt.id)? else {
        return Ok(Change::Stale);
    };
    if work.attempt() != *attempt || attempt.generation <= 0 {
        return Ok(Change::Stale);
    }

    let phase = match (work.phase, observed) {
        (_, Observation::Completed { current_revision })
            if current_revision != attempt.input_revision =>
        {
            return Ok(Change::Stale)
        }
        (Done, Observation::Completed { .. }) => return Ok(Change::Unchanged),
        (Uncertain | LaunchUnknown | Running | WorkerMissing, Observation::Completed { .. }) => {
            Done
        }
        (_, Observation::Completed { .. }) => return Ok(Change::Stale),
        (Unsent, Observation::AbandonedUnsent) => Queued,
        (Uncertain | LaunchUnknown, Observation::NeverLaunched) => Queued,
        (Uncertain | LaunchUnknown | WorkerMissing, Observation::Running) => Running,
        (Uncertain, Observation::Missing) => LaunchUnknown,
        (Running, Observation::Missing) => WorkerMissing,
        (Uncertain | LaunchUnknown | Running | WorkerMissing, Observation::WorkerDied) => {
            WorkerDied
        }
        (WorkerDied, Observation::RetryCleared) => Queued,
        _ => return Ok(Change::Unchanged),
    };
    // A final result may be the first reliable evidence of a start.
    let first_start = matches!(work.phase, Uncertain | LaunchUnknown)
        && matches!(phase, Running | WorkerDied | Done);
    let starts = work.starts + i64::from(first_start);
    save(tx, &work, phase, starts)?;
    Ok(match phase.remedy() {
        Some(action) => Change::Stalled {
            owner: work.task.owner,
            action,
        },
        None => Change::Applied,
    })
}

/// Record only verified success. Supply the attempt captured at dispatch and
/// the independently checked current revision. The first Applied transition
/// satisfies this prerequisite. Wake the host to call [claim_next] again.
/// Duplicate completions return Unchanged. Wrong generations, revisions and
/// results from unsent or definitively failed work return Stale.
pub fn record_completion(
    db: &mut Connection,
    attempt: &Attempt,
    current_revision: &str,
) -> Result<Change> {
    reconcile(db, attempt, Observation::Completed { current_revision })
}

/// Host-transaction variant of [record_completion]. Use an IMMEDIATE
/// transaction to persist verified success with the matching source mutation
/// or durable handoff consumption. Revalidate the source identity and version
/// in that transaction. On error roll back. [Change::Applied] is provisional
/// until commit and [Change::Stale] must never release a dependent.
pub fn record_completion_in(
    tx: &Transaction<'_>,
    attempt: &Attempt,
    current_revision: &str,
) -> Result<Change> {
    reconcile_in(tx, attempt, Observation::Completed { current_revision })
}

#[cfg(test)]
mod tests {
    use super::*;

    const REV: &str = "c3c98b56ace85d2be12d2ef9e172ea5fa4e88a34";
    const OTHER: &str = "e0b7e26ce052aa9b2d7f851da0631935e83846dd";

    fn task(project: &str, id: &str, deps: &[&str]) -> Task {
        Task {
            project: project.into(),
            id: id.into(),
            owner: "reviewer".into(),
            next_action: "Review the input".into(),
            input_revision: REV.into(),
            dependencies: deps.iter().map(|s| s.to_string()).collect(),
            facts: json!({"provider":"codex","task_kind":"review"}),
        }
    }

    fn setup(tasks: &[Task]) -> Result<Connection> {
        let mut db = Connection::open_in_memory()?;
        init(&db)?;
        enqueue(&mut db, tasks, &Fake::default())?;
        Ok(db)
    }

    #[test]
    fn opt_in_immutable_and_atomic() -> Result<()> {
        let root = task("a", "root", &[]);
        let mut db = Connection::open_in_memory()?;
        db.pragma_update(None, "user_version", 71)?;
        assert!(entries(&db).is_err());
        init(&db)?;
        init(&db)?;
        assert_eq!(
            db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?,
            71
        );
        assert_eq!(
            enqueue(&mut db, std::slice::from_ref(&root), &Fake::default())?,
            1
        );
        assert_eq!(
            enqueue(&mut db, std::slice::from_ref(&root), &Fake::default())?,
            0
        );
        for bad in [
            task("b", "consumer", &["root"]),
            task("b", "loop", &["loop"]),
            task("a", "repeat", &["root", "root"]),
            Task {
                owner: "unregistered".into(),
                ..task("a", "bad", &[])
            },
            Task {
                next_action: " ".into(),
                ..task("a", "bad", &[])
            },
            Task {
                input_revision: "c3c98b56".into(),
                ..task("a", "bad", &[])
            },
            Task {
                input_revision: OTHER.into(),
                ..root.clone()
            },
            Task {
                facts: json!({"provider":"codex","status":"done"}),
                ..task("a", "bad", &[])
            },
        ] {
            assert!(enqueue(
                &mut db,
                &[task("a", "rollback", &[]), bad],
                &Fake::default()
            )
            .is_err());
            assert_eq!(entries(&db)?.len(), 1);
        }
        assert!(enqueue(
            &mut db,
            &[task("b", "x", &["y"]), task("b", "y", &["x"])],
            &Fake::default()
        )
        .is_err());
        Ok(())
    }

    // A deliberately optimistic planner double. The queue must still check
    // each project, prerequisite, assignment and host veto independently.
    #[derive(Default)]
    struct Fake {
        veto: &'static str,
        plan: Option<Value>,
    }

    impl Host for Fake {
        fn known_owner(&self, _: &str, owner: &str) -> bool {
            owner == "reviewer"
        }

        fn eligibility(&self, work: &Entry, all: &[Entry]) -> Option<Eligibility> {
            if self.veto == "missing_host_evidence" {
                return None;
            }
            Some(Eligibility {
                owner: if self.veto == "unknown_owner" {
                    "other"
                } else {
                    "reviewer"
                }
                .into(),
                input_revision: if self.veto == "stale_revision" {
                    OTHER
                } else {
                    REV
                }
                .into(),
                capable: self.veto != "capability",
                approved: self.veto != "approval",
                resources: self.veto != "resources"
                    && (self.veto != "one_slot"
                        || all.iter().all(|peer| {
                            peer == work || matches!(peer.phase, Phase::Queued | Phase::Done)
                        })),
            })
        }

        fn plan(&self, _: &str, tasks: Vec<Value>) -> Value {
            if let Some(plan) = &self.plan {
                return plan.clone();
            }
            let mut result = json!({"ready":[],"assignments":{},"blocked":[],"cycles":[]});
            for row in tasks {
                let id = row["id"].as_str().unwrap();
                result["ready"].as_array_mut().unwrap().push(json!(id));
                result["assignments"][id] = row["provider"].clone();
            }
            result
        }
    }

    fn claim(db: &mut Connection) -> Result<Attempt> {
        Ok(claim_next(db, &Fake::default())?
            .expect("expected eligible work")
            .attempt())
    }

    #[test]
    fn invalid_planner_inputs_and_implicit_edges_roll_back_the_batch() -> Result<()> {
        let mut db = setup(&[task("p", "root", &[])])?;
        let mut join = task("p", "join", &[]);
        join.facts["task_kind"] = json!("integration");
        for plan in [
            json!({"blocked":[{"reason":"invalid_input"}]}),
            json!({"blocked":[], "cycles":[["join","root"]]}),
            json!({"blocked":[], "cycles":[], "integration_task":"join",
                "briefs":{"join":{"dependencies":["root","extra"]}}}),
        ] {
            let host = Fake {
                plan: Some(plan),
                ..Default::default()
            };
            assert!(enqueue(&mut db, &[task("p", "extra", &[]), join.clone()], &host).is_err());
            assert_eq!(entries(&db)?.len(), 1);
        }
        assert_eq!(claim(&mut db)?.id, "root");
        Ok(())
    }

    #[test]
    fn gates_are_fresh_at_claim_and_send() -> Result<()> {
        let mut db = setup(&[task("p", "unit", &[])])?;
        let vetoes = [
            "missing_host_evidence",
            "unknown_owner",
            "stale_revision",
            "capability",
            "approval",
            "resources",
        ];
        for veto in vetoes {
            let host = Fake {
                veto,
                ..Default::default()
            };
            assert_eq!(inspect(&db, &host)?[0].status, Status::Held(veto));
            assert!(claim_next(&mut db, &host)?.is_none());
        }
        for (plan, reason) in [
            (
                json!({"ready":["unit"],"assignments":{"unit":"claude"}}),
                "provider_mismatch",
            ),
            (
                json!({"blocked":[{"id":"unit","reason":"file_conflict"}]}),
                "file_conflict",
            ),
            (
                json!({"blocked":[{"reason":"invalid_input"}]}),
                "invalid_input",
            ),
            (json!({}), "not_ready"),
        ] {
            let host = Fake {
                plan: Some(plan),
                ..Default::default()
            };
            assert_eq!(
                inspect(&db, &host)?[0].status,
                Status::Blocked(reason.into())
            );
            assert!(claim_next(&mut db, &host)?.is_none());
        }
        let a = claim(&mut db)?;
        let paused = Fake {
            plan: Some(json!({"blocked":[{"id":"unit","reason":"parallel_limit"}]})),
            ..Default::default()
        };
        assert!(!begin_launch(&mut db, &a, &paused)?);
        for veto in vetoes {
            assert!(!begin_launch(
                &mut db,
                &a,
                &Fake {
                    veto,
                    ..Default::default()
                }
            )?);
        }
        assert_eq!(record_completion(&mut db, &a, REV)?, Change::Stale);
        assert!(begin_launch(&mut db, &a, &Fake::default())?);
        assert!(!begin_launch(&mut db, &a, &Fake::default())?);
        Ok(())
    }

    #[test]
    fn completion_unlocks_only_matching_project_and_all_parents() -> Result<()> {
        let mut db = setup(&[
            task("z", "base", &[]),
            task("a", "base", &[]),
            task("z", "docs", &[]),
            task("z", "join", &["base", "docs"]),
            task("a", "join", &["base"]),
        ])?;
        let host = Fake::default();
        let first = claim(&mut db)?;
        assert_eq!(first.project, "z");
        assert!(begin_launch(&mut db, &first, &host)?);
        assert_eq!(record_completion(&mut db, &first, OTHER)?, Change::Stale);
        let wrong = Attempt {
            input_revision: OTHER.into(),
            ..first.clone()
        };
        assert_eq!(record_completion(&mut db, &wrong, OTHER)?, Change::Stale);
        assert_eq!(record_completion(&mut db, &first, REV)?, Change::Applied);
        assert_eq!(record_completion(&mut db, &first, REV)?, Change::Unchanged);
        let view = inspect(&db, &host)?;
        assert_eq!(view[3].status, Status::Waiting(vec!["docs".into()]));
        assert_eq!(view[4].status, Status::Waiting(vec!["base".into()]));
        let second = claim(&mut db)?;
        assert_eq!(second.project, "a");
        let third = claim(&mut db)?;
        assert_eq!(third.id, "docs");
        assert!(claim_next(&mut db, &host)?.is_none());
        assert!(begin_launch(&mut db, &third, &host)?);
        assert_eq!(record_completion(&mut db, &third, REV)?, Change::Applied);
        assert!(matches!(inspect(&db, &host)?[3].status, Status::Ready(_)));
        let join = claim(&mut db)?;
        assert_eq!((join.project.as_str(), join.id.as_str()), ("z", "join"));
        assert!(claim_next(&mut db, &host)?.is_none());
        Ok(())
    }

    #[test]
    fn restart_fences_unsent_and_recovers_a_lost_completion() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("queue.sqlite");
        let host = Fake::default();
        let tasks = [task("p", "first", &[]), task("p", "after", &["first"])];
        let mut db = Connection::open(&path)?;
        init(&db)?;
        enqueue(&mut db, &tasks, &host)?;
        let unsent = claim(&mut db)?;
        drop(db);

        let mut db = Connection::open(&path)?;
        init(&db)?;
        assert_eq!(enqueue(&mut db, &tasks, &host)?, 0);
        assert!(claim_next(&mut db, &host)?.is_none());
        assert_eq!(
            reconcile(&mut db, &unsent, Observation::AbandonedUnsent)?,
            Change::Applied
        );
        assert_eq!(
            reconcile(&mut db, &unsent, Observation::AbandonedUnsent)?,
            Change::Unchanged
        );
        let current = claim(&mut db)?;
        assert_eq!(current.generation, unsent.generation + 1);
        assert!(!begin_launch(&mut db, &unsent, &host)?);
        assert!(begin_launch(&mut db, &current, &host)?);
        drop(db);

        let mut db = Connection::open(&path)?;
        init(&db)?;
        assert_eq!(
            reconcile(&mut db, &current, Observation::AbandonedUnsent)?,
            Change::Unchanged
        );
        assert_eq!(
            reconcile(&mut db, &current, Observation::RetryCleared)?,
            Change::Unchanged
        );
        assert!(!begin_launch(&mut db, &current, &host)?);
        let view = inspect(&db, &host)?;
        assert_eq!(
            view.iter()
                .find(|d| d.work.task.id == "first")
                .unwrap()
                .status,
            Status::Reserved(Phase::Uncertain)
        );
        assert_eq!(
            reconcile(&mut db, &current, Observation::Missing)?,
            Change::Stalled {
                owner: "reviewer".into(),
                action: Phase::LaunchUnknown.remedy().unwrap(),
            }
        );
        assert_eq!(
            reconcile(&mut db, &current, Observation::Missing)?,
            Change::Unchanged
        );
        assert!(claim_next(&mut db, &host)?.is_none());
        assert_eq!(record_completion(&mut db, &unsent, REV)?, Change::Stale);
        // Neither the launch acknowledgement nor the completion event arrived.
        let observed = Observation::Completed {
            current_revision: REV,
        };
        assert_eq!(reconcile(&mut db, &current, observed)?, Change::Applied);
        drop(db);

        let mut db = Connection::open(&path)?;
        assert_eq!(reconcile(&mut db, &current, observed)?, Change::Unchanged);
        assert_eq!(claim(&mut db)?.id, "after");
        let first = entries(&db)?
            .into_iter()
            .find(|w| w.task.id == "first")
            .unwrap();
        assert_eq!((first.starts, first.phase), (1, Phase::Done));
        Ok(())
    }

    #[test]
    fn worker_death_keeps_reservation_until_explicit_clearance() -> Result<()> {
        let mut db = setup(&[task("a", "worker", &[]), task("b", "worker", &[])])?;
        let host = Fake {
            veto: "one_slot",
            ..Default::default()
        };
        let failed = claim_next(&mut db, &host)?.unwrap().attempt();
        assert!(begin_launch(&mut db, &failed, &host)?);
        assert_eq!(
            reconcile(&mut db, &failed, Observation::Running)?,
            Change::Applied
        );
        assert_eq!(
            reconcile(&mut db, &failed, Observation::Running)?,
            Change::Unchanged
        );
        assert!(matches!(
            reconcile(&mut db, &failed, Observation::Missing)?,
            Change::Stalled { .. }
        ));
        assert_eq!(
            reconcile(&mut db, &failed, Observation::NeverLaunched)?,
            Change::Unchanged
        );
        assert!(matches!(
            reconcile(&mut db, &failed, Observation::WorkerDied)?,
            Change::Stalled { .. }
        ));
        assert_eq!(
            reconcile(&mut db, &failed, Observation::WorkerDied)?,
            Change::Unchanged
        );
        let view = inspect(&db, &host)?;
        assert_eq!(
            view[0].status,
            Status::Stalled(Phase::WorkerDied.remedy().unwrap())
        );
        assert_eq!(view[1].status, Status::Held("resources"));
        assert!(claim_next(&mut db, &host)?.is_none());
        assert_eq!(record_completion(&mut db, &failed, REV)?, Change::Stale);
        assert_eq!(
            reconcile(&mut db, &failed, Observation::RetryCleared)?,
            Change::Applied
        );
        let next = claim_next(&mut db, &host)?.unwrap().attempt();
        assert_eq!(next.project, "b");
        assert!(begin_launch(&mut db, &next, &host)?);
        record_completion(&mut db, &next, REV)?;
        let retry = claim_next(&mut db, &host)?.unwrap();
        assert_eq!(retry.task.project, "a");
        assert_eq!((retry.generation, retry.starts), (2, 1));
        assert!(begin_launch(&mut db, &retry.attempt(), &host)?);
        assert_eq!(
            reconcile(&mut db, &failed, Observation::WorkerDied)?,
            Change::Stale
        );
        assert_eq!(record_completion(&mut db, &failed, REV)?, Change::Stale);
        assert_eq!(
            record_completion(&mut db, &retry.attempt(), REV)?,
            Change::Applied
        );
        assert_eq!(entries(&db)?[1].starts, 2);
        Ok(())
    }

    #[test]
    fn proven_non_delivery_requeues_at_tail_without_burning_a_retry() -> Result<()> {
        let mut db = setup(&[task("z", "same", &[]), task("a", "same", &[])])?;
        let host = Fake::default();
        let a = claim(&mut db)?;
        assert_eq!(a.project, "z");
        assert!(begin_launch(&mut db, &a, &host)?);
        reconcile(&mut db, &a, Observation::Missing)?;
        assert_eq!(
            reconcile(&mut db, &a, Observation::NeverLaunched)?,
            Change::Applied
        );
        assert_eq!(
            reconcile(&mut db, &a, Observation::NeverLaunched)?,
            Change::Unchanged
        );
        assert_eq!(claim(&mut db)?.project, "a");
        let retry = claim_next(&mut db, &host)?.unwrap();
        assert_eq!(
            (retry.task.project.as_str(), retry.generation, retry.starts),
            ("z", 2, 0)
        );
        Ok(())
    }

    #[test]
    fn fifo_across_projects_preserves_planner_order_within_each_wave() -> Result<()> {
        let mut db = setup(&[
            task("z", "other", &[]),
            task("b", "preferred", &[]),
            task("z", "preferred", &[]),
            task("a", "other", &[]),
        ])?;
        let host = Fake {
            plan: Some(json!({
                "ready":["preferred","other"],"assignments":{"preferred":"codex","other":"codex"}
            })),
            ..Default::default()
        };
        for (project, id) in [
            ("b", "preferred"),
            ("z", "preferred"),
            ("z", "other"),
            ("a", "other"),
        ] {
            let w = claim_next(&mut db, &host)?.unwrap();
            assert_eq!((w.task.project.as_str(), w.task.id.as_str()), (project, id));
        }
        assert!(claim_next(&mut db, &host)?.is_none());
        Ok(())
    }

    #[test]
    fn aborted_updates_never_publish_a_claim_or_unlock_a_dependency() -> Result<()> {
        let mut db = setup(&[task("a", "root", &[]), task("a", "child", &["root"])])?;
        let host = Fake::default();
        const FAIL: &str = "CREATE TEMP TRIGGER fail_write AFTER UPDATE ON optimization_work_queue
            BEGIN SELECT RAISE(ABORT, 'injected fault'); END;";
        db.execute_batch(FAIL)?;
        assert!(claim_next(&mut db, &host).is_err());
        db.execute_batch("DROP TRIGGER fail_write")?;
        let a = claim(&mut db)?;
        assert_eq!(a.generation, 1);
        assert!(begin_launch(&mut db, &a, &host)?);
        db.execute_batch(FAIL)?;
        assert!(record_completion(&mut db, &a, REV).is_err());
        assert!(claim_next(&mut db, &host)?.is_none());
        assert_eq!(entries(&db)?[0].phase, Phase::Uncertain);
        db.execute_batch("DROP TRIGGER fail_write")?;
        assert_eq!(record_completion(&mut db, &a, REV)?, Change::Applied);
        assert_eq!(claim(&mut db)?.id, "child");
        Ok(())
    }

    #[test]
    fn handoff_consumption_and_child_claim_commit_together() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("handoff.sqlite");
        let mut db = Connection::open(&path)?;
        init(&db)?;
        let host = Fake::default();
        enqueue(
            &mut db,
            &[task("p", "parent", &[]), task("p", "child", &["parent"])],
            &host,
        )?;
        let parent = claim(&mut db)?;
        assert!(begin_launch(&mut db, &parent, &host)?);
        // Simulate T224's version-checked consumption and T226's durable
        // worker mapping without installing either host's schema.
        db.execute_batch(
            "CREATE TABLE fixture(version INTEGER, child_generation INTEGER);
                          INSERT INTO fixture VALUES(42, NULL);",
        )?;
        let reader = Connection::open(&path)?;
        let saved = || {
            reader.query_row("SELECT version,child_generation FROM fixture", [], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, Option<i64>>(1)?))
            })
        };

        for expected in [41, 42] {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            assert_eq!(record_completion_in(&tx, &parent, REV)?, Change::Applied);
            let child = claim_next_in(&tx, &host)?.unwrap();
            assert_eq!(child.task.id, "child");
            assert_eq!(child.generation, 1);
            let count = tx.execute(
                "UPDATE fixture SET version=version+1, child_generation=? WHERE version=?",
                params![child.generation, expected],
            )?;

            // No external observer can see a partial handoff.
            assert_eq!(saved()?, (42, None));
            let before = entries(&reader)?;
            assert_eq!(before[0].phase, Phase::Uncertain);
            assert_eq!(before[1].phase, Phase::Queued);
            if expected == 41 {
                assert_eq!(count, 0);
                tx.rollback()?;
                assert_eq!(entries(&reader)?, before);
                assert!(!begin_launch(&mut db, &child.attempt(), &host)?);
            } else {
                assert_eq!(count, 1);
                tx.commit()?;
            }
        }
        assert_eq!(saved()?, (43, Some(1)));
        let after = entries(&reader)?;
        assert_eq!(after[0].phase, Phase::Done);
        assert_eq!(after[1].phase, Phase::Unsent);
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        assert_eq!(record_completion_in(&tx, &parent, REV)?, Change::Unchanged);
        assert!(claim_next_in(&tx, &host)?.is_none());
        tx.commit()?;
        assert!(begin_launch(&mut db, &after[1].attempt(), &host)?);
        assert!(!begin_launch(&mut db, &after[1].attempt(), &host)?);
        Ok(())
    }

    #[test]
    fn completion_requires_original_attempt_and_current_input_after_reconnect() -> Result<()> {
        let mut db = setup(&[task("p", "parent", &[]), task("p", "child", &["parent"])])?;
        let host = Fake::default();
        let a = claim(&mut db)?;
        assert!(begin_launch(&mut db, &a, &host)?);
        reconcile(&mut db, &a, Observation::Running)?;
        reconcile(&mut db, &a, Observation::Missing)?;
        reconcile(&mut db, &a, Observation::Running)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        // Neither a queued worker's zero generation nor a new monitor's
        // generation identifies the original claim. OTHER is the output SHA.
        for generation in [0, 42] {
            let worker = Attempt {
                generation,
                ..a.clone()
            };
            assert_eq!(record_completion_in(&tx, &worker, REV)?, Change::Stale);
        }
        assert_eq!(record_completion_in(&tx, &a, OTHER)?, Change::Stale);
        assert!(claim_next_in(&tx, &host)?.is_none());
        assert_eq!(entries(&tx)?[0].starts, 1);
        assert_eq!(record_completion_in(&tx, &a, REV)?, Change::Applied);
        tx.commit()?;
        assert_eq!(claim(&mut db)?.id, "child");
        Ok(())
    }

    fn reserve(db: &mut Connection, candidate: &Entry, host: &Fake) -> Result<Option<Entry>> {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let reserved = claim_candidate_in(&tx, candidate, host)?;
        tx.commit()?;
        Ok(reserved)
    }

    #[test]
    fn bounded_claim_rechecks_identity_holds_and_single_use_send() -> Result<()> {
        let mut db = setup(&[task("a", "same", &[]), task("b", "same", &[])])?;
        let host = Fake::default();
        let selected = lookup(&db, "b", "same")?.unwrap();
        let paused = Fake {
            plan: Some(json!({"ready":[],"blocked":[{"id":"same","reason":"parallel_limit"}]})),
            ..Default::default()
        };
        let revoked = Fake {
            veto: "approval",
            ..Default::default()
        };
        for gate in [&paused, &revoked] {
            assert!(reserve(&mut db, &selected, gate)?.is_none());
        }
        let mut stale = selected.clone();
        stale.task.input_revision = OTHER.into();
        assert!(reserve(&mut db, &stale, &host)?.is_none());
        let claimed = reserve(&mut db, &selected, &host)?.unwrap();
        assert_eq!(claimed.task.project, "b");
        let old = claimed.attempt();
        assert_eq!(
            reconcile(&mut db, &old, Observation::AbandonedUnsent)?,
            Change::Applied
        );
        assert!(reserve(&mut db, &selected, &host)?.is_none());
        let fresh = lookup(&db, "b", "same")?.unwrap();
        let attempt = reserve(&mut db, &fresh, &host)?.unwrap().attempt();
        assert_eq!(attempt.generation, old.generation + 1);
        assert!(!begin_launch_candidate(&mut db, &old, &host)?);
        for gate in [&paused, &revoked] {
            assert!(!begin_launch_candidate(&mut db, &attempt, gate)?);
        }
        assert!(begin_launch_candidate(&mut db, &attempt, &host)?);
        assert!(!begin_launch_candidate(&mut db, &attempt, &host)?);
        assert!(reserve(&mut db, &fresh, &host)?.is_none());
        let page = queued_page(&db, None)?;
        assert_eq!(page.entries.len(), 1);
        assert_eq!(page.entries[0].task.project, "a");
        // The uncertain send in b still consumes a global slot despite the
        // matching worker ID in a. A missed launch report never frees it.
        let capped = Fake {
            veto: "one_slot",
            ..Default::default()
        };
        assert!(reserve(&mut db, &page.entries[0], &capped)?.is_none());
        reconcile(&mut db, &attempt, Observation::Missing)?;
        assert!(reserve(&mut db, &page.entries[0], &capped)?.is_none());
        assert_eq!(record_completion(&mut db, &attempt, REV)?, Change::Applied);
        assert!(reserve(&mut db, &page.entries[0], &capped)?.is_some());
        Ok(())
    }

    #[test]
    fn bounded_context_never_truncates_reservations() -> Result<()> {
        let mut tasks: Vec<_> = (0..MAX_CONTEXT)
            .map(|n| task("busy", &format!("w-{n}"), &[]))
            .collect();
        tasks.push(task("other", "target", &[]));
        let mut db = setup(&tasks)?;
        db.execute("UPDATE optimization_work_queue SET phase='uncertain',generation=1 WHERE project='busy'",[])?;
        let host = Fake::default();
        let target = lookup(&db, "other", "target")?.unwrap();
        assert!(reserve(&mut db, &target, &host)
            .unwrap_err()
            .to_string()
            .contains("too many outstanding"));
        assert_eq!(lookup(&db, "other", "target")?.unwrap(), target);
        let released = lookup(&db, "busy", "w-0")?.unwrap().attempt();
        assert_eq!(record_completion(&mut db, &released, REV)?, Change::Applied);
        let attempt = reserve(&mut db, &target, &host)?.unwrap().attempt();
        assert!(begin_launch_candidate(&mut db, &attempt, &host)?);
        Ok(())
    }

    #[test]
    fn a_page_of_waiting_tasks_does_not_hide_another_projects_release() -> Result<()> {
        let mut tasks = vec![task("a", "root", &[])];
        for n in 0..32 {
            tasks.push(task("a", &format!("child-{n}"), &["root"]));
        }
        tasks.extend([task("b", "root", &[]), task("b", "child-0", &["root"])]);
        let mut db = setup(&tasks)?;
        let host = Fake::default();
        let waiting_on = claim(&mut db)?;
        assert_eq!(waiting_on.project, "a");
        assert!(begin_launch(&mut db, &waiting_on, &host)?);
        let ready = claim(&mut db)?;
        assert_eq!(ready.project, "b");
        assert!(begin_launch(&mut db, &ready, &host)?);
        // The host committed success but lost the notification.
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        assert_eq!(record_completion_in(&tx, &ready, REV)?, Change::Applied);
        tx.commit()?;
        let first = entries_page(&db, None)?;
        assert_eq!(first.entries.len(), PAGE_SIZE);
        let second = entries_page(&db, first.next)?;
        assert_eq!(second.next, None);
        assert_eq!([first.entries, second.entries].concat(), entries(&db)?);

        let waiting = queued_page(&db, None)?;
        assert_eq!(waiting.entries.len(), PAGE_SIZE);
        for candidate in &waiting.entries {
            assert!(reserve(&mut db, candidate, &host)?.is_none());
        }
        let next = queued_page(&db, waiting.next)?;
        assert_eq!(next.entries.len(), 1);
        assert_eq!(next.next, None);
        let child = reserve(&mut db, &next.entries[0], &host)?
            .unwrap()
            .attempt();
        assert_eq!(
            (child.project.as_str(), child.id.as_str()),
            ("b", "child-0")
        );
        assert!(claim_next(&mut db, &host)?.is_none());
        assert_eq!(
            inspect(&db, &host)?
                .iter()
                .filter(|d| matches!(d.status, Status::Waiting(_)))
                .count(),
            32
        );
        Ok(())
    }

    #[test]
    fn duplicate_concurrent_wakeups_have_one_winner_per_transition() -> Result<()> {
        use std::{sync::Barrier, thread, time::Instant};
        const N: usize = 8;
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("race.sqlite");
        let mut db = Connection::open(&path)?;
        init(&db)?;
        let host = Fake::default();
        enqueue(
            &mut db,
            &[task("p", "root", &[]), task("p", "child", &["root"])],
            &host,
        )?;
        let mut connections = (0..N)
            .map(|_| Connection::open(&path))
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let barrier = Barrier::new(N);
        let mut race = |op: &(dyn Fn(&mut Connection) -> Result<bool> + Sync)| {
            thread::scope(|s| {
                let handles: Vec<_> = connections
                    .iter_mut()
                    .map(|db| {
                        s.spawn(|| {
                            barrier.wait();
                            op(db)
                        })
                    })
                    .collect();
                handles
                    .into_iter()
                    .map(|h| h.join().unwrap().unwrap() as usize)
                    .sum::<usize>()
            })
        };
        let start = Instant::now();
        let selected = lookup(&db, "p", "root")?.unwrap();
        let claims = race(&|db| Ok(reserve(db, &selected, &host)?.is_some()));
        let attempt = entries(&db)?[0].attempt();
        let sends = race(&|db| begin_launch_candidate(db, &attempt, &host));
        let completions = race(&|db| Ok(record_completion(db, &attempt, REV)? == Change::Applied));
        let children = race(&|db| Ok(claim_next(db, &host)?.is_some()));
        let winners = [claims, sends, completions, children];
        eprintln!(
            "{N} connections, winners {winners:?} in {:?}",
            start.elapsed()
        );
        assert_eq!(winners, [1; 4]);
        assert_eq!(entries(&db)?[1].generation, 1);
        Ok(())
    }
}
