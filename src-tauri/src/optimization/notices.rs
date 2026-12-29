//! Transactional worker observations. The supervisor's channel is only a
//! latency optimization. A lost wake leaves a bounded page to consume later.
use super::{admission, handoff as h};
use crate::{
    chats::Sink,
    projects::{delivery_notices as delivery, worker},
    state::AppState,
    store::{Store, Thread},
};
use anyhow::{ensure, Result};
use rusqlite::{params, OptionalExtension, Transaction, TransactionBehavior};
use std::sync::{atomic::Ordering, Arc};

pub(crate) fn configure(store: &Store, enabled: bool) -> Result<()> {
    if enabled {
        admission::init(store)?;
        let mut db = store.conn();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS optimization_cursor (
                project TEXT REFERENCES projects(id) ON DELETE CASCADE,
                owner TEXT, high INTEGER NOT NULL, consumed INTEGER NOT NULL DEFAULT 0, wake_through INTEGER,
                PRIMARY KEY(project,owner));
             CREATE TABLE IF NOT EXISTS optimization_notice (
                project TEXT REFERENCES projects(id) ON DELETE CASCADE,
                owner TEXT, seq INTEGER, worker TEXT, generation INTEGER,
                turn TEXT, status TEXT, revision TEXT, attempt INTEGER,
                seat TEXT, recipient TEXT, current INTEGER NOT NULL DEFAULT 1,
                PRIMARY KEY(project,owner,seq));
             CREATE INDEX IF NOT EXISTS optimization_current ON optimization_notice(worker) WHERE current=1;",
        )?;
        if !tx.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('optimization_cursor') WHERE name='wake_through')",[],|r|r.get::<_,bool>(0))? {
            tx.execute_batch("ALTER TABLE optimization_cursor ADD COLUMN wake_through INTEGER;
                UPDATE optimization_cursor SET wake_through=high WHERE high>consumed;")?;
        }
        tx.execute_batch("CREATE INDEX IF NOT EXISTS optimization_pending ON optimization_cursor(project) WHERE wake_through IS NOT NULL")?;
        delivery::configure(&tx)?;
        // T220 allocates high and inserts the observation together. This
        // host also needs a durable wake for delivery-only and retry pages.
        tx.execute_batch(
            "CREATE TRIGGER IF NOT EXISTS optimization_delivery_wake
             AFTER INSERT ON optimization_notice WHEN NEW.status='unpublished'
             BEGIN
               UPDATE optimization_cursor SET wake_through=NEW.seq
               WHERE project=NEW.project AND owner=NEW.owner AND high=NEW.seq;
               SELECT CASE WHEN changes()!=1 THEN RAISE(ABORT,'Delivery cursor changed') END;
             END;",
        )?;
        tx.commit()?;
    }
    store.handoffs.store(enabled, Ordering::Release);
    Ok(())
}

pub(crate) fn enabled(st: &AppState) -> bool {
    st.settings().heartbeat_minutes > 0 && st.store.handoffs.load(Ordering::Acquire)
}

pub(crate) fn pending(st: &AppState, project: &str) -> bool {
    enabled(st)
        && st
            .store
            .conn()
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM optimization_cursor WHERE project=? AND wake_through IS NOT NULL)",
                [project],
                |r| r.get(0),
            )
            .unwrap_or(false)
}

pub(crate) fn startup(st: &Arc<AppState>) -> Result<()> {
    if !enabled(st) {
        return Ok(());
    }
    let projects = st
        .store
        .conn()
        .prepare("SELECT DISTINCT project FROM optimization_cursor WHERE wake_through IS NOT NULL LIMIT ?")?
        .query_map([h::PAGE_SIZE], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for project in projects {
        schedule(st, &project);
    }
    Ok(())
}

pub(crate) fn identity(tx: &rusqlite::Connection, t: &Thread) -> Result<(String, i64)> {
    let facts: Option<String> = tx
        .query_row(
            "SELECT body FROM orchestration_tasks WHERE id=?",
            [&t.id],
            |r| r.get(0),
        )
        .optional()?;
    let revision = admission::revision(t, &serde_json::from_str(facts.as_deref().unwrap_or("{}"))?);
    let attempt = tx
        .query_row(
            "SELECT attempt FROM optimization_dispatch WHERE project=?1 AND id=?2 AND revision=?4
         AND (generation=?3 OR (?5='queued' AND generation=?3+1))",
            params![t.project_id, t.id, t.generation, revision, t.status],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(0);
    Ok((revision, attempt))
}

/// The Git reads are complete. Recheck the same assignment while holding
/// the writer lock. The caller wakes the seat after the project scan.
pub(crate) fn record_delivery(
    st: &AppState,
    t: &Thread,
    summary: Option<&str>,
    snapshot: Option<&str>,
) -> Result<bool> {
    if !enabled(st) || !delivery::eligible(t) {
        return Ok(false);
    }
    let mut db = st.store.conn();
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if Store::thread_in(&tx, &t.id).optional()?.as_ref() != Some(t) {
        return Ok(false);
    }
    let (revision, attempt) = identity(&tx, t)?;
    let changed = delivery::observe(&tx, t, &revision, attempt, summary, snapshot)?;
    tx.commit()?;
    Ok(changed)
}

pub(super) fn invalidate_outcome(tx: &Transaction<'_>, worker: &str) -> Result<()> {
    tx.execute(
        "UPDATE optimization_notice SET current=0 WHERE worker=? AND current=1 AND status<>?",
        params![worker, delivery::STATUS],
    )?;
    Ok(())
}

/// Runs inside the generation-checked source write. Plain idle (including
/// startup, an interruption or a passive cloud restore) is never a result.
pub(crate) fn capture(tx: &Transaction<'_>, t: &Thread, turn: Option<&str>) -> Result<()> {
    // A local CLI may exit normally just after its final turn. Keep that
    // evidence until the same worker starts again or the owner closes it.
    if !t.cloud && t.status == "stopped" {
        return Ok(());
    }
    invalidate_outcome(tx, &t.id)?;

    if !(matches!(t.status.as_str(), "failed" | "usage_limit")
        || t.status == "idle" && turn.is_some())
    {
        return Ok(());
    }
    // A lead that only waits, or a worker that a lead looks after, has no news for the coordinator.
    if t.status == "idle" && (crate::projects::leads::turn_ended(tx, t)? || crate::projects::leads::quiet(tx, &t.id)?) {
        return Ok(());
    }
    append(tx, t, turn)
}

pub(super) fn interrupted(
    db: &mut rusqlite::Connection,
    a: &super::work_queue::Attempt,
) -> Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let t = Store::thread_in(&tx, &a.id)?;
    if t.project_id == a.project
        && matches!(t.status.as_str(), "queued" | "stopped" | "failed")
        && identity(&tx, &t)? == (a.input_revision.clone(), a.generation)
        && !tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM optimization_notice WHERE worker=? AND current=1 AND status<>?)",
            params![a.id, delivery::STATUS],
            |r| r.get::<_, bool>(0),
        )?
    {
        append(&tx, &t, None)?;
    }
    tx.commit()?;
    Ok(())
}

/// Whether this worker was started to review another one.
fn reviews_a_worker(tx: &rusqlite::Connection, id: &str) -> Result<bool> {
    let body: Option<String> = tx
        .query_row("SELECT body FROM orchestration_tasks WHERE id=?", [id], |r| r.get(0))
        .optional()?;
    // Unreadable facts name no review. They must not hold back every later notice.
    let body: serde_json::Value = body.and_then(|b| serde_json::from_str(&b).ok()).unwrap_or_default();
    Ok(body["review_of"].is_string())
}

fn observation<'a>(
    t: &'a Thread,
    seq: u64,
    revision: &'a str,
    attempt: i64,
    turn: Option<&'a str>,
    status: &'a str,
) -> (h::Task<'a>, h::Event<'a>) {
    let owner = t.account_id.as_deref().unwrap_or_default();
    let key = h::Key {
        scope: h::Scope {
            project_id: &t.project_id,
            owner_id: owner,
        },
        task_id: &t.id,
        attempt_generation: attempt,
        input_revision: revision,
        sha: None,
        worker: Some(h::Worker {
            thread_id: &t.id,
            account_id: owner,
            generation: t.generation,
            turn_id: turn,
            branch: None,
        }),
    };
    let task = h::Task {
        key,
        version: seq,
        work: h::Work::Pending { next_action: None },
        status,
        cloud: t.cloud,
        profile: &t.profile,
        available: !matches!(status, "queued" | "stopped"),
        verified_completion: None,
        latest_review: None,
    };
    let signal = if status == "idle" {
        h::Signal::TurnDone {
            ok: true,
            interrupting: false,
        }
    } else {
        h::Signal::Status(status)
    };
    (
        task,
        h::Event {
            sequence: seq,
            key,
            signal,
        },
    )
}

pub(super) fn append(tx: &Transaction<'_>, t: &Thread, turn: Option<&str>) -> Result<()> {
    let Some(owner) = t.account_id.as_deref() else {
        return Ok(());
    };
    let Some((seat, recipient)) = tx
        .query_row(
            "SELECT s.id,s.account_id FROM threads s JOIN projects p ON p.id=s.project_id
         WHERE s.project_id=? AND s.kind='coordinator' AND p.coordinator_account_id=s.account_id
         ORDER BY s.rowid DESC LIMIT 1",
            [&t.project_id],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()?
    else {
        return Ok(());
    };
    let (revision, attempt) = identity(tx, t)?;
    tx.execute(
        "INSERT OR IGNORE INTO optimization_cursor(project,owner,high) VALUES(?,?,0)",
        params![t.project_id, owner],
    )?;
    let (through, wake_through): (u64, Option<u64>) = tx.query_row(
        "SELECT high,wake_through FROM optimization_cursor WHERE project=? AND owner=?",
        params![t.project_id, owner],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let high = through + 1;
    let (task, event) = observation(t, high, &revision, attempt, turn, &t.status);
    let cursor = h::Cursor {
        scope: task.key.scope,
        through,
        wake_through,
    };
    let page = h::catch_up(cursor, high, &[event], |_| Ok(Some(task)))
        .map_err(|e| anyhow::anyhow!("Invalid worker observation journal: {e:?}"))?;
    ensure!(
        page.proposals.len() == 1 && page.cursor.wake_through == Some(high),
        "Missing worker proposal"
    );
    ensure!(
        tx.execute(
            "UPDATE optimization_cursor SET high=?3,wake_through=?4
        WHERE project=?1 AND owner=?2 AND high=?5 AND wake_through IS ?6",
            params![
                t.project_id,
                owner,
                page.cursor.through,
                page.cursor.wake_through,
                through,
                wake_through
            ]
        )? == 1,
        "Worker cursor changed"
    );
    tx.execute(
        "INSERT INTO optimization_notice(project,owner,seq,worker,generation,turn,status,revision,attempt,seat,recipient)
         VALUES(?,?,?,?,?,?,?,?,?,?,?)",
        params![t.project_id,owner,high,t.id,t.generation,turn,t.status,revision,attempt,seat,recipient],
    )?;
    Ok(())
}

/// A one-use receipt for the current attempt. Dropping it after acceptance
/// or an ambiguous send leaves the observations consumed.
pub(crate) struct Dispatch {
    pub(crate) prompt: String,
    item: Option<String>,
    delivery: delivery::Batch,
}

impl Dispatch {
    pub(crate) fn known_unsent(self, st: &AppState) -> Result<()> {
        let mut db = st.store.conn();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        self.delivery.known_unsent(&tx)?;
        tx.commit()?;
        Ok(())
    }
}

/// Consume and persist one coalesced timeline item in the same transaction.
/// There is no gap between cursor advancement and durable consumption. An
/// ambiguous later channel send must not generate another coordinator turn.
fn consume(st: &AppState, c: &Thread) -> Result<Option<Dispatch>> {
    let mut db = st.store.conn();
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let valid: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM threads t JOIN projects p ON p.id=t.project_id
        WHERE t.id=? AND t.project_id=? AND t.generation=? AND t.account_id=? AND t.kind='coordinator'
        AND p.coordinator_account_id=t.account_id AND t.status IN ('idle','stopped'))",
        params![c.id,c.project_id,c.generation,c.account_id], |r| r.get(0),
    )?;
    if !valid {
        return Ok(None);
    }
    let mut notes = vec![];
    let mut delivery = delivery::Batch::default();
    let mut stmt = tx.prepare(
        "SELECT n.owner,seq,worker,generation,turn,status,revision,attempt,seat,recipient,current,
                c.consumed,c.high,c.wake_through
         FROM optimization_notice n JOIN optimization_cursor c USING(project,owner)
         WHERE n.project=? ORDER BY n.rowid LIMIT ?",
    )?;
    let mut rows = stmt.query(params![c.project_id, h::PAGE_SIZE])?;
    // Different owners may interleave in a single project batch. Track each
    // dense journal separately and acknowledge only after saving the note.
    struct Progress {
        old: u64,
        high: u64,
        through: u64,
        wake: Option<u64>,
    }
    let mut cursors = std::collections::HashMap::new();
    while let Some(row) = rows.next()? {
        let owner: String = row.get(0)?;
        let seq: u64 = row.get(1)?;
        let id: String = row.get(2)?;
        let generation: i64 = row.get(3)?;
        let turn: Option<String> = row.get(4)?;
        let status: String = row.get(5)?;
        let revision: String = row.get(6)?;
        let attempt: i64 = row.get(7)?;
        let old = row.get(11)?;
        let progress = cursors.entry(owner.clone()).or_insert(Progress {
            old,
            high: row.get(12)?,
            through: old,
            wake: row.get(13)?,
        });
        ensure!(
            seq == progress.through + 1 && seq <= progress.high,
            "Worker journal gap"
        );
        progress.through = seq;
        let thread = Store::thread_in(&tx, &id).optional()?;
        let current = if let Some(t) = thread.as_ref() {
            row.get::<_, bool>(10)?
                && row.get::<_, String>(8)? == c.id
                && row.get::<_, Option<String>>(9)? == c.account_id
                && t.generation == generation
                && (if status == delivery::STATUS {
                    delivery::eligible(t)
                } else {
                    t.status == status || (!t.cloud && t.status == "stopped" && status == "idle")
                })
                && t.project_id == c.project_id
                && t.account_id.as_deref() == Some(&owner)
                && t.kind == "worker"
                && !t.codex_history_only()
                && identity(&tx, t)? == (revision.clone(), attempt)
        } else {
            false
        };
        let Some(t) = thread.as_ref().filter(|_| current) else {
            continue;
        };
        if status == delivery::STATUS {
            delivery.include(&tx, c, t, seq)?;
            continue;
        }
        let (task, event) = observation(t, seq, &revision, attempt, turn.as_deref(), &status);
        let Some(proposal) = h::inspect(task, event.key, event.signal) else {
            continue;
        };
        ensure!(
            proposal.expected_version == seq,
            "Worker observation changed"
        );
        let codex_cloud = t.cloud && t.backend == "codex";
        let action = match proposal.transition {
            // `handoff` calls each cloud read-only worker blocked, whatever it did. Council records
            // the verdict only of one that reviews a worker (`projects::autopilot`).
            h::Transition::Blocked(h::Block::CloudReadOnly) => match status.as_str() {
                "idle" | "done" if reviews_a_worker(&tx, &t.id)? => {
                    "finished its review turn. Council records the verdict on the reviewed worker"
                }
                "idle" | "done" => "finished a turn. Check its result with read_worker",
                // The task may still run: this can be only the end of its local monitor.
                "failed" | "usage_limit" if codex_cloud => {
                    "reported a Codex cloud error. Current remote status unknown. Check it with read_worker"
                }
                "failed" | "usage_limit" => "stopped before it finished. Check it with read_worker",
                _ => continue,
            },
            h::Transition::TurnFinished if codex_cloud => "reported a completed Codex turn. Check its result with read_worker",
            h::Transition::Failed if codex_cloud => "reported a Codex cloud error. Council can't see whether the task still runs. Check what it pushed with read_worker",
            h::Transition::CheckOutput => "needs output verification. Check the branch and review before marking it done again",
            h::Transition::TurnFinished => "finished a turn. Check its result with read_worker",
            h::Transition::Failed => {
                "failed. Check delivery and partial work before deciding what to do"
            }
            h::Transition::Blocked(h::Block::Unavailable) => {
                "has uncertain delivery. Verify it with the owner before any retry"
            }
            h::Transition::Blocked(_) => {
                "is blocked. Check its status and leave owner holds in place"
            }
            _ => anyhow::bail!("Unexpected status proposal"),
        };
        notes.push(format!("Thread {} {action}.", t.number));
    }
    drop(rows);
    drop(stmt);
    notes.extend(delivery.fresh());
    let mut prompt = String::new();
    let item = if notes.is_empty() {
        None
    } else {
        let id = uuid::Uuid::new_v4().to_string();
        prompt = format!("[Council] {}", notes.join("\n"));
        tx.execute(
            "INSERT INTO thread_items(id,thread_id,kind,label,text,created_at) VALUES(?,?,'note','Council',?,?)",
            params![id,c.id,prompt,crate::store::now_ms()],
        )?;
        Some(id)
    };
    delivery.bind(&tx, item.as_deref())?;
    // A rollback leaves the journal and its exact pending wake intact.
    for (owner, p) in cursors {
        let scope = h::Scope {
            project_id: &c.project_id,
            owner_id: &owner,
        };
        let cursor = h::Cursor {
            scope,
            through: p.high,
            wake_through: p.wake,
        };
        advance(&tx, cursor, p.old, p.through)?;
        tx.execute(
            "DELETE FROM optimization_notice WHERE project=? AND owner=? AND seq<=?",
            params![c.project_id, owner, p.through],
        )?;
    }
    tx.commit()?;
    if let Some(retry) = delivery.retry() {
        if !prompt.is_empty() {
            prompt.push('\n');
        }
        prompt.push_str(&retry);
    }
    Ok((!prompt.is_empty()).then_some(Dispatch { prompt, item, delivery }))
}

// Compare the original wake and both watermarks. A partial page retains
// the same wake. Superseded observations are durably consumed as no-ops.
pub(super) fn advance(
    tx: &Transaction<'_>,
    mut cursor: h::Cursor<'_>,
    old: u64,
    covered: u64,
) -> Result<()> {
    let saved = cursor.wake_through;
    ensure!(
        old < covered && covered <= cursor.through,
        "Invalid observation page"
    );
    if let Some(wake) = cursor.pending() {
        if covered >= wake.through {
            ensure!(cursor.acknowledge(wake), "Worker wake changed");
        }
    }
    ensure!(
        tx.execute(
            "UPDATE optimization_cursor SET consumed=?3,wake_through=?4
         WHERE project=?1 AND owner=?2 AND consumed=?5 AND high=?6 AND wake_through IS ?7",
            params![
                cursor.scope.project_id,
                cursor.scope.owner_id,
                covered,
                cursor.wake_through,
                old,
                cursor.through,
                saved
            ]
        )? == 1,
        "Stale worker acknowledgment"
    );
    Ok(())
}

pub(crate) fn take(st: &AppState, sink: &Sink, c: &Thread) -> Option<Dispatch> {
    if !pending(st, &c.project_id) {
        return None;
    }
    let owner = c.account_id.as_deref()?;
    let account = st.store.account(owner).ok()?;
    if account.kind.as_str() != c.backend {
        return None;
    }
    crate::orchestration::launch(
        &st.store,
        &st.settings(),
        &account,
        Some(&c.project_id),
        Some(&c.id),
        c.model.as_deref(),
        None,
    )
    .ok()?;
    if crate::chats::limits(st)
        .iter()
        .any(|l| l.account_id == owner && l.limited)
        || crate::orchestration::has_exhausted_window(&st.store, owner).ok()?
    {
        return None;
    }
    st.store
        .check_seat(
            &c.project_id,
            "coordinator",
            &c.id,
            owner,
            c.generation,
            false,
        )
        .ok()?;
    let page = consume(st, c).ok()??;
    if let Some(item) = page.item.as_deref().and_then(|id| st.store.item(id).ok()) {
        worker::emit_item(sink, &item);
    }
    Some(page)
}

/// Delay only the chat notification, never queue admission. At most one
/// outstanding timer per project. A busy seat drains on idle or heartbeat.
pub(crate) fn schedule(st: &Arc<AppState>, project: &str) {
    if !st
        .notice_timers
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(project.into())
    {
        return;
    }
    let st = Arc::clone(st);
    let project = project.to_string();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(75)).await;
        st.notice_timers
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&project);
        if !enabled(&st) {
            return;
        }
        if let Ok(Some(c)) = st.store.seat_thread(&project, "coordinator") {
            crate::projects::coordinator::wake(&st, &st.sink(), &c).await;
        }
    });
}
