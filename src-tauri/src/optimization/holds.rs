//! Owner decisions on cloud launches whose delivery was never confirmed.
//! Only the local desktop commands call this. Never expose it through MCP,
//! Remote or a timer. An acknowledgement gives up the local reservation. It
//! proves nothing about delivery, and stops, resends and completes nothing.
use super::work_queue::{Phase, Task, PAGE_SIZE};
use crate::{state::AppState, store::now_ms};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// Exactly what the owner inspected. Any difference at commit is stale,
/// including a worker removed or restarted in the meantime.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Hold {
    pub project: String,
    pub id: String,
    /// Queue position. It identifies this reservation together with the key.
    pub row: i64,
    pub revision: String,
    pub attempt: i64,
    pub phase: Phase,
    /// None once the worker is gone.
    pub worker_generation: Option<i64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Acknowledgement {
    hold: Hold,
    remote_may_continue: bool,
}

// The same ambiguity test as work_queue::retire, plus launches whose worker
// went missing: a restart can cut one off after it first counted as running, and recovery may
// reach its row only passes later. A worker that is still listed must have ended here without a
// trusted session. Its launch holds 'starting' for as long as a sender can exist. A launch that
// was refused or never sent (the same words as Store::cloud_launch_unconfirmed) created nothing.
const HELD: &str = "FROM optimization_work_queue q INDEXED BY optimization_work_reserved
    LEFT JOIN threads t ON t.id=q.id AND t.project_id=q.project
    LEFT JOIN optimization_retired r ON r.project=q.project AND r.id=q.id
    LEFT JOIN projects p ON p.id=q.project
    WHERE q.phase NOT IN ('queued','done') AND q.phase IN ('uncertain','running','launch_unknown','worker_missing')
      AND ((t.id IS NULL AND r.held=1 AND r.generation=q.generation AND r.definition=q.definition)
        OR (r.id IS NULL AND t.kind='worker' AND t.cloud=1 AND t.status IN ('failed','stopped','done')
          AND coalesce(t.error,'') NOT LIKE 'Codex did not accept the cloud task%' AND instr(coalesce(t.error,''),'No prompt sent.')=0
          AND (t.cloud_phase='conflict' OR
            (t.cloud_phase='sent' AND length(trim(coalesce(t.session_id,'')))=0))))";

const FIELDS: &str =
    "q.seq,q.project,q.id,q.definition,q.generation,q.phase,t.generation,t.title,t.status,p.name";

type Row = (Hold, Task, Option<String>, Option<String>, Option<String>);

fn row(r: &rusqlite::Row<'_>) -> Result<Row> {
    let mut task: Task = serde_json::from_str(&r.get::<_, String>(3)?)?;
    // Every hold is a cloud launch. Its saved definition stays as it is.
    crate::projects::visual_output::scope_entry(&mut task.facts, &task.id, true);
    let hold = Hold {
        row: r.get(0)?,
        project: r.get(1)?,
        id: r.get(2)?,
        revision: task.input_revision.clone(),
        attempt: r.get(4)?,
        phase: serde_json::from_value(Value::String(r.get(5)?))?,
        worker_generation: r.get(6)?,
    };
    ensure!(
        task.project == hold.project && task.id == hold.id,
        "Inconsistent queue entry"
    );
    Ok((hold, task, r.get(7)?, r.get(8)?, r.get(9)?))
}

/// A store that never enabled the queue has no holds. Reading installs nothing.
fn installed(c: &Connection) -> Result<bool> {
    Ok(c.query_row(
        "SELECT count(*)=2 FROM sqlite_master WHERE type='table'
         AND name IN ('optimization_work_queue','optimization_retired')",
        [],
        |r| r.get(0),
    )?)
}

/// One page of holds in queue order, from every project.
pub(crate) fn list(st: &AppState, after: Option<i64>) -> Result<Value> {
    let mut c = st.store.conn();
    let tx = c.transaction()?;
    if !installed(&tx)? {
        return Ok(json!({"total":0,"holds":[],"next":null}));
    }
    let total: i64 = tx.query_row(&format!("SELECT count(*) {HELD}"), [], |r| r.get(0))?;
    let mut stmt = tx.prepare(&format!(
        "SELECT {FIELDS} {HELD} AND q.seq>? ORDER BY q.seq LIMIT {PAGE_SIZE}"
    ))?;
    let mut rows = stmt.query([after.unwrap_or(0)])?;
    let mut holds = vec![];
    let mut next = None;
    while let Some(r) = rows.next()? {
        let (hold, task, title, status, project_name) = row(r)?;
        next = Some(hold.row);
        holds.push(json!({
            "hold": hold,
            "project_name": project_name,
            "title": title,
            "worker_status": status,
            "next_action": task.next_action,
            "provider": task.facts["provider"],
            "account_id": task.owner,
            "files": task.facts["files"],
        }));
    }
    let next = next.filter(|_| holds.len() == PAGE_SIZE);
    Ok(json!({"total":total,"holds":holds,"next":next}))
}

/// Would removing this worker leave a reservation that only the owner can clear? The same test as
/// work_queue::retire, which keeps one for a launch that may have reached its provider.
pub(crate) fn outlives_removal(c: &Connection, id: &str) -> Result<bool> {
    Ok(installed(c)? && c.query_row(
        "SELECT EXISTS(SELECT 1 FROM optimization_work_queue q JOIN threads t ON t.id=q.id AND t.project_id=q.project
         WHERE q.id=? AND q.phase IN ('uncertain','launch_unknown') AND t.cloud=1 AND (t.cloud_phase='conflict'
            OR (t.cloud_phase='sent' AND length(trim(coalesce(t.session_id,'')))=0)))", [id], |r| r.get(0))?)
}

/// Launches of this project that only the owner can clear, as `(worker id, assignment facts)`.
/// The planner starts from exactly what [`list`] shows. How long it holds a slot and files is
/// `dispatch::reservation`'s decision.
pub(crate) fn reserved(c: &Connection, project: &str) -> Result<Vec<(String, Value)>> {
    if !installed(c)? {
        return Ok(vec![]);
    }
    let rows = c
        .prepare(&format!("SELECT {FIELDS} {HELD} AND q.project=? ORDER BY q.seq"))?
        .query_map([project], |r| Ok(row(r)))?
        .collect::<rusqlite::Result<Result<Vec<_>>>>()??;
    Ok(rows.into_iter().map(|(hold, task, ..)| (hold.id, task.facts)).collect())
}

/// The tombstone stays, so this assignment can never get a second send right
/// and its dependents keep waiting. See completion::phase.
pub(crate) fn release(c: &mut Connection, expected: &Hold) -> Result<()> {
    const STALE: &str = "This hold changed or was already acknowledged. Reload and inspect it again.";
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    ensure!(installed(&tx)?, STALE);
    let current = tx
        .prepare(&format!("SELECT {FIELDS} {HELD} AND q.project=? AND q.id=?"))?
        .query_map(params![expected.project, expected.id], |r| Ok(row(r)))?
        .next()
        .transpose()?
        .transpose()?;
    ensure!(current.is_some_and(|(hold, ..)| hold == *expected), STALE);
    let retired = if expected.worker_generation.is_none() {
        tx.execute(
            "UPDATE optimization_retired SET held=0 WHERE project=? AND id=? AND held=1",
            params![expected.project, expected.id],
        )?
    } else {
        tx.execute(
            "INSERT INTO optimization_retired(project,id,definition,generation,phase,starts,held)
             SELECT project,id,definition,generation,phase,starts,0
             FROM optimization_work_queue WHERE project=? AND id=?",
            params![expected.project, expected.id],
        )?
    };
    let phase = serde_json::to_value(expected.phase)?;
    let released = tx.execute(
        "DELETE FROM optimization_work_queue
         WHERE seq=? AND project=? AND id=? AND generation=? AND phase=?",
        params![
            expected.row,
            expected.project,
            expected.id,
            expected.attempt,
            phase.as_str()
        ],
    )?;
    ensure!(retired == 1 && released == 1, STALE);
    // Keep the owner's decision apart from an automatic release.
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS optimization_acknowledged (
            project TEXT NOT NULL, id TEXT NOT NULL, seq INTEGER NOT NULL,
            revision TEXT NOT NULL, attempt INTEGER NOT NULL, phase TEXT NOT NULL,
            worker_generation INTEGER, acknowledged_at INTEGER NOT NULL,
            PRIMARY KEY(project, id)
        ) STRICT;",
    )?;
    tx.execute(
        "INSERT INTO optimization_acknowledged VALUES(?,?,?,?,?,?,?,?)",
        params![
            expected.project,
            expected.id,
            expected.row,
            expected.revision,
            expected.attempt,
            phase.as_str(),
            expected.worker_generation,
            now_ms()
        ],
    )?;
    tx.commit()?;
    Ok(())
}

pub(crate) async fn acknowledge(st: &AppState, input: Value) -> Result<Value> {
    let input: Acknowledgement =
        serde_json::from_value(input).context("Invalid acknowledgement")?;
    ensure!(
        input.remote_may_continue,
        "Acknowledge that the remote work may still be running"
    );
    // Admission claims under this lock too. A registered worker can still
    // receive its session, even if its row already says stopped.
    let registry = st.workers.lock().await;
    ensure!(
        !registry.contains_key(&input.hold.id),
        "This worker is still active here. Stop it and inspect the hold again."
    );
    release(&mut st.store.conn(), &input.hold)?;
    Ok(json!({"acknowledged":input.hold}))
}

/// Whether the key was removed from the queue without a verified result.
pub(super) fn retired(c: &Connection, project: &str, id: &str) -> Result<bool> {
    Ok(installed(c)?
        && c.query_row(
            "SELECT 1 FROM optimization_retired WHERE project=? AND id=?",
            [project, id],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}
