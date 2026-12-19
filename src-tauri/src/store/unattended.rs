//! A single owner window across the app. Wall-clock milliseconds, half-open [start,end).
use super::Store;
use anyhow::{bail, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;

#[derive(Serialize, Debug)]
pub struct Window {
    pub id: String,
    pub starts: i64,
    pub ends: i64,
    pub cancelled: Option<i64>,
    pub report: Option<String>,
}

pub(super) fn active(c: &Connection, now: i64) -> Result<Option<String>> {
    Ok(c.query_row("SELECT id FROM unattended WHERE cancelled IS NULL AND report IS NULL AND starts<=?1 AND ends>?1", [now], |r| r.get(0)).optional()?)
}

impl Store {
    pub fn unattended_at(&self, now: i64) -> Result<Option<String>> {
        active(&self.conn(), now)
    }

    pub fn latest_window(&self) -> Result<Option<Window>> {
        Ok(self.conn().query_row("SELECT id,starts,ends,cancelled,report FROM unattended ORDER BY rowid DESC LIMIT 1", [], |r| Ok(Window {
            id:r.get(0)?, starts:r.get(1)?, ends:r.get(2)?, cancelled:r.get(3)?, report:r.get(4)?
        })).optional()?)
    }

    pub fn schedule_window(&self, starts: i64, ends: i64, now: i64) -> Result<()> {
        if starts < now || ends <= starts || ends > 8_640_000_000_000_000 {
            bail!("Choose a future end after the start");
        }
        if self.conn().execute(
            "INSERT OR IGNORE INTO unattended(id,starts,ends) VALUES (?1,?2,?3)",
            params![uuid::Uuid::new_v4().to_string(), starts, ends],
        )? == 0
        {
            bail!("A window is already scheduled");
        }
        Ok(())
    }

    pub fn cancel_window(&self, id: &str, now: i64) -> Result<()> {
        if self.conn().execute("UPDATE unattended SET cancelled=?2 WHERE id=?1 AND cancelled IS NULL AND report IS NULL AND ends>?2", params![id,now])? == 0 {
            bail!("This window has already ended");
        }
        Ok(())
    }

    /// Idempotent across heartbeat ticks, supervisor events and restarts.
    pub fn record_finding(
        &self,
        now: i64,
        thread: &str,
        reason: &str,
        detail: &str,
    ) -> Result<bool> {
        Ok(self.conn().execute("INSERT OR IGNORE INTO unattended_findings
            SELECT id,?2,?3,?4 FROM unattended WHERE starts<=?1 AND ends>?1 AND cancelled IS NULL AND report IS NULL",
            params![now,thread,reason,detail])? == 1)
    }

    /// Store the report and claim its single notification in the same transaction.
    pub fn finish_window(&self, now: i64) -> Result<bool> {
        let c = self.conn();
        let tx = c.unchecked_transaction()?;
        let due:Option<(String,i64,i64)>=tx.query_row("SELECT id,starts,ends FROM unattended WHERE cancelled IS NULL AND report IS NULL AND ends<=?1",[now],|r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
        let Some((id, start, end)) = due else {
            return Ok(false);
        };
        let mut lines = vec![];
        for sql in [
            "SELECT p.name || ' #' || t.number || '  ' || t.title || ' — ' || t.status FROM threads t JOIN projects p ON p.id=t.project_id WHERE t.kind='worker' AND (t.updated_at>=?2 AND t.updated_at<?3 OR EXISTS(SELECT 1 FROM thread_items i WHERE i.thread_id=t.id AND i.created_at>=?2 AND i.created_at<?3) OR t.id IN (SELECT thread_id FROM unattended_findings WHERE window_id=?1)) ORDER BY p.name,t.number",
            "SELECT p.name || ' · ' || d.asked_by || ' — ' || d.question FROM decisions d JOIN projects p ON p.id=d.project_id WHERE d.answer IS NULL AND d.ts<?3 ORDER BY d.ts",
            "SELECT DISTINCT p.name || ' · ' || t.title || ' — approval pending · ' || i.text FROM thread_items i JOIN threads t ON t.id=i.thread_id JOIN projects p ON p.id=t.project_id WHERE i.kind='approval' AND i.status='open' AND i.created_at<?3",
            "SELECT p.name || ' · ' || t.title || ' — ' || f.detail FROM unattended_findings f JOIN threads t ON t.id=f.thread_id JOIN projects p ON p.id=t.project_id WHERE f.window_id=?1 AND (f.reason LIKE 'stall:%' OR f.reason LIKE 'delivery:%' OR f.reason='interrupted') AND ?3 IS NOT NULL"
        ] {
            let mut q=tx.prepare(sql)?;
            for line in q.query_map(params![id,start,end],|r|r.get::<_,String>(0))? {lines.push(line?)}
        }
        if lines.is_empty() {
            lines.push("No worker activity or pending decisions.".into())
        }
        tx.execute(
            "UPDATE unattended SET report=?2 WHERE id=?1",
            params![id, lines.join("\n")],
        )?;
        tx.commit()?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{now_ms, ProjectInput};

    #[test]
    fn restart_dedupe_and_expire_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.db");
        let s = Store::open(&path).unwrap();
        let p = s
            .create_project(&ProjectInput {
                name: "Demo".into(),
                short: "demo".into(),
                ..Default::default()
            })
            .unwrap();
        let t = s
            .create_thread(
                &p.id,
                "Docs",
                "Write docs",
                "claude",
                "a",
                None,
                "read_only",
                "user",
            )
            .unwrap();
        let start = now_ms();
        let end = start + 60_000;
        s.schedule_window(start, end, start).unwrap();
        assert!(s.schedule_window(start, end, start).is_err());
        assert!(s.unattended_at(start - 1).unwrap().is_none());
        assert!(s.unattended_at(start).unwrap().is_some());
        let ask = |s: &Store| {
            s.add_decision(&p.id, &t.id, "Worker", "Publish?", &[], None)
                .unwrap()
        };
        let d = ask(&s);
        assert!(s
            .record_finding(start, &t.id, "stall:1", "No progress")
            .unwrap());
        drop(s);
        let s = Store::open(&path).unwrap();
        assert_eq!(ask(&s).id, d.id);
        assert!(!s
            .record_finding(start, &t.id, "stall:1", "No progress")
            .unwrap());
        assert_ne!(
            s.add_signoff(&p.id, &t.id, "Worker", "Publish?", &["img".into()], &t.id)
                .unwrap()
                .id,
            d.id
        );
        assert!(!s.finish_window(end - 1).unwrap());
        assert!(s.unattended_at(end).unwrap().is_none());
        assert!(s.finish_window(end).unwrap());
        drop(s);
        let s = Store::open(&path).unwrap();
        assert!(!s.finish_window(end + 1).unwrap());
        let report = s.latest_window().unwrap().unwrap().report.unwrap();
        assert!(report.contains("Publish?") && report.contains("No progress"));
        assert_eq!(s.open_decisions().unwrap().len(), 2);
    }

    #[test]
    fn cancellation_is_scoped_and_final() {
        let s = Store::in_memory().unwrap();
        assert!(s.schedule_window(5, 5, 1).is_err());
        s.schedule_window(5, 10, 1).unwrap();
        let id = s.latest_window().unwrap().unwrap().id;
        s.cancel_window(&id, 6).unwrap();
        assert!(s.unattended_at(7).unwrap().is_none());
        assert!(!s.finish_window(10).unwrap());
        s.schedule_window(11, 12, 10).unwrap();
        assert!(s.cancel_window(&id, 11).is_err());
        assert!(s.finish_window(12).unwrap());
    }
}
