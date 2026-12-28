//! A second supervisor can see the same FIFO page. Only the host that
//! consumes the durable send right may enter Council's ordinary launch path.
use super::work_queue as queue;
use crate::{
    orchestration::{self, dispatch, planner},
    state::AppState,
    store::{Store, Thread},
};
use crate::projects::computers::Places;
use anyhow::{ensure, Context, Result};
pub(crate) use queue::{retire_in, PAGE_SIZE};
use queue::{Attempt, Eligibility, Entry, Observation, Phase, Task, MAX_CONTEXT};
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};

pub(super) fn init(store: &Store) -> Result<()> {
    let c = store.conn();
    queue::init(&c)?;
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS optimization_dispatch (
            id TEXT PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE,
            project TEXT NOT NULL, revision TEXT NOT NULL,
            attempt INTEGER NOT NULL, generation INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS optimization_result (
            id TEXT PRIMARY KEY REFERENCES optimization_dispatch(id) ON DELETE CASCADE,
            project TEXT NOT NULL, owner TEXT NOT NULL, attempt INTEGER NOT NULL,
            generation INTEGER NOT NULL, revision TEXT NOT NULL, sha TEXT NOT NULL
        );",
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

/// Cloud overflow: the moved worker's queue entry follows its new runner, in
/// the store's transaction. Work that was never enrolled has nothing to move.
pub(crate) fn reassign_in(tx: &rusqlite::Transaction<'_>, moved: &Thread, facts: &Value) -> Result<()> {
    let installed: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='optimization_work_queue')",
        [],
        |r| r.get(0),
    )?;
    if !installed {
        return Ok(());
    }
    queue::reassign_in(
        tx,
        &moved.project_id,
        &moved.id,
        moved.account_id.as_deref().context("Missing owner")?,
        &revision(moved, facts),
        &moved.backend,
    )
}

/// The current durable queue entry of one worker, if it is enrolled.
pub(crate) fn entry(store: &Store, project: &str, id: &str) -> Result<Option<Entry>> {
    if !store.conn().query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='optimization_work_queue')",
        [],
        |r| r.get::<_, bool>(0),
    )? {
        return Ok(None);
    }
    queue::lookup(&store.conn(), project, id)
}

fn enrolled(store: &Store, project: &str, id: &str) -> Result<bool> {
    Ok(queue::lookup(&store.conn(), project, id)?.is_some())
}

/// The two positions belong to one FIFO pass. A held or deleted thread still
/// consumes its place in the page. A slot release can revisit the head without
/// resetting heartbeat progress.
#[derive(Default, Clone, Copy, PartialEq)]
pub(crate) struct Cursor {
    legacy: Option<(i64, i64)>,
    enrolled: Option<i64>,
}

pub(crate) struct Selection {
    pub worker: Option<Thread>,
    pub entry: Option<Entry>,
    pub after: Cursor,
}

/// Merge waiting pre-upgrade workers with the durable FIFO. Preserve T222's
/// sequence order even when an abandoned unsent claim moves to the tail.
pub(crate) fn page(store: &Store, mut cursor: Cursor, enabled: bool) -> Result<Vec<Selection>> {
    let limit = if enabled { PAGE_SIZE as i64 } else { -1 };
    let legacy = store.queued_page(cursor.legacy, limit, enabled)?;
    let mut legacy = legacy.into_iter().peekable();
    let mut selected = Vec::new();
    if enabled {
        let mut c = store.conn();
        let tx = c.transaction()?;
        let page = queue::queued_page(&tx, cursor.enrolled)?;
        for entry in page.entries {
            // Page.next alone would skip untouched rows at the eight-start
            // stop or when legacy workers take part of the page.
            let (seq, row): (i64, Option<i64>) = tx.query_row(
                "SELECT q.seq,t.rowid FROM optimization_work_queue q
                 LEFT JOIN threads t ON t.id=q.id AND t.project_id=q.project
                    AND t.status='queued' AND t.kind='worker' AND t.generation=0
                    AND t.session_id IS NULL AND (t.cloud=1 OR NOT EXISTS
                        (SELECT 1 FROM orchestration_runs r WHERE r.id=t.id))
                 WHERE q.project=? AND q.id=?",
                params![entry.task.project, entry.task.id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            let worker = if let Some(row) = row {
                let t = Store::thread_in(&tx, &entry.task.id)?;
                let key = (t.updated_at.unwrap_or_default(), row);
                while let Some((r, older)) =
                    legacy.next_if(|(r, v)| (v.updated_at.unwrap_or_default(), *r) < key)
                {
                    cursor.legacy = Some((older.updated_at.unwrap_or_default(), r));
                    selected.push(Selection {
                        worker: Some(older),
                        entry: None,
                        after: cursor,
                    });
                    if selected.len() == PAGE_SIZE {
                        return Ok(selected);
                    }
                }
                Some(t)
            } else {
                None
            };
            cursor.enrolled = Some(seq);
            selected.push(Selection {
                worker,
                entry: Some(entry),
                after: cursor,
            });
            if selected.len() == PAGE_SIZE {
                return Ok(selected);
            }
        }
    }
    for (row, worker) in legacy {
        cursor.legacy = Some((worker.updated_at.unwrap_or_default(), row));
        selected.push(Selection {
            worker: Some(worker),
            entry: None,
            after: cursor,
        });
        if enabled && selected.len() == PAGE_SIZE {
            break;
        }
    }
    Ok(selected)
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
    let host = Host {
        worker: t.clone(),
        revision: task.input_revision.clone(),
        input: None,
        free_slots: 0,
        unregistered: Default::default(),
        elsewhere: Default::default(),
    };
    queue::enqueue(&mut store.conn(), &[task], &host)?;
    Ok(())
}

/// The FIFO pass selects *one* candidate. Supply only that worker's live
/// authority and the same reservation snapshot used at registration. No I/O
/// or store re-entry is permitted inside the queue's SQLite callbacks.
struct Host {
    worker: Thread,
    revision: String,
    input: Option<Value>,
    free_slots: usize,
    // Worker id -> cloud placement for claims not represented by a
    // running thread. Only local ones count against the machine cap.
    unregistered: HashMap<String, bool>,
    // Those of them that run on another computer than this worker, or one of
    // the two in the cloud. They share no slots or resources with it.
    elsewhere: HashSet<String>,
}

impl queue::Host for Host {
    fn known_owner(&self, project: &str, owner: &str) -> bool {
        project == self.worker.project_id && self.worker.account_id.as_deref() == Some(owner)
    }

    fn eligibility(&self, e: &Entry, all: &[Entry]) -> Option<Eligibility> {
        let t = &self.worker;
        self.input.as_ref()?;
        if e.task.project != t.project_id
            || e.task.id != t.id
            || e.task.facts["provider"] != t.backend
        {
            return None;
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
                    && !self.elsewhere.contains(&other.task.id)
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
        let Some(mut input) = self.input.clone() else {
            // A T208 integration joins the assignment's inputs, not every
            // historical task in this project. The existing planner validates
            // its complete closure at admission and again at registration.
            let rows: Vec<_> = tasks
                .into_iter()
                .filter(|v| v["id"] == self.worker.id)
                .collect();
            return planner::plan(&json!({"tasks":rows}));
        };
        let Some(row) = tasks.iter().find(|v| v["id"] == self.worker.id) else {
            return Value::Null;
        };
        if input.is_null() {
            input = json!({"tasks":[row]});
        }
        // Before registration an uncertain launch has no active thread row
        // yet. Include its project reservation exactly once.
        if let Some(rows) = input["tasks"].as_array_mut() {
            for mut task in tasks.into_iter().filter(|row| {
                row["id"]
                    .as_str()
                    .is_some_and(|id| self.unregistered.contains_key(id))
                    && matches!(
                        row["status"].as_str(),
                        Some("active" | "uncertain" | "stalled")
                    )
            }) {
                if !rows.iter().any(|v| v["id"] == task["id"]) {
                    if task["id"].as_str().is_some_and(|id| self.elsewhere.contains(id)) {
                        task["resources"] = json!({});
                    }
                    rows.push(task);
                }
            }
        }
        // Planned workers already have all active peers, full dependency
        // closure (including non-queue parents) and retry counts in input.
        planner::plan(&input)
    }
}

#[derive(Debug)]
pub(crate) struct ContextLimit;
impl std::fmt::Display for ContextLimit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Queue held: candidate, prerequisites and reservations exceed the {MAX_CONTEXT}-entry limit")
    }
}
impl std::error::Error for ContextLimit {}

fn evidence(st: &AppState, selected: &Thread) -> Result<Host> {
    let t = Store::thread_in(&st.store.conn(), &selected.id)?;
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
    let facts = dispatch::facts(&st.store, &t.id)?;
    let revision = revision(&t, &facts);
    let parents = facts["dependencies"].as_array().map_or(0, Vec::len);
    ensure!(parents < MAX_CONTEXT, ContextLimit);
    let places = Places::read(st);
    let place = places.of(&t);
    let free_slots = if t.cloud {
        usize::MAX
    } else {
        (settings.max_workers as usize)
            .saturating_sub(places.running(st, &place, None))
    };
    // Bound the reservation read before filtering out already registered
    // workers. Reject overflow instead of using incomplete resource evidence.
    // A removed worker was stopped or never registered, so it uses no local
    // slot in any project. A held one still reserves its files.
    // What a worker that is still listed holds is the planner's decision
    // (dispatch::planner_input), the same one a start outside the queue gets.
    // Its queue row can stay open long after its work ended or its launch
    // failed, so that row alone reserves nothing here.
    let reservations = st.store.conn().prepare(
        "SELECT q.id, coalesce(t.cloud,1),
           t.id IS NULL OR (t.status='queued' AND q.phase IN ('unsent','uncertain','launch_unknown'))
         FROM optimization_work_queue q INDEXED BY optimization_work_reserved
         LEFT JOIN threads t ON t.id=q.id AND t.project_id=q.project
         WHERE q.phase NOT IN ('queued','done') AND NOT (q.project=? AND q.id=?)
         ORDER BY q.seq LIMIT ?"
    )?.query_map(params![t.project_id, t.id, MAX_CONTEXT - parents], |r| Ok((r.get::<_,String>(0)?, r.get::<_,bool>(1)?, r.get::<_,bool>(2)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    ensure!(
        1 + parents + reservations.len() <= MAX_CONTEXT,
        ContextLimit
    );
    let unregistered: HashMap<_, _> = reservations
        .into_iter()
        .filter_map(|(id, cloud, missing)| missing.then_some((id, cloud)))
        .collect();
    // A worker that was removed since has no known computer, so it isn't one of these.
    let elsewhere = unregistered.keys()
        .filter(|id| st.store.thread(id).is_ok_and(|o| places.of(&o) != place))
        .cloned().collect();
    Ok(Host {
        worker: t,
        revision,
        input: Some(input),
        free_slots,
        unregistered,
        elsewhere,
    })
}

// A billing change after a crash must never turn uncertain delivery into
// a definitive setup failure. The actual claim repeats this check.
pub(crate) fn can_preflight(st: &AppState, t: &Thread, selected: Option<&Entry>) -> Result<bool> {
    let current = queue::lookup(&st.store.conn(), &t.project_id, &t.id)?;
    Ok(current.as_ref() == selected && current.map_or(true, |e| e.phase == Phase::Queued))
}

#[cfg(test)]
pub(crate) fn claim(st: &AppState, t: &Thread) -> Result<bool> {
    let candidate = queue::lookup(&st.store.conn(), &t.project_id, &t.id)?;
    claim_selected(st, t, candidate.as_ref())
}

/// Called under queue_lock. A disabled host may still run ordinary T208
/// launches, but must never bypass an outstanding durable reservation.
pub(crate) fn claim_selected(st: &AppState, t: &Thread, selected: Option<&Entry>) -> Result<bool> {
    admit(st, t, selected, false)
}

/// Prove the exact T222 reservation would succeed before consuming T191's
/// one-use intent. No durable attempt or send right escapes this transaction.
pub(crate) fn preflight_review(st: &AppState, t: &Thread, selected: Option<&Entry>) -> Result<bool> {
    ensure!(selected.is_some() && super::notices::enabled(st), "Review enrollment required");
    admit(st, t, selected, true)
}

fn admit(st: &AppState, t: &Thread, selected: Option<&Entry>, probe: bool) -> Result<bool> {
    let store = &st.store;
    if st.settings().heartbeat_minutes == 0 {
        let c = store.conn();
        let installed: bool = c.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='optimization_work_queue')",
            [],
            |r| r.get(0),
        )?;
        return Ok(selected.is_none()
            && (!installed || queue::lookup(&c, &t.project_id, &t.id)?.is_none()));
    }
    if !can_preflight(st, t, selected)? {
        return Ok(false);
    }
    let Some(selected) = selected else {
        // A pre-upgrade worker retains its original T208 guards.
        return Ok(true);
    };
    let facts = dispatch::facts(store, &t.id)?;
    let parents = facts["dependencies"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    ensure!(parents.len() < MAX_CONTEXT, ContextLimit);
    for dep in parents {
        let parent = store.thread(dep.as_str().context("Invalid prerequisite")?)?;
        ensure!(
            parent.project_id == t.project_id && parent.kind == "worker" && parent.status == "done",
            "Prerequisite held"
        );
        ensure!(
            super::completion::satisfied(store, &parent)?,
            "Unverified prerequisite"
        );
    }
    let host = evidence(st, t)?;
    // Claude web has a receipt but no local worker registration.
    let generation = t.generation + i64::from(!t.cloud || t.backend != "claude");
    let attempt = {
        let mut c = store.conn();
        let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let Some(entry) = queue::claim_candidate_in(&tx, selected, &host)? else {
            return Ok(false);
        };
        let attempt = entry.attempt();
        ensure!(
            attempt.project == t.project_id
                && attempt.id == t.id
                && entry.task.owner == t.account_id.as_deref().unwrap_or_default(),
            "Selection changed"
        );
        let n = tx.execute(
            "INSERT INTO optimization_dispatch(id,project,revision,attempt,generation)
             SELECT id,project_id,?3,?4,?5 FROM threads WHERE id=?1 AND project_id=?2 AND kind='worker'
                 AND status='queued' AND generation=0 AND session_id IS NULL AND account_id=?6
             ON CONFLICT(id) DO UPDATE SET attempt=excluded.attempt,generation=excluded.generation
                 WHERE project=excluded.project AND attempt < excluded.attempt AND revision=excluded.revision",
            params![attempt.id,attempt.project,attempt.input_revision,attempt.generation,generation,entry.task.owner],
        )?;
        ensure!(n == 1, "Queue claim changed");
        if probe {
            tx.rollback()?;
            return Ok(true);
        }
        tx.commit()?;
        attempt
    };
    let prepared = (|| -> Result<bool> {
        let fresh = evidence(st, t)?;
        let mut c = store.conn();
        // Verify both generations. The queue counts reservations, whereas
        // the thread counts registrations. Keep the store locked until the
        // exact send right has been consumed.
        let matches: bool = c.query_row(
            "SELECT EXISTS(SELECT 1 FROM optimization_dispatch d
             JOIN threads t ON t.id=d.id AND t.project_id=d.project
             WHERE d.project=? AND d.id=? AND d.revision=? AND d.attempt=? AND d.generation=?
                AND t.kind='worker' AND t.status='queued' AND t.generation=?
                AND t.account_id=? AND t.session_id IS NULL)",
            params![
                attempt.project,
                attempt.id,
                attempt.input_revision,
                attempt.generation,
                generation,
                t.generation,
                t.account_id
            ],
            |r| r.get(0),
        )?;
        ensure!(matches, "Worker generation or assignment changed");
        queue::begin_launch_candidate(&mut c, &attempt, &fresh)
    })();
    if !matches!(prepared, Ok(true)) {
        // Only an unsent reservation can be released by this observation.
        queue::reconcile(&mut store.conn(), &attempt, Observation::AbandonedUnsent)?;
    }
    prepared
}

/// Registration refused a claimed worker before anything launched (another start took its
/// slot). Return its reservation to the queue so the next slot release can start it.
pub(crate) fn never_launched(st: &AppState, t: &Thread) -> Result<()> {
    if st.settings().heartbeat_minutes == 0 {
        return Ok(());
    }
    let mut c = st.store.conn();
    let Some(entry) = queue::lookup(&c, &t.project_id, &t.id)? else {
        return Ok(());
    };
    let current = Store::thread_in(&c, &t.id)?;
    if entry.phase == Phase::Uncertain && current.status == "queued" && current.generation == t.generation {
        queue::reconcile(&mut c, &entry.attempt(), Observation::NeverLaunched)?;
    }
    Ok(())
}

/// Codex refused a cloud launch and created nothing (see projects::cloud_rescue), and the worker
/// is back in the cloud queue as a fresh launch. Return its durable entry to the queue too: the
/// attempt ended without effects (WorkerDied) and its owner authorizes a fresh one (RetryCleared).
/// Retry limits and every host gate still apply to the new attempt.
pub(crate) fn retry_refused(st: &AppState, t: &Thread) -> Result<()> {
    if st.settings().heartbeat_minutes == 0 {
        return Ok(());
    }
    let mut c = st.store.conn();
    let installed: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='optimization_work_queue')",
        [],
        |r| r.get(0),
    )?;
    if !installed {
        return Ok(());
    }
    let Some(entry) = queue::lookup(&c, &t.project_id, &t.id)? else {
        return Ok(());
    };
    if entry.phase == Phase::Queued {
        return Ok(());
    }
    let attempt = entry.attempt();
    if entry.phase == Phase::Unsent {
        queue::reconcile(&mut c, &attempt, Observation::AbandonedUnsent)?;
    } else {
        queue::reconcile(&mut c, &attempt, Observation::WorkerDied)?;
        queue::reconcile(&mut c, &attempt, Observation::RetryCleared)?;
    }
    // A queued thread whose entry isn't queued would never be picked again: say so, and the caller
    // puts the thread back as it was.
    let after = queue::lookup(&c, &t.project_id, &t.id)?.map(|e| e.phase);
    anyhow::ensure!(after.is_none_or(|p| p == Phase::Queued), "its queue entry stayed {after:?}");
    Ok(())
}

/// Release reservations left by workers that older versions deleted. Runs
/// before every admission pass, not only on a heartbeat.
pub(crate) fn repair(st: &AppState) -> Result<()> {
    if st.settings().heartbeat_minutes == 0 {
        return Ok(());
    }
    let mut c = st.store.conn();
    queue::repair_orphans(&mut c)?;
    orchestration::review_outbox::repair_orphans(&c)
}

/// Before any supervisor can send, recover only rights that provably have
/// not been consumed. A crash after begin_launch always leaves a hold.
pub(crate) fn recover(st: &AppState) -> Result<()> {
    if st.settings().heartbeat_minutes == 0 {
        return Ok(());
    }
    repair(st)?;
    let resume = st.settings().resume_after_restart;
    let mut after = st.recovery_after.lock().unwrap_or_else(|p| p.into_inner());
    let mut c = st.store.conn();
    let page = queue::entries_page(&c, *after)?;
    for entry in page.entries {
        if !matches!(
            entry.phase,
            Phase::Unsent | Phase::Uncertain | Phase::Running
        ) {
            continue;
        }
        let Some(t) = Store::thread_in(&c, &entry.task.id).optional()? else {
            continue;
        };
        let interrupted = t.cloud
            && matches!(t.status.as_str(), "failed" | "stopped")
            && !t
                .cloud_monitor
                .as_ref()
                .is_some_and(|m| m.state == "failed");
        if t.project_id != entry.task.project
            || !(t.status == "queued" && matches!(entry.phase, Phase::Unsent | Phase::Uncertain)
                || interrupted && matches!(entry.phase, Phase::Uncertain | Phase::Running))
        {
            continue;
        }
        let attempt = entry.attempt();
        let observation = if entry.phase == Phase::Unsent {
            Observation::AbandonedUnsent
        } else {
            // The interruption sweep runs before AppState exists. Save the
            // judgment request before advancing out of the recoverable phase.
            // Codex recovery records its own timeline notice and never
            // prompts the coordinator. Its reservation is still kept here.
            let cutoff = t.codex_recovery_held()
                && (resume || t.cloud_monitor.as_ref().is_some_and(|m| m.recovery.is_some()));
            if !cutoff {
                super::notices::interrupted(&mut c, &attempt)?;
            }
            Observation::Missing
        };
        queue::reconcile(&mut c, &attempt, observation)?;
    }
    *after = page.next;
    Ok(())
}

pub(crate) fn observe(st: &AppState, t: &Thread) -> Result<()> {
    if st.settings().heartbeat_minutes == 0 {
        return Ok(());
    }
    let attempt = st.store.conn().query_row(
        "SELECT revision,attempt FROM optimization_dispatch WHERE project=? AND id=? AND generation=?",
        params![t.project_id,t.id,t.generation],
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
        // A restored Codex monitor is local only. It cannot prove that the
        // remote attempt is running, so keep the uncertain reservation.
        "working"
            if t.codex_recovery_held()
                || t.cloud
                    && t.backend == "codex"
                    && t.cloud_monitor.as_ref().is_some_and(|m| m.passive) => {}
        "working" | "idle" | "cloud_pending" => {
            queue::reconcile(&mut c, &attempt, Observation::Running)?;
        }
        _ => {}
    }
    Ok(())
}
