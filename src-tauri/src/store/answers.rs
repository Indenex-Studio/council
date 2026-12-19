//! Decision answers share the durable turn receipt protocol with heartbeat notes.
use super::{Item, Store};
use anyhow::Result;
use rusqlite::params;

impl Store {
    pub fn finish_decision_wait(&self, thread: &str) -> Result<bool> {
        Ok(self.conn().execute(
            "UPDATE threads SET status='working' WHERE id=?1 AND manual_resume=0
             AND status='waiting_for_you' AND NOT EXISTS (SELECT 1 FROM thread_items
             WHERE thread_id=?1 AND kind='approval' AND status='open')", [thread])? == 1)
    }

    pub fn route_answer(
        &self,
        recipient: &str,
        decision: &str,
        received: bool,
    ) -> Result<Option<Item>> {
        let id = format!("answer:{decision}");
        let status = if received { "delivered" } else { "pending" };
        let changed = self.conn().execute(
            "UPDATE thread_items SET status=?1 WHERE id=?2 AND thread_id=?3 AND status='routing' AND ref=id",
            params![status,id,recipient])?;
        if changed == 0 {
            return Ok(None);
        }
        Ok(Some(self.item(&id)?))
    }

    pub fn answer_recipients(&self) -> Result<Vec<String>> {
        let c = self.conn();
        let mut q = c.prepare(
            "SELECT DISTINCT thread_id FROM thread_items WHERE kind='note'
            AND status='pending' AND ref LIKE 'answer:%'",
        )?;
        let rows = q.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn answer_batch(&self, recipient: &str) -> Result<Vec<Item>> {
        if self.pending_owner(recipient)? || self.delivery_paused(recipient)? {
            return Ok(vec![]);
        }
        let ids = {
            let c = self.conn();
            let mut q = c.prepare(
                "SELECT id FROM thread_items WHERE thread_id=?1 AND kind='note'
                AND status='pending' AND ref LIKE 'answer:%' ORDER BY rowid LIMIT 16",
            )?;
            let rows = q.query_map([recipient], |r| r.get::<_, String>(0))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        ids.iter().map(|id| self.item(id)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::ProjectInput;

    #[test]
    fn multiple_answers_survive_restart_and_ack_only_once_per_recipient() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("answers.db");
        let s = Store::open(&path).unwrap();
        let p = s
            .create_project(&ProjectInput {
                name: "Demo".into(),
                short: "demo".into(),
                ..Default::default()
            })
            .unwrap();
        let make = |name| {
            s.create_thread(&p.id, name, name, "codex", "a", None, "read_only", "user")
                .unwrap()
                .id
        };
        let (a, b) = (make("A"), make("B"));
        let ask = |t: &str, q| s.add_decision(&p.id, t, "Worker", q, &[], None).unwrap().id;
        let (one, two, other, live) = (
            ask(&a, "First?"),
            ask(&a, "Second?"),
            ask(&b, "Third?"),
            ask(&b, "Live?"),
        );
        s.answer_decision(&one, "Red").unwrap();
        s.route_answer(&a, &one, false).unwrap();
        assert!(s.answer_batch(&a).unwrap().is_empty());
        s.answer_decision(&live, "Live reply").unwrap();
        s.route_answer(&b, &live, true).unwrap();
        s.answer_decision(&other, "Blue").unwrap();
        s.route_answer(&b, &other, false).unwrap();
        drop(s);
        let s = Store::open(&path).unwrap();
        s.mark_threads_interrupted().unwrap();
        assert!(s.answer_batch(&a).unwrap().is_empty());
        s.answer_decision(&two, "Green").unwrap();
        drop(s); // crash between transaction and waiter lookup
        let s = Store::open(&path).unwrap();
        s.mark_threads_interrupted().unwrap();
        let notes = s.answer_batch(&a).unwrap();
        assert_eq!(notes.len(), 2);
        assert!(notes[0].text.ends_with("Red") && notes[1].text.ends_with("Green"));
        assert!(s.answer_decision(&two, "duplicate").is_err());
        let ids: Vec<_> = notes.iter().map(|i| i.id.clone()).collect();
        s.acknowledge_heartbeat(&b, &ids).unwrap();
        assert_eq!(s.answer_batch(&a).unwrap(), notes);
        for _ in 0..2 {
            s.acknowledge_heartbeat(&a, &ids).unwrap();
        }
        drop(s);
        let s = Store::open(&path).unwrap();
        s.mark_threads_interrupted().unwrap();
        assert!(s.answer_batch(&a).unwrap().is_empty());
        assert_eq!(s.answer_recipients().unwrap(), [b.clone()]);
        let remaining = s.answer_batch(&b).unwrap();
        assert_eq!(remaining.len(), 1);
        assert!(remaining[0].text.ends_with("Blue"));
    }
}
