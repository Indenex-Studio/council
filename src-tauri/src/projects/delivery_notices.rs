//! Git delivery observations for T226's optimization_notice journal.
//!
//! This attachment uses the journal's cursor, page and dispatcher. Configure
//! after notices::configure creates its tables. Stage verified Git results in
//! an IMMEDIATE transaction, with notices::identity for the same worker. No
//! Git, process, timer or network operations belong inside the transaction.
//!
//! In notices::consume, advance every cursor as usual. For STATUS replace
//! worker-status equality with eligible(), keep the current, seat, owner,
//! generation, revision and attempt checks, then call Batch::include instead
//! of handoff::inspect. Exclude STATUS from capture's invalidation and from
//! interrupted's check for existing worker outcomes. Keep real worker outcomes
//! independent of Git observations.
//!
//! Include fresh() in the timeline insert, bind() before commit and append
//! retry() only to the outgoing prompt. Pass the committed Batch through
//! notices::take to both coordinator::wake and flush_notes, including pages
//! with retries but no new timeline item. Only explicit pre-send rejection
//! may call known_unsent in a new transaction. T208 queue recovery remains
//! before the per-project scan, independent of whether any notice is due.

use crate::store::Thread;
use anyhow::{ensure, Result};
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use sha2::{Digest, Sha256};

pub(crate) const STATUS: &str = "unpublished";

pub(crate) fn configure(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS optimization_delivery (
            worker TEXT PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE,
            project TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
            owner TEXT NOT NULL, generation INTEGER NOT NULL,
            revision TEXT NOT NULL, attempt INTEGER NOT NULL,
            seat TEXT NOT NULL, recipient TEXT NOT NULL,
            summary TEXT NOT NULL, snapshot TEXT, seq INTEGER NOT NULL,
            receipt TEXT, offered INTEGER NOT NULL DEFAULT 0
        );",
    )?;
    Ok(())
}

pub(crate) fn eligible(t: &Thread) -> bool {
    t.kind == "worker"
        && !t.cloud
        && t.branch.is_some()
        && matches!(t.status.as_str(), "idle" | "stopped" | "failed" | "usage_limit")
}

/// Append through the same dense (project, owner) sequence as worker events.
/// Superseded entries stay in the page until the ordinary cursor consumes
/// them. Only the latest sequence can contribute a line.
fn enqueue(tx: &Transaction<'_>, worker: &str) -> Result<()> {
    let seq: i64 = tx.query_row(
        "INSERT INTO optimization_cursor(project,owner,high)
         SELECT project,owner,1 FROM optimization_delivery WHERE worker=?1
         ON CONFLICT(project,owner) DO UPDATE SET high=high+1 RETURNING high",
        [worker],
        |r| r.get(0),
    )?;
    tx.execute(
        "UPDATE optimization_delivery SET seq=?2,offered=0 WHERE worker=?1",
        params![worker, seq],
    )?;
    let inserted = tx.execute(
        "INSERT INTO optimization_notice
            (project,owner,seq,worker,generation,status,revision,attempt,seat,recipient)
         SELECT project,owner,seq,worker,generation,?2,revision,attempt,seat,recipient
         FROM optimization_delivery WHERE worker=?1",
        params![worker, STATUS],
    )?;
    ensure!(inserted == 1, "Missing delivery observation");
    Ok(())
}

/// Call only for a successful checked_delivery. None means verified clean.
/// Roll back the transaction on any error. Signal only after commit.
pub(crate) fn observe(
    tx: &Transaction<'_>,
    t: &Thread,
    revision: &str,
    attempt: i64,
    summary: Option<&str>,
    snapshot: Option<&str>,
) -> Result<bool> {
    if !eligible(t) {
        return Ok(false);
    }
    let Some(owner) = t.account_id.as_deref() else { return Ok(false) };
    let seat = tx.query_row(
        "SELECT s.id,s.account_id FROM threads w JOIN projects p ON p.id=w.project_id
         JOIN threads s ON s.project_id=p.id AND s.kind='coordinator'
         WHERE w.id=?1 AND w.project_id=?2 AND w.account_id=?3 AND w.generation=?4
           AND w.branch=?5 AND w.status=?6 AND w.cloud=0 AND w.kind='worker'
           AND w.worktree_path IS ?7 AND w.base IS ?8
           AND s.account_id=p.coordinator_account_id ORDER BY s.rowid DESC LIMIT 1",
        params![t.id, t.project_id, owner, t.generation, t.branch, t.status, t.worktree_path, t.base],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
    ).optional()?;
    let Some((seat, recipient)) = seat else { return Ok(false) };
    let Some(summary) = summary else {
        tx.execute("DELETE FROM optimization_delivery WHERE worker=?1", [&t.id])?;
        return Ok(false);
    };

    // Assignment revision already covers the branch. Keep just the digest of
    // porcelain v2 (HEAD and changed paths). Never persist paths or patches.
    let digest = snapshot.map(|s| format!("{:x}", Sha256::digest(s)));
    let changed = tx.execute(
        "INSERT INTO optimization_delivery AS d
         (worker,project,owner,generation,revision,attempt,seat,recipient,summary,snapshot,seq)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,0)
         ON CONFLICT(worker) DO UPDATE SET
            project=?2,owner=?3,generation=?4,revision=?5,attempt=?6,seat=?7,recipient=?8,
            summary=?9,snapshot=?10,receipt=NULL
         WHERE (d.project,d.owner,d.generation,d.revision,d.attempt,d.seat,d.recipient,d.summary)
            <> (?2,?3,?4,?5,?6,?7,?8,?9) OR d.snapshot<>?10",
        params![
            t.id, t.project_id, owner, t.generation, revision, attempt, seat, recipient, summary, digest,
        ],
    )?;
    if changed == 0 {
        // Losing or regaining optional Git detail alone is not a new finding.
        if let Some(digest) = digest {
            tx.execute(
                "UPDATE optimization_delivery SET snapshot=?2 WHERE worker=?1 AND snapshot IS NULL",
                params![t.id, digest],
            )?;
        }
        // A temporarily ineligible worker may have been skipped when the
        // cursor advanced. Reissue only a never-offered, missing observation.
        if !tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM optimization_delivery d
             WHERE d.worker=?1 AND d.offered=0
               AND (d.receipt IS NULL OR EXISTS (
                   SELECT 1 FROM thread_items WHERE id=d.receipt AND thread_id=d.seat AND kind='note'))
               AND NOT EXISTS (
                SELECT 1 FROM optimization_notice n
                WHERE n.project=d.project AND n.owner=d.owner AND n.seq=d.seq))",
            [&t.id],
            |r| r.get::<_, bool>(0),
        )? {
            return Ok(false);
        }
    }
    enqueue(tx, &t.id)?;
    Ok(true)
}

struct Line {
    worker: String,
    owner: String,
    seq: i64,
    text: String,
    receipt: Option<String>,
}

/// One bounded T226 page. The token is consumed on rejection. Dropping it
/// after success, cancellation or uncertain delivery never schedules a retry.
#[derive(Default)]
pub(crate) struct Batch(Vec<Line>);

impl Batch {
    pub(crate) fn include(
        &mut self,
        tx: &Transaction<'_>,
        c: &Thread,
        t: &Thread,
        seq: u64,
    ) -> Result<()> {
        if !eligible(t) || t.project_id != c.project_id {
            return Ok(());
        }
        let Some(owner) = t.account_id.as_deref() else { return Ok(()) };
        let seq = i64::try_from(seq)?;
        let row = tx.query_row(
            "SELECT d.summary,d.receipt FROM optimization_delivery d
             WHERE d.worker=?1 AND d.owner=?2 AND d.seq=?3 AND d.generation=?4 AND d.offered=0
             AND d.project=?5 AND d.seat=?6 AND d.recipient=?7
             AND (d.receipt IS NULL OR EXISTS(
                SELECT 1 FROM thread_items WHERE id=d.receipt AND thread_id=d.seat AND kind='note'))",
            params![t.id, owner, seq, t.generation, c.project_id, c.id, c.account_id],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)),
        ).optional()?;
        if let Some((summary, receipt)) = row {
            self.0.push(Line {
                worker: t.id.clone(),
                owner: owner.to_owned(),
                seq,
                text: format!("T{} ({}): {summary}", t.number, t.status),
                receipt,
            });
        }
        Ok(())
    }

    /// Append fresh lines to T226's single timeline insert. Previously
    /// recorded lines go only to the prompt, never back into thread_items.
    pub(crate) fn fresh(&self) -> Option<String> {
        self.summary(false)
    }

    pub(crate) fn retry(&self) -> Option<String> {
        self.summary(true).map(|s| format!("[Council] {s}"))
    }

    fn summary(&self, retry: bool) -> Option<String> {
        let lines: Vec<_> = self.0.iter()
            .filter(|line| line.receipt.is_some() == retry)
            .map(|line| line.text.as_str())
            .collect();
        let n = lines.len();
        let noun = if n == 1 { "worker" } else { "workers" };
        (n > 0).then(|| format!(
            "New or changed unpublished work on {n} {noun}.\n{}\nCheck list_workers and review the affected work. Only contact the user if a decision is needed.",
            lines.join("\n")
        ))
    }

    /// Bind T226's new timeline item before committing cursor advancement.
    /// Call even on a retry-only page with no new timeline item.
    pub(crate) fn bind(&self, tx: &Transaction<'_>, item: Option<&str>) -> Result<()> {
        for line in &self.0 {
            let bound = tx.execute(
                "UPDATE optimization_delivery AS d SET receipt=coalesce(receipt,?4),offered=1
                 WHERE worker=?1 AND owner=?2 AND seq=?3 AND offered=0
                   AND EXISTS(SELECT 1 FROM thread_items
                              WHERE id=coalesce(d.receipt,?4) AND thread_id=d.seat AND kind='note')",
                params![line.worker, line.owner, line.seq, item],
            )?;
            ensure!(bound == 1, "Delivery receipt changed");
        }
        Ok(())
    }

    /// Only after a proven failure before channel acceptance. Never retry
    /// a whole combined message, which could repeat independent outcomes.
    /// A new per-owner sequence fences off old attempts and changed work.
    pub(crate) fn known_unsent(self, tx: &Transaction<'_>) -> Result<()> {
        for line in self.0 {
            if tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM optimization_delivery
                 WHERE worker=?1 AND owner=?2 AND seq=?3 AND offered=1 AND receipt IS NOT NULL)",
                params![line.worker, line.owner, line.seq],
                |r| r.get::<_, bool>(0),
            )? {
                enqueue(tx, &line.worker)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{ProjectInput, Store};
    use rusqlite::TransactionBehavior::Immediate;

    fn fixture() -> Result<(Store, Thread, Thread)> {
        let store = Store::in_memory()?;
        let p = store.create_project(&ProjectInput {
            name: "Project".into(),
            short: "p".into(),
            coordinator_account_id: Some("boss".into()),
            ..Default::default()
        })?;
        let c = store.create_thread_kind(
            &p.id, "Seat", "test", "codex", "boss", None, "read_only", "user", "coordinator",
        )?;
        let t = store.create_thread(
            &p.id, "Worker", "test", "codex", "owner", None, "edit_in_worktree", "user",
        )?;
        store.conn().execute("UPDATE threads SET branch='task',status='stopped' WHERE id=?", [&t.id])?;
        let t = store.thread(&t.id)?;
        crate::optimization::notices::configure(&store, true)?;
        configure(&store.conn())?;
        Ok((store, c, t))
    }

    // Mirror consumption of a single row by T226 in these one-worker tests.
    fn consume(tx: &Transaction<'_>, seq: i64) -> Result<()> {
        let updated = tx.execute(
            "UPDATE optimization_cursor SET consumed=?1 WHERE consumed=?1-1 AND high>=?1",
            [seq],
        )?;
        assert_eq!(updated, 1);
        assert_eq!(tx.execute("DELETE FROM optimization_notice WHERE seq=?", [seq])?, 1);
        Ok(())
    }

    #[test]
    fn observation_and_journal_rollback_together() -> Result<()> {
        let (store, _, t) = fixture()?;
        let mut db = store.conn();
        db.execute_batch("CREATE TEMP TRIGGER reject BEFORE INSERT ON optimization_notice
                          BEGIN SELECT RAISE(ABORT,'fixture'); END;")?;
        {
            let tx = db.transaction_with_behavior(Immediate)?;
            assert!(observe(&tx, &t, "rev", 1, Some("dirty"), Some("head")).is_err());
        }
        let counts: i64 = db.query_row(
            "SELECT (SELECT count(*) FROM optimization_delivery) + (SELECT count(*) FROM optimization_cursor)",
            [], |r| r.get(0),
        )?;
        assert_eq!(counts, 0);
        Ok(())
    }

    #[test]
    fn clean_and_new_work_supersede_only_the_matching_line() -> Result<()> {
        let (store, c, t) = fixture()?;
        let mut db = store.conn();
        let tx = db.transaction_with_behavior(Immediate)?;
        let dirty = |head| observe(&tx, &t, "rev", 1, Some("dirty"), head);
        assert!(dirty(None)?);
        assert!(!dirty(Some("head-a"))?);
        assert!(!dirty(None)?);
        assert!(dirty(Some("head-b"))?);
        let mut stale = t.clone();
        stale.worktree_path = Some("another checkout".into());
        assert!(!observe(&tx, &stale, "rev", 1, None, None)?);
        let mut page = Batch::default();
        page.include(&tx, &c, &t, 1)?;
        assert!(page.fresh().is_none());
        page.include(&tx, &c, &t, 2)?;
        assert!(page.fresh().unwrap().contains("1 worker."));
        observe(&tx, &t, "rev", 1, None, None)?;
        assert!(dirty(Some("head-b"))?);
        let pending: i64 = tx.query_row("SELECT count(*) FROM optimization_notice", [], |r| r.get(0))?;
        assert_eq!(pending, 3);
        tx.commit()?;
        Ok(())
    }

    #[test]
    fn skipped_unoffered_observation_can_be_staged_again() -> Result<()> {
        let (store, _, t) = fixture()?;
        let mut db = store.conn();
        let tx = db.transaction_with_behavior(Immediate)?;
        assert!(observe(&tx, &t, "rev", 1, Some("dirty"), None)?);
        consume(&tx, 1)?;
        tx.commit()?;

        let tx = db.transaction_with_behavior(Immediate)?;
        assert!(observe(&tx, &t, "rev", 1, Some("dirty"), None)?);
        assert!(!observe(&tx, &t, "rev", 1, Some("dirty"), None)?);
        consume(&tx, 2)?;
        tx.commit()?;
        Ok(())
    }

    #[test]
    fn proven_rejection_reuses_receipt_and_ambiguous_send_stays_consumed() -> Result<()> {
        let (store, c, t) = fixture()?;
        let mut db = store.conn();
        let tx = db.transaction_with_behavior(Immediate)?;
        assert!(observe(&tx, &t, "rev", 1, Some("dirty"), Some("head"))?);
        let mut first = Batch::default();
        first.include(&tx, &c, &t, 1)?;
        let text = format!("real outcome\n{}", first.fresh().unwrap());
        tx.execute(
            "INSERT INTO thread_items(id,thread_id,kind,label,text,created_at)
             VALUES('receipt',?1,'note','Council',?2,1)",
            params![c.id, text],
        )?;
        consume(&tx, 1)?;
        first.bind(&tx, Some("receipt"))?;
        tx.commit()?;

        let tx = db.transaction_with_behavior(Immediate)?;
        first.known_unsent(&tx)?;
        tx.commit()?;

        let tx = db.transaction_with_behavior(Immediate)?;
        let mut retry = Batch::default();
        retry.include(&tx, &c, &t, 2)?;
        assert!(retry.fresh().is_none());
        let prompt = retry.retry().unwrap();
        assert!(prompt.contains("dirty") && !prompt.contains("real outcome"));
        consume(&tx, 2)?;
        retry.bind(&tx, None)?;
        tx.commit()?;
        drop(retry);

        let tx = db.transaction_with_behavior(Immediate)?;
        assert!(!observe(&tx, &t, "rev", 1, Some("dirty"), Some("head"))?);
        let pending: i64 = tx.query_row("SELECT count(*) FROM optimization_notice", [], |r| r.get(0))?;
        assert_eq!(pending, 0);
        let mut repeated = Batch::default();
        repeated.include(&tx, &c, &t, 2)?;
        assert!(repeated.retry().is_none());
        let recorded: i64 = tx.query_row("SELECT count(*) FROM thread_items", [], |r| r.get(0))?;
        assert_eq!(recorded, 1);
        tx.commit()?;
        Ok(())
    }
}
