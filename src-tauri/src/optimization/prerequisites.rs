//! Council's read-only caller for [queue_explain]. It supplies the facts that
//! `completion::satisfied` checks, all read through one SQLite transaction.
//! It never claims, records or wakes anything.
use super::{
    notices,
    queue_explain::{self, Evidence, Explanation, Receipt, Worker},
    work_queue::Entry,
};
use crate::store::{Store, Thread};
use anyhow::Result;
use rusqlite::{OptionalExtension, Transaction};
use serde_json::{json, Value};

const SCOPE: &str = "Covers prerequisites in the durable queue only. An empty list does not mean this worker is unblocked: other prerequisites, approval, account and capacity are checked at launch.";

/// What a reader may say about one worker. None unless it is still queued.
/// Anything unreadable is reported as unknown, never as an empty list.
pub(crate) fn report(store: &Store, t: &Thread) -> Option<Value> {
    if t.kind != "worker" || t.status != "queued" {
        return None;
    }
    Some(match read(store, &t.project_id, &t.id) {
        Ok(Some(e)) => json!({
            "blockers": e.blockers.iter().map(|b| json!({
                "id": b.id, "path": b.path, "reason": b.to_string(),
            })).collect::<Vec<_>>(),
            "examined": e.examined,
            "truncated": e.truncated,
            "note": SCOPE,
        }),
        Ok(None) => json!({"unknown": "This worker has no waiting entry in the durable queue."}),
        Err(_) => json!({"unknown": "Its prerequisites could not be checked."}),
    })
}

/// Holds the store's connection for the whole call. Everything below must
/// read through `tx`: calling a [Store] method here would deadlock.
fn read(store: &Store, project: &str, id: &str) -> Result<Option<Explanation>> {
    let mut db = store.conn();
    let tx = db.transaction()?;
    let installed: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='optimization_work_queue')",
        [],
        |r| r.get(0),
    )?;
    if !installed {
        return Ok(None);
    }
    // Dropping the transaction rolls it back. There is nothing to commit.
    queue_explain::explain(&tx, project, id, |entry| {
        evidence(&tx, entry).unwrap_or_default()
    })
}

/// An error or a missing, foreign or ownerless thread leaves the facts unknown.
fn evidence(tx: &Transaction<'_>, entry: &Entry) -> Result<Evidence> {
    let Some(t) = Store::thread_in(tx, &entry.task.id).optional()? else {
        return Ok(Evidence::default());
    };
    if t.project_id != entry.task.project || t.kind != "worker" {
        return Ok(Evidence::default());
    }
    let (revision, attempt) = notices::identity(tx, &t)?;
    let Some(owner) = t.account_id else {
        return Ok(Evidence::default());
    };
    // Select by thread alone, so a row saved for another project is seen as a
    // mismatch instead of an absent result.
    let receipt = tx
        .query_row(
            "SELECT project,id,owner,generation,revision,attempt FROM optimization_result WHERE id=?",
            [&t.id],
            |r| {
                Ok(Receipt {
                    project: r.get(0)?,
                    id: r.get(1)?,
                    owner: r.get(2)?,
                    generation: r.get(3)?,
                    revision: r.get(4)?,
                    attempt: r.get(5)?,
                })
            },
        )
        .optional()?;
    Ok(Evidence {
        current_revision: Some(revision),
        worker: Some(Worker {
            done: t.status == "done",
            owner,
            generation: t.generation,
            attempt,
            receipt,
        }),
    })
}
