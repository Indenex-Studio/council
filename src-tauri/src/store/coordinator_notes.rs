//! Notes waiting for a project's coordinator ("thread 4 finished", a follow-up it scheduled).
//! Written before they are offered, and removed only once the coordinator has taken them, so a
//! busy, stopped or failed coordinator, or a Council restart, can't lose them.

use super::{now_ms, Store};
use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS coordinator_notes(
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    text TEXT NOT NULL,
    followup_id TEXT UNIQUE,
    request TEXT,
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS coordinator_notes_project ON coordinator_notes(project_id, seq);
CREATE TABLE IF NOT EXISTS seat_interrupts(
    thread_id TEXT PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE,
    at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS answer_reminders(
    item_id TEXT PRIMARY KEY REFERENCES thread_items(id) ON DELETE CASCADE
);
";

pub(super) fn init(c: &Connection) -> Result<()> {
    c.execute_batch(SCHEMA)?;
    Ok(())
}

/// A stored note. `request` is the waiting request it reports, as JSON.
#[derive(Debug, Clone, PartialEq)]
pub struct CoordinatorNote {
    pub seq: i64,
    pub project_id: String,
    pub text: String,
    pub followup_id: Option<String>,
    pub request: Option<String>,
    pub created_at: i64,
}

/// A plain note, in the caller's transaction.
pub(crate) fn insert_coordinator_note(c: &Connection, project_id: &str, text: &str) -> Result<i64> {
    c.execute("INSERT INTO coordinator_notes(project_id, text, created_at) VALUES (?1, ?2, ?3)", params![project_id, text, now_ms()])?;
    Ok(c.last_insert_rowid())
}

impl Store {
    /// Keep a note until the coordinator takes it. None when the follow-up is already waiting.
    pub fn add_coordinator_note(&self, project_id: &str, text: &str, followup_id: Option<&str>, request: Option<&str>) -> Result<Option<i64>> {
        let c = self.conn();
        let n = c.execute(
            "INSERT OR IGNORE INTO coordinator_notes(project_id, text, followup_id, request, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![project_id, text, followup_id, request, now_ms()],
        )?;
        Ok((n > 0).then(|| c.last_insert_rowid()))
    }

    /// Every waiting note, oldest first.
    pub fn coordinator_notes(&self) -> Result<Vec<CoordinatorNote>> {
        let c = self.conn();
        let mut q = c.prepare("SELECT seq, project_id, text, followup_id, request, created_at FROM coordinator_notes ORDER BY seq")?;
        let v = q.query_map([], |r| Ok(CoordinatorNote {
            seq: r.get(0)?, project_id: r.get(1)?, text: r.get(2)?, followup_id: r.get(3)?, request: r.get(4)?, created_at: r.get(5)?,
        }))?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    }

    /// When the project's oldest waiting note was written.
    pub fn oldest_coordinator_note(&self, project_id: &str) -> Result<Option<i64>> {
        Ok(self.conn().query_row("SELECT MIN(created_at) FROM coordinator_notes WHERE project_id = ?1", [project_id], |r| r.get(0)).optional()?.flatten())
    }

    /// The coordinator took these notes: forget them, and mark their follow-ups fired.
    pub fn deliver_coordinator_notes(&self, seqs: &[i64]) -> Result<()> {
        self.settle_coordinator_notes(seqs, true)
    }

    /// These notes no longer need saying (the request they report was settled).
    pub fn drop_coordinator_notes(&self, seqs: &[i64]) -> Result<()> {
        self.settle_coordinator_notes(seqs, false)
    }

    fn settle_coordinator_notes(&self, seqs: &[i64], fired: bool) -> Result<()> {
        if seqs.is_empty() {
            return Ok(());
        }
        let c = self.conn();
        let tx = c.unchecked_transaction()?;
        let now = now_ms();
        for seq in seqs {
            if fired {
                tx.execute("UPDATE followups SET fired_at = ?1 WHERE fired_at IS NULL AND id = (SELECT followup_id FROM coordinator_notes WHERE seq = ?2)", params![now, seq])?;
            }
            tx.execute("DELETE FROM coordinator_notes WHERE seq = ?1", [seq])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// The user interrupted this seat's turn. Kept until the seat hears of it with their next message.
    pub(crate) fn seat_interrupted(&self, thread: &str) -> Result<()> {
        self.conn().execute("INSERT INTO seat_interrupts(thread_id, at) VALUES (?1, ?2)
            ON CONFLICT(thread_id) DO UPDATE SET at = max(excluded.at, at + 1)", params![thread, now_ms()])?;
        Ok(())
    }

    /// The interrupt this seat hasn't heard of yet.
    pub(crate) fn seat_interrupt(&self, thread: &str) -> Result<Option<i64>> {
        Ok(self.conn().query_row("SELECT at FROM seat_interrupts WHERE thread_id = ?1", [thread], |r| r.get(0)).optional()?)
    }

    /// The seat was told of this interrupt. A later one stays.
    pub(crate) fn seat_told_of_interrupt(&self, thread: &str, at: i64) -> Result<()> {
        self.conn().execute("DELETE FROM seat_interrupts WHERE thread_id = ?1 AND at = ?2", params![thread, at])?;
        Ok(())
    }

    /// What the user wrote to this seat since it last said anything, oldest first. Each message is given out
    /// once, so its seat is reminded of it once.
    pub(crate) fn take_unanswered(&self, thread: &str) -> Result<Vec<String>> {
        let c = self.conn();
        let tx = c.unchecked_transaction()?;
        let found = {
            let mut q = tx.prepare("SELECT id, text FROM thread_items WHERE thread_id = ?1 AND kind = 'user' AND status = 'sent'
                AND rowid > (SELECT coalesce(max(rowid), 0) FROM thread_items WHERE thread_id = ?1 AND kind = 'assistant')
                AND id NOT IN (SELECT item_id FROM answer_reminders) ORDER BY rowid")?;
            let rows = q.query_map([thread], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        for (id, _) in &found {
            tx.execute("INSERT INTO answer_reminders(item_id) VALUES (?1)", [id])?;
        }
        tx.commit()?;
        Ok(found.into_iter().map(|(_, text)| text).collect())
    }

    /// Is this follow-up still waiting to be delivered (not fired, not cancelled)?
    pub fn followup_pending(&self, id: &str) -> Result<bool> {
        Ok(self.conn().query_row("SELECT EXISTS(SELECT 1 FROM followups WHERE id = ?1 AND fired_at IS NULL)", [id], |r| r.get(0))?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_are_kept_until_delivered_and_fire_their_followup_then() {
        let s = Store::in_memory().unwrap();
        let p = s.create_project(&crate::store::ProjectInput { name: "P".into(), short: "p".into(), ..Default::default() }).unwrap();
        let f = s.add_followup(&p.id, 0, "check CI").unwrap();
        let a = s.add_coordinator_note(&p.id, "plain", None, None).unwrap().unwrap();
        let b = s.add_coordinator_note(&p.id, "due", Some(&f.id), None).unwrap().unwrap();
        assert_eq!(s.add_coordinator_note(&p.id, "due", Some(&f.id), None).unwrap(), None, "a follow-up waits once");
        assert!(s.followup_pending(&f.id).unwrap(), "queued is not fired");
        assert_eq!(s.pending_followups(Some(&p.id)).unwrap().len(), 1);
        assert_eq!(s.coordinator_notes().unwrap().iter().map(|n| n.seq).collect::<Vec<_>>(), [a, b]);
        assert!(s.oldest_coordinator_note(&p.id).unwrap().is_some());
        s.drop_coordinator_notes(&[a]).unwrap();
        assert!(s.followup_pending(&f.id).unwrap());
        s.deliver_coordinator_notes(&[b]).unwrap();
        assert!(!s.followup_pending(&f.id).unwrap(), "fired on delivery");
        assert!(s.coordinator_notes().unwrap().is_empty());
        assert_eq!(s.oldest_coordinator_note(&p.id).unwrap(), None);
    }
}
