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
        ) STRICT;",
    )?;
    Ok(())
}

fn canonical(s: &str) -> bool {
    !s.is_empty() && s.trim() == s && !s.chars().any(char::is_control)
}

/// Insert a batch atomically. Requiring each edge to point to an existing
/// immutable row rules out cycles, cross-project edges and missing parents.
/// The callback checks the project's own registry, never the task's assertion.
pub fn enqueue(
    db: &mut Connection,
    tasks: &[Task],
    known_owner: impl Fn(&str, &str) -> bool,
) -> Result<usize> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut added = 0;
    for task in tasks {
        ensure!(
            canonical(&task.project) && canonical(&task.id),
            "invalid work key"
        );
        ensure!(
            canonical(&task.owner) && known_owner(&task.project, &task.owner),
            "unknown owner"
        );
        ensure!(!task.next_action.trim().is_empty(), "missing next action");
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

        let count = tx.execute(
            "INSERT INTO optimization_work_queue(project,id,definition) VALUES(?,?,?)
             ON CONFLICT(project,id) DO NOTHING",
            params![task.project, task.id, serde_json::to_string(task)?],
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
        }
        added += count;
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
    "SELECT definition,project,id,generation,phase,starts FROM optimization_work_queue";

/// Durable state in global insertion order, including every live reservation.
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
fn save(tx: &Transaction<'_>, work: &mut Entry, phase: Phase, starts: i64) -> Result<()> {
    let generation = work
        .generation
        .checked_add(i64::from(phase == Phase::Unsent))
        .ok_or_else(|| anyhow::anyhow!("generation exhausted"))?;
    let changed = tx.execute(
        "UPDATE optimization_work_queue SET phase=?,generation=?,starts=?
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
    work.phase = phase;
    work.generation = generation;
    work.starts = starts;
    Ok(())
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
    fn eligibility(&self, candidate: &Entry, queue: &[Entry]) -> Option<Eligibility>;

    /// Set `snapshot["tasks"] = Value::Array(tasks)` on this project's
    /// current T191 limits and external reservations, then return
    /// `orchestration::planner::plan(&snapshot)` unchanged. Do not cache waves.
    fn plan(&self, project: &str, tasks: Vec<Value>) -> Value;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    /// Zero-based position in this project's T193 ready list.
    Ready(usize),
    Held(&'static str),
    Waiting(Vec<String>),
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
/// Among the first eligible entries of those waves the oldest insertion wins.
/// Hold the host registry lock through accounting for the returned reservation.
/// A successful claim is still unsent. Persist [Entry::attempt] before calling
/// [begin_launch]. A duplicate wakeup must call this again with fresh evidence.
pub fn claim_next(db: &mut Connection, host: &impl Host) -> Result<Option<Entry>> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let decisions = inspect(&tx, host)?;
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
    let starts = work.starts;
    save(&tx, &mut work, Phase::Unsent, starts)?;
    tx.commit()?;
    Ok(Some(work))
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
    if hold(host, work, &all).is_some() {
        return Ok(false);
    }
    save(&tx, &mut work.clone(), Phase::Uncertain, work.starts)?;
    tx.commit()?;
    Ok(true)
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
    use Phase::*;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut work = {
        let mut stmt = tx.prepare(&format!("{SELECT} WHERE project=? AND id=?"))?;
        let mut rows = stmt.query(params![attempt.project, attempt.id])?;
        let Some(row) = rows.next()? else {
            return Ok(Change::Stale);
        };
        entry(row)?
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
    save(&tx, &mut work, phase, starts)?;
    tx.commit()?;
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

    fn known(_: &str, owner: &str) -> bool {
        owner == "reviewer"
    }

    fn setup(tasks: &[Task]) -> Result<Connection> {
        let mut db = Connection::open_in_memory()?;
        init(&db)?;
        enqueue(&mut db, tasks, known)?;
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
        assert_eq!(enqueue(&mut db, std::slice::from_ref(&root), known)?, 1);
        assert_eq!(enqueue(&mut db, std::slice::from_ref(&root), known)?, 0);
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
            assert!(enqueue(&mut db, &[task("a", "rollback", &[]), bad], known).is_err());
            assert_eq!(entries(&db)?.len(), 1);
        }
        assert!(enqueue(
            &mut db,
            &[task("b", "x", &["y"]), task("b", "y", &["x"])],
            known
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
            let mut result = json!({"ready":[],"assignments":{},"blocked":[]});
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
}
