//! A second supervisor can see the same FIFO page. Only the host that
//! consumes the durable send right may enter Council's ordinary launch path.
use super::work_queue as queue;
use crate::{
    orchestration::{self, dispatch, planner},
    state::AppState,
    store::{Store, Thread},
};
use anyhow::{ensure, Context, Result};
use queue::{Attempt, Eligibility, Entry, Observation, Task};
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;

const MAX_CONTEXT: usize = 256;

pub(super) fn init(store: &Store) -> Result<()> {
    let c = store.conn();
    queue::init(&c)?;
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS optimization_dispatch (
            id TEXT PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE,
            project TEXT NOT NULL, revision TEXT NOT NULL,
            attempt INTEGER NOT NULL, generation INTEGER NOT NULL,
            done_revision TEXT
        );
        CREATE INDEX IF NOT EXISTS optimization_work_reserved
            ON optimization_work_queue(seq) WHERE phase NOT IN ('queued','done');",
    )?;
    if !c.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('optimization_dispatch')
        WHERE name='done_revision')",
        [],
        |r| r.get::<_, bool>(0),
    )? {
        c.execute_batch("ALTER TABLE optimization_dispatch ADD COLUMN done_revision TEXT")?;
    }
    // The pinned claim_next owns its IMMEDIATE transaction. A connection-local
    // trigger binds that claim to this host's worker in the same commit.
    c.execute_batch(
        "CREATE TEMP TRIGGER IF NOT EXISTS optimization_bind
         AFTER UPDATE OF phase ON main.optimization_work_queue
         WHEN OLD.phase='queued' AND NEW.phase='unsent'
         BEGIN
            INSERT INTO optimization_dispatch(id,project,revision,attempt,generation)
            SELECT id,project_id,json_extract(NEW.definition,'$.input_revision'),NEW.generation,
                   CASE WHEN cloud=1 AND backend='claude' THEN 0 ELSE 1 END
            FROM threads WHERE id=NEW.id AND project_id=NEW.project AND kind='worker'
                AND status='queued' AND generation=0 AND session_id IS NULL
                AND account_id=json_extract(NEW.definition,'$.owner')
            ON CONFLICT(id) DO UPDATE SET attempt=excluded.attempt,done_revision=NULL
                WHERE attempt < excluded.attempt AND revision=excluded.revision;
            SELECT CASE WHEN changes()!=1 THEN RAISE(ABORT,'Worker claim changed') END;
         END;",
    )?;
    Ok(())
}

// The input is the immutable assignment, not a claim about the output
// revision or a moving git ref. Include even dependencies outside this queue.
pub(super) fn revision(t: &Thread, facts: &Value) -> String {
    let input = json!([
        t.project_id,
        t.id,
        t.account_id,
        t.backend,
        t.model,
        t.profile,
        t.created_by,
        t.title,
        t.task,
        t.visual,
        t.cloud,
        t.worktree_path,
        t.branch,
        t.base,
        // Claude fills this column with its checkout receipt after claim.
        // Only Codex's environment is part of the requested assignment.
        (t.backend == "codex").then_some(&t.cloud_env),
        t.issue,
        facts
    ]);
    format!("{:x}", Sha256::digest(input.to_string().as_bytes()))
}

fn enrolled(store: &Store, project: &str, id: &str) -> Result<bool> {
    Ok(store.conn().query_row(
        "SELECT EXISTS(SELECT 1 FROM optimization_work_queue WHERE project=? AND id=?)",
        params![project, id],
        |r| r.get(0),
    )?)
}

/// Direct launches and pre-upgrade parents stay external. Their edges
/// remain mandatory in dispatch::planner_input. Never invent a parent run.
pub(crate) fn stage(st: &AppState, t: &Thread) -> Result<()> {
    if st.settings().heartbeat_minutes == 0 {
        return Ok(());
    }
    let store = &st.store;
    init(store)?;
    if enrolled(store, &t.project_id, &t.id)? {
        return Ok(());
    }
    let mut facts = dispatch::facts(store, &t.id)?;
    let input_revision = revision(t, &facts);
    let mut dependencies = vec![];
    for dep in facts["dependencies"].as_array().into_iter().flatten() {
        let id = dep.as_str().context("Invalid prerequisite")?;
        if enrolled(store, &t.project_id, id)? {
            dependencies.push(id.to_owned());
        }
    }
    facts
        .as_object_mut()
        .context("Invalid assignment")?
        .remove("dependencies");
    facts["provider"] = json!(t.backend);
    facts["visual"] = json!(t.visual);
    if t.profile != "read_only" && facts.get("files").is_none() {
        facts["files"] = json!(["."]);
    }
    let account = store.account(t.account_id.as_deref().context("Missing owner")?)?;
    ensure!(account.kind.as_str() == t.backend, "Worker account changed");
    let task = Task {
        project: t.project_id.clone(),
        id: t.id.clone(),
        owner: account.id.clone(),
        next_action: format!("Start authorized thread {}", t.number),
        input_revision,
        facts,
        dependencies,
    };
    queue::enqueue(&mut store.conn(), &[task], |project, owner| {
        project == t.project_id && owner == account.id
    })?;
    Ok(())
}

/// The FIFO pass selects *one* candidate. Supply only that worker's live
/// authority and the same reservation snapshot used at registration. No I/O
/// or store re-entry is permitted inside the queue's SQLite callbacks.
struct Host {
    worker: Thread,
    revision: String,
    input: Value,
    free_slots: usize,
    // Worker id -> cloud placement for claims not represented by a
    // running thread. Only local ones count against the machine cap.
    unregistered: HashMap<String, bool>,
}

impl queue::Host for Host {
    fn eligibility(&self, e: &Entry, all: &[Entry]) -> Option<Eligibility> {
        let t = &self.worker;
        if e.task.project != t.project_id
            || e.task.id != t.id
            || e.task.facts["provider"] != t.backend
        {
            return None;
        }
        // This pin checks eligibility alone on begin_launch. Repeat the
        // planner check there, crediting only this candidate's own claim.
        if e.phase == queue::Phase::Unsent {
            let rows = all
                .iter()
                .filter(|other| {
                    other.task.project == t.project_id
                        && (other.task.id == t.id || self.unregistered.contains_key(&other.task.id))
                })
                .map(|other| {
                    let mut row = other.task.facts.clone();
                    row["id"] = json!(other.task.id);
                    row["status"] = json!(if other.task.id == t.id {
                        "pending"
                    } else {
                        "active"
                    });
                    row
                })
                .collect();
            dispatch::check(&self.plan(&t.project_id, rows), t).ok()?;
        }
        // Never spend capacity a second time while another sender is between
        // consuming a right and registering its worker.
        let reserved = all
            .iter()
            .filter(|other| {
                other.task.id != t.id
                    && matches!(
                        other.phase,
                        queue::Phase::Unsent
                            | queue::Phase::Uncertain
                            | queue::Phase::LaunchUnknown
                    )
                    && self.unregistered.get(&other.task.id) == Some(&false)
            })
            .count();
        Some(Eligibility {
            owner: t.account_id.clone()?,
            input_revision: self.revision.clone(),
            capable: true,
            approved: true,
            resources: reserved < self.free_slots,
        })
    }

    fn plan(&self, project: &str, tasks: Vec<Value>) -> Value {
        if project != self.worker.project_id {
            return Value::Null;
        }
        let mut input = self.input.clone();
        let Some(row) = tasks.iter().find(|v| v["id"] == self.worker.id) else {
            return Value::Null;
        };
        if input.is_null() {
            input = json!({"tasks":[row]});
        }
        // Before registration an uncertain launch has no active thread row
        // yet. Include its project reservation exactly once.
        if let Some(rows) = input["tasks"].as_array_mut() {
            for task in tasks.into_iter().filter(|row| {
                row["id"]
                    .as_str()
                    .is_some_and(|id| self.unregistered.contains_key(id))
                    && matches!(
                        row["status"].as_str(),
                        Some("active" | "uncertain" | "stalled")
                    )
            }) {
                if !rows.iter().any(|v| v["id"] == task["id"]) {
                    rows.push(task);
                }
            }
        }
        // Planned workers already have all active peers, full dependency
        // closure (including non-queue parents) and retry counts in input.
        planner::plan(&input)
    }
}

fn evidence(st: &AppState, selected: &Thread) -> Result<Host> {
    let t = st.store.thread(&selected.id)?;
    ensure!(
        t == *selected
            && t.kind == "worker"
            && t.status == "queued"
            && t.generation == 0
            && t.session_id.is_none(),
        "Selection changed"
    );
    let a = st
        .store
        .account(t.account_id.as_deref().context("Missing worker account")?)?;
    ensure!(a.kind.as_str() == t.backend, "Provider changed");
    let settings = st.settings();
    ensure!(
        settings.heartbeat_minutes > 0 && crate::projects::queue::eligible(st, &t),
        "Worker held"
    );
    orchestration::launch(
        &st.store,
        &settings,
        &a,
        Some(&t.project_id),
        Some(&t.id),
        t.model.as_deref(),
        None,
    )?;
    let input = dispatch::planner_input(st, &t)?.unwrap_or_default();
    let revision = revision(&t, &dispatch::facts(&st.store, &t.id)?);
    let free_slots = if t.cloud {
        usize::MAX
    } else {
        (settings.max_workers as usize)
            .saturating_sub(crate::projects::coordinator::running_workers(st, None))
    };
    let unregistered = st.store.conn().prepare(
        "SELECT q.id,t.cloud FROM optimization_work_queue q INDEXED BY optimization_work_reserved
         JOIN threads t ON t.id=q.id AND t.project_id=q.project
         WHERE q.phase NOT IN ('queued','done') AND
           ((t.status='queued' AND q.phase IN ('unsent','uncertain','launch_unknown'))
            OR (t.cloud=1 AND q.phase IN ('uncertain','running','launch_unknown','worker_missing') AND t.status IN ('failed','stopped')))
         LIMIT ?"
    )?.query_map([MAX_CONTEXT + 1], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<HashMap<_,_>>>()?;
    ensure!(
        unregistered.len() <= MAX_CONTEXT,
        "Too many outstanding reservations"
    );
    Ok(Host {
        worker: t,
        revision,
        input,
        free_slots,
        unregistered,
    })
}

// A billing change after a crash must never turn uncertain delivery into
// a definitive setup failure. The actual claim repeats this check.
pub(crate) fn can_preflight(st: &AppState, t: &Thread) -> Result<bool> {
    Ok(st.store.conn().query_row(
        "SELECT NOT EXISTS(SELECT 1 FROM optimization_work_queue WHERE project=? AND id=? AND phase!='queued')",
        params![t.project_id,t.id], |r| r.get(0))?)
}

/// Called under queue_lock. A disabled host may still run ordinary T208
/// launches, but must never bypass an outstanding durable reservation.
pub(crate) fn claim(st: &AppState, t: &Thread) -> Result<bool> {
    let store = &st.store;
    if st.settings().heartbeat_minutes == 0 {
        let c = store.conn();
        let installed: bool = c.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='optimization_work_queue')",
            [],
            |r| r.get(0),
        )?;
        return Ok(!installed
            || !c.query_row(
                "SELECT EXISTS(SELECT 1 FROM optimization_work_queue WHERE project=? AND id=?)",
                params![t.project_id, t.id],
                |r| r.get::<_, bool>(0),
            )?);
    }
    // Pre-upgrade rows retain their native T208 generation and
    // unsent-launch fences, without manufacturing a historical attempt.
    if !enrolled(store, &t.project_id, &t.id)? {
        return Ok(true);
    }
    if !can_preflight(st, t)? {
        return Ok(false);
    }
    let facts = dispatch::facts(store, &t.id)?;
    let parents = facts["dependencies"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    ensure!(parents.len() < MAX_CONTEXT, "Queue context too large");
    for dep in parents {
        let parent = store.thread(dep.as_str().context("Invalid prerequisite")?)?;
        ensure!(
            parent.project_id == t.project_id && parent.kind == "worker" && parent.status == "done",
            "Prerequisite held"
        );
        observe(st, &parent)?;
    }
    let host = evidence(st, t)?;
    let Some(entry) = queue::claim_next(&mut store.conn(), &host)? else {
        return Ok(false);
    };
    let attempt = entry.attempt();
    let prepared = (|| -> Result<bool> {
        ensure!(
            attempt.project == t.project_id && attempt.id == t.id,
            "Unexpected claim"
        );
        let fresh = evidence(st, t)?;
        queue::begin_launch(&mut store.conn(), &attempt, &fresh)
    })();
    if !matches!(prepared, Ok(true)) {
        // Only an unsent reservation can be released by this observation.
        queue::reconcile(&mut store.conn(), &attempt, Observation::AbandonedUnsent)?;
    }
    prepared
}

pub(super) fn complete(tx: &rusqlite::Transaction<'_>, t: &Thread, revision: &str) -> Result<()> {
    // record_completion opens its own transaction. Persist evidence here so
    // a crash after the source commit cannot lose an explicit owner decision.
    tx.execute(
        "UPDATE optimization_dispatch SET done_revision=?4
        WHERE project=?1 AND id=?2 AND generation=?3 AND revision=?4",
        params![t.project_id, t.id, t.generation, revision],
    )?;
    Ok(())
}

/// Before any supervisor can send, recover only rights that provably have
/// not been consumed. A crash after begin_launch always leaves a hold.
pub(crate) fn recover(st: &AppState) -> Result<()> {
    if st.settings().heartbeat_minutes == 0 {
        return Ok(());
    }
    let completed = st.store.conn().prepare(
        "SELECT q.id FROM optimization_work_queue q INDEXED BY optimization_work_reserved
         JOIN optimization_dispatch d ON d.id=q.id AND d.project=q.project AND d.attempt=q.generation
         JOIN threads t ON t.id=d.id AND t.generation=d.generation
         WHERE q.phase NOT IN ('queued','done') AND q.phase IN ('uncertain','running','launch_unknown','worker_missing')
           AND t.status='done' AND d.done_revision=d.revision ORDER BY q.seq LIMIT 32"
    )?.query_map([], |r| r.get::<_,String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
    for id in completed {
        observe(st, &st.store.thread(&id)?)?;
    }
    let mut c = st.store.conn();
    let pending = c.prepare(
        "SELECT q.project,q.id,json_extract(q.definition,'$.input_revision'),q.generation,q.phase
         FROM optimization_work_queue q INDEXED BY optimization_work_reserved
         JOIN threads t ON t.id=q.id AND t.project_id=q.project
         WHERE q.phase NOT IN ('queued','done') AND (
           (t.status='queued' AND q.phase IN ('unsent','uncertain'))
           OR (t.cloud=1 AND t.status IN ('failed','stopped') AND q.phase IN ('uncertain','running')
               AND coalesce(json_extract(t.cloud_monitor,'$.state'),'')!='failed'))
         ORDER BY q.seq LIMIT 32"
    )?.query_map([], |r| Ok((Attempt {project:r.get(0)?,id:r.get(1)?,input_revision:r.get(2)?,generation:r.get(3)?},r.get::<_,String>(4)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (attempt, phase) in pending {
        let observation = if phase == "unsent" {
            Observation::AbandonedUnsent
        } else {
            // The interruption sweep runs before AppState exists. Save the
            // judgment request before advancing out of the recoverable phase.
            super::notices::interrupted(&mut c, &attempt)?;
            Observation::Missing
        };
        queue::reconcile(&mut c, &attempt, observation)?;
    }
    Ok(())
}

pub(crate) fn observe(st: &AppState, t: &Thread) -> Result<()> {
    if st.settings().heartbeat_minutes == 0 {
        return Ok(());
    }
    let attempt = st.store.conn().query_row(
        "SELECT revision,attempt FROM optimization_dispatch WHERE project=? AND id=? AND generation=?
         AND (?!='done' OR done_revision=revision)",
        params![t.project_id,t.id,t.generation,t.status],
        |r| Ok(Attempt { project: t.project_id.clone(), id:t.id.clone(), input_revision:r.get(0)?, generation:r.get(1)? }),
    ).optional()?;
    let Some(attempt) = attempt else {
        return Ok(());
    };
    let current = revision(t, &dispatch::facts(&st.store, &t.id)?);
    if current != attempt.input_revision {
        return Ok(());
    }
    let mut c = st.store.conn();
    match t.status.as_str() {
        "done" => {
            queue::record_completion(&mut c, &attempt, &current)?;
        }
        // A failed turn leaves the session available for owner-directed
        // follow-up. Only a definite process death would warrant WorkerDied.
        "failed"
            if t.cloud
                && !t
                    .cloud_monitor
                    .as_ref()
                    .is_some_and(|m| m.state == "failed") =>
        {
            queue::reconcile(&mut c, &attempt, Observation::Missing)?;
        }
        "working" | "idle" | "cloud_pending" => {
            queue::reconcile(&mut c, &attempt, Observation::Running)?;
        }
        _ => {}
    }
    Ok(())
}
