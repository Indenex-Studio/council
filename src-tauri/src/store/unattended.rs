//! A single owner window across the app. Wall-clock milliseconds, half-open [start,end).
use super::Store;
use anyhow::{bail, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;

/// Largest timestamp representable by the desktop UI's JavaScript Date.
pub(crate) const MAX_DATE_MS: i64 = 8_640_000_000_000_000;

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

pub(super) fn hold_for_review(
    c: &Connection,
    window: &str,
    id: &str,
    now: i64,
) -> Result<Option<String>> {
    let review = uuid::Uuid::new_v4().to_string();
    // A dead CLI request cannot be answered. Hold the project with a separate
    // acknowledgment, never a permission or a message to the dead session.
    let inserted = c.execute(
        "INSERT OR IGNORE INTO decisions(id,chat_id,project_id,thread_id,asked_by,question,options,ts,owner_review)
         SELECT ?1,project_id,project_id,id,'Council',
            'Review ' || title || ' after an interrupted approval. Acknowledging releases related work without granting permission or resuming this worker.',
            ?2,?3,1 FROM threads WHERE id=?4",
        params![review, r#"["Reviewed"]"#, now, id],
    )?;
    c.execute(
        "INSERT OR IGNORE INTO unattended_findings VALUES (?1,?2,'interrupted',
                'Approval expired when the session ended. Review before resuming.')",
        params![window, id],
    )?;
    Ok((inserted == 1).then_some(review))
}

/// Called while marking interrupted sessions stopped, before any resume or report.
/// Only CLI cards expire. Owner questions survive and remain answerable.
pub(super) fn recover(c: &Connection, ids: &mut Vec<String>, now: i64) -> Result<()> {
    let held = c
        .prepare("SELECT thread_id FROM decisions WHERE owner_review=1 AND answer IS NULL")?
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<std::collections::HashSet<_>>>()?;
    let pending: Option<(String,i64)> = c.query_row(
        "SELECT id,ends FROM unattended WHERE starts<=?1 AND cancelled IS NULL AND report IS NULL",
        [now], |r| Ok((r.get(0)?,r.get(1)?))).optional()?;
    let Some((window, end)) = pending else {
        ids.retain(|id| !held.contains(id));
        return Ok(());
    };
    let mut blocked = held;
    for id in ids.iter() {
        let expired = c.execute(
            "UPDATE thread_items SET status='expired'
            WHERE thread_id=?1 AND kind='approval' AND status='open' AND created_at<?2",
            params![id, end],
        )?;
        if expired > 0 {
            hold_for_review(c, &window, id, now)?;
        }
        if expired > 0
            || c.query_row(
                "SELECT EXISTS(SELECT 1 FROM decisions
            WHERE (thread_id=?1 OR signoff_for=?1) AND answer IS NULL AND ts<?2)",
                params![id, end],
                |r| r.get::<_, bool>(0),
            )?
        {
            blocked.insert(id.clone());
        }
    }
    ids.retain(|id| !blocked.contains(id));
    Ok(())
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
        if starts < now || ends <= starts || ends > MAX_DATE_MS {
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
        let due: Option<String> = tx
            .query_row(
                "SELECT id FROM unattended WHERE cancelled IS NULL AND report IS NULL AND ends<=?1",
                [now],
                |r| r.get(0),
            )
            .optional()?;
        let Some(id) = due else { return Ok(false) };
        let mut lines = vec![];
        for (heading,sql) in [
            ("Needs your decision", "SELECT p.name || ' · ' || d.asked_by || ' — ' || d.question
                FROM decisions d JOIN projects p ON p.id=d.project_id JOIN unattended w ON w.id=?1
                WHERE d.answer IS NULL AND (d.ts<w.ends OR d.owner_review=1) ORDER BY d.ts"),
            ("Pending approvals", "SELECT DISTINCT p.name || ' #' || t.number || ' · ' || t.title || ' — ' || i.text
                FROM thread_items i JOIN threads t ON t.id=i.thread_id JOIN projects p ON p.id=t.project_id
                JOIN unattended w ON w.id=?1 WHERE i.kind='approval' AND i.status='open' AND i.created_at<w.ends"),
            ("Worker activity", "SELECT p.name || ' #' || t.number || ' · ' || t.title || ' — ' ||
                replace(t.status,'_',' ') || coalesce(' · ' || t.branch,'')
                FROM threads t JOIN projects p ON p.id=t.project_id JOIN unattended w ON w.id=?1
                WHERE t.kind='worker' AND (t.updated_at>=w.starts AND t.updated_at<w.ends
                    OR EXISTS(SELECT 1 FROM thread_items i WHERE i.thread_id=t.id
                        AND i.created_at>=w.starts AND i.created_at<w.ends)
                    OR t.id IN (SELECT thread_id FROM unattended_findings WHERE window_id=w.id))
                ORDER BY p.name,t.number"),
            ("Monitoring", "SELECT p.name || ' · ' || t.title || ' — ' || f.detail
                FROM unattended_findings f JOIN threads t ON t.id=f.thread_id JOIN projects p ON p.id=t.project_id
                WHERE f.window_id=?1 AND (f.reason LIKE 'stall:%' OR f.reason LIKE 'delivery:%' OR f.reason='interrupted')")
        ] {
            let mut q=tx.prepare(sql)?;
            for (n,line) in q.query_map([&id],|r|r.get::<_,String>(0))?.enumerate() {
                if n==0 {lines.push(heading.to_owned())}
                lines.push(format!("• {}",line?));
            }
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
    use crate::store::ProjectInput;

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
        let start = 0;
        let end = MAX_DATE_MS;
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
        let card = s
            .add_item(
                &t.id,
                "approval",
                "Bash",
                "Publish",
                None,
                Some("open"),
                None,
            )
            .unwrap();
        s.set_thread_status(&t.id, "waiting_for_you", None).unwrap();
        drop(s);
        let s = Store::open(&path).unwrap();
        assert!(s.mark_threads_interrupted().unwrap().is_empty());
        assert_eq!(s.item(&card.id).unwrap().status.as_deref(), Some("expired"));
        assert_eq!(s.thread(&t.id).unwrap().status, "stopped");
        assert_eq!(ask(&s).id, d.id);
        assert_eq!(s.open_decisions().unwrap().len(), 2);
        assert!(!s
            .record_finding(start, &t.id, "stall:1", "No progress")
            .unwrap());
        assert_ne!(
            s.add_decision(
                &p.id,
                &t.id,
                "Worker",
                "Publish?",
                &["Yes".into(), "No".into()],
                None
            )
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
        assert!(report.contains("Approval expired"));
        assert!(report.contains("Publish?") && report.contains("No progress"));
        assert_eq!(s.open_decisions().unwrap().len(), 3);
        assert_eq!(report.matches("No progress").count(), 1);
        assert_eq!(report.matches("Approval expired").count(), 1);
    }

    #[test]
    fn restart_dedupes_only_unanswered_decisions_for_the_same_task() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("decisions.db");
        let s = Store::open(&path).unwrap();
        let p = s
            .create_project(&ProjectInput {
                name: "Demo".into(),
                short: "demo".into(),
                ..Default::default()
            })
            .unwrap();
        let task = |title: &str| {
            s.create_thread(
                &p.id,
                title,
                title,
                "claude",
                "a",
                None,
                "read_only",
                "user",
            )
            .unwrap()
        };
        let a = task("Docs");
        let b = task("Tests");
        s.schedule_window(0, MAX_DATE_MS, 0).unwrap();
        let ask = |s: &Store, thread: &str| {
            let (card, parked) = s
                .request_decision(
                    &p.id,
                    thread,
                    "Worker",
                    "Publish?",
                    &["Allow".into(), "Deny".into()],
                    None,
                    None,
                )
                .unwrap();
            assert!(parked && card.answer.is_none());
            card.id
        };
        let first = ask(&s, &a.id);
        drop(s);
        let s = Store::open(&path).unwrap();
        assert_eq!(ask(&s, &a.id), first);
        assert_ne!(ask(&s, &b.id), first);
        assert_eq!(s.open_decisions().unwrap().len(), 2);
        s.answer_decision(&first, "Allow").unwrap();
        drop(s);
        let s = Store::open(&path).unwrap();
        let fresh = ask(&s, &a.id);
        assert_ne!(fresh, first);
        assert_eq!(ask(&s, &a.id), fresh);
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
