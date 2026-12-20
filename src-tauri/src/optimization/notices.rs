//! Transactional worker observations. The supervisor's channel is only a
//! latency optimization. A lost wake leaves a bounded page to consume later.
use super::{admission, handoff as h};
use crate::{
    chats::Sink,
    projects::worker,
    state::AppState,
    store::{Store, Thread},
};
use anyhow::{ensure, Result};
use rusqlite::{params, OptionalExtension, Transaction, TransactionBehavior};
use std::sync::{atomic::Ordering, Arc};

pub(crate) fn configure(store: &Store, enabled: bool) -> Result<()> {
    if enabled {
        admission::init(store)?;
        store.conn().execute_batch(
            "CREATE TABLE IF NOT EXISTS optimization_cursor (
                project TEXT REFERENCES projects(id) ON DELETE CASCADE,
                owner TEXT, high INTEGER NOT NULL, consumed INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY(project,owner));
             CREATE TABLE IF NOT EXISTS optimization_notice (
                project TEXT REFERENCES projects(id) ON DELETE CASCADE,
                owner TEXT, seq INTEGER, worker TEXT, generation INTEGER,
                turn TEXT, status TEXT, revision TEXT, attempt INTEGER,
                seat TEXT, recipient TEXT, current INTEGER NOT NULL DEFAULT 1,
                PRIMARY KEY(project,owner,seq));
             CREATE INDEX IF NOT EXISTS optimization_current ON optimization_notice(worker) WHERE current=1;",
        )?;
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
                "SELECT EXISTS(SELECT 1 FROM optimization_notice WHERE project=?)",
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
        .prepare("SELECT DISTINCT project FROM optimization_notice LIMIT ?")?
        .query_map([h::PAGE_SIZE], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for project in projects {
        schedule(st, &project);
    }
    Ok(())
}

fn identity(tx: &Transaction<'_>, t: &Thread) -> Result<(String, i64)> {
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

/// Runs inside the generation-checked source write. Plain idle (including
/// startup, an interruption or a passive cloud restore) is never a result.
pub(crate) fn capture(tx: &Transaction<'_>, t: &Thread, turn: Option<&str>) -> Result<()> {
    // A local CLI may exit normally just after its final turn. Keep that
    // evidence until the same worker starts again or the owner closes it.
    if !t.cloud && t.status == "stopped" {
        return Ok(());
    }
    tx.execute(
        "UPDATE optimization_notice SET current=0 WHERE worker=? AND current=1",
        [&t.id],
    )?;
    if t.status == "done" {
        // T208's explicit owner action closes the worker. It is not a
        // review, a claim about an output SHA or a request for another turn.
        let (revision, _) = identity(tx, t)?;
        return admission::complete(tx, t, &revision);
    }
    if !(matches!(t.status.as_str(), "failed" | "usage_limit")
        || t.status == "idle" && turn.is_some())
    {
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
            "SELECT EXISTS(SELECT 1 FROM optimization_notice WHERE worker=? AND current=1)",
            [&a.id],
            |r| r.get::<_, bool>(0),
        )?
    {
        append(&tx, &t, None)?;
    }
    tx.commit()?;
    Ok(())
}

fn append(tx: &Transaction<'_>, t: &Thread, turn: Option<&str>) -> Result<()> {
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
    let high: i64 = tx.query_row(
        "INSERT INTO optimization_cursor(project,owner,high) VALUES(?,?,1)
         ON CONFLICT(project,owner) DO UPDATE SET high=high+1 RETURNING high",
        params![t.project_id, owner],
        |r| r.get(0),
    )?;
    tx.execute(
        "INSERT INTO optimization_notice(project,owner,seq,worker,generation,turn,status,revision,attempt,seat,recipient)
         VALUES(?,?,?,?,?,?,?,?,?,?,?)",
        params![t.project_id,owner,high,t.id,t.generation,turn,t.status,revision,attempt,seat,recipient],
    )?;
    Ok(())
}

/// Consume and persist one coalesced timeline item in the same transaction.
/// There is no gap between cursor advancement and durable consumption. An
/// ambiguous later channel send must not generate another coordinator turn.
fn consume(st: &AppState, c: &Thread) -> Result<Option<String>> {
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
    let mut stmt = tx.prepare(
        "SELECT n.owner,seq,worker,generation,turn,status,revision,attempt,seat,recipient,current,
                c.consumed,c.high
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
            wake: None,
        });
        let thread = Store::thread_in(&tx, &id).optional()?;
        let current = if let Some(t) = thread.as_ref() {
            row.get::<_, bool>(10)?
                && row.get::<_, String>(8)? == c.id
                && row.get::<_, Option<String>>(9)? == c.account_id
                && t.generation == generation
                && (t.status == status || (!t.cloud && t.status == "stopped" && status == "idle"))
                && t.project_id == c.project_id
                && t.account_id.as_deref() == Some(&owner)
                && t.kind == "worker"
                && identity(&tx, t)? == (revision, attempt)
        } else {
            false
        };
        let scope = h::Scope {
            project_id: &c.project_id,
            owner_id: &owner,
        };
        let key = h::Key {
            scope,
            task_id: &id,
            sha: None,
            worker: Some(h::Worker {
                thread_id: &id,
                account_id: &owner,
                generation,
                turn_id: turn.as_deref(),
                // No output claim. The host input digest binds the branch.
                branch: None,
            }),
        };
        let task = thread.as_ref().filter(|_| current).map(|t| h::Task {
            key,
            version: seq,
            work: h::Work::Pending { next_action: None },
            status: &status,
            cloud: t.cloud,
            profile: &t.profile,
            available: !matches!(status.as_str(), "queued" | "stopped"),
            latest_review: None,
        });
        let signal = if status == "idle" {
            h::Signal::TurnDone {
                ok: true,
                interrupting: false,
            }
        } else {
            h::Signal::Status(&status)
        };
        let cursor = h::Cursor {
            scope,
            through: progress.through,
            wake_through: progress.wake,
        };
        let event = h::Event {
            sequence: seq,
            key,
            signal,
        };
        let page = h::catch_up(cursor, progress.high, &[event], |_| Ok(task))
            .map_err(|e| anyhow::anyhow!("Invalid worker observation journal: {e:?}"))?;
        progress.through = page.cursor.through;
        progress.wake = page.cursor.wake_through;
        let Some((_, proposal)) = page.proposals.first() else {
            continue;
        };
        let Some(t) = thread.as_ref() else { continue };
        ensure!(
            proposal.expected_version == seq,
            "Worker observation changed"
        );
        let action = match proposal.transition {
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
    let item = if notes.is_empty() {
        None
    } else {
        let id = uuid::Uuid::new_v4().to_string();
        let text = format!("[Council] {}", notes.join("\n"));
        tx.execute(
            "INSERT INTO thread_items(id,thread_id,kind,label,text,created_at) VALUES(?,?,'note','Council',?,?)",
            params![id,c.id,text,crate::store::now_ms()],
        )?;
        Some(id)
    };
    // No cursor can commit ahead of consumption. On rollback the journal
    // itself retains every unacknowledged wake, including across restart.
    for (owner, p) in cursors {
        let mut cursor = h::Cursor {
            scope: h::Scope {
                project_id: &c.project_id,
                owner_id: &owner,
            },
            through: p.through,
            wake_through: p.wake,
        };
        if let Some(wake) = cursor.pending() {
            ensure!(
                item.is_some() && cursor.acknowledge(wake),
                "Worker wake changed"
            );
        }
        ensure!(tx.execute(
            "UPDATE optimization_cursor SET consumed=?3 WHERE project=?1 AND owner=?2 AND consumed=?4 AND high=?5",
            params![c.project_id,owner,cursor.through,p.old,p.high],
        )? == 1, "Worker observation gap");
        tx.execute(
            "DELETE FROM optimization_notice WHERE project=? AND owner=? AND seq<=?",
            params![c.project_id, owner, cursor.through],
        )?;
    }
    tx.commit()?;
    Ok(item)
}

pub(crate) fn take(st: &AppState, sink: &Sink, c: &Thread) -> Option<String> {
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
    let id = consume(st, c).ok()??;
    let item = st.store.item(&id).ok()?;
    worker::emit_item(sink, &item);
    Some(item.text)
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
