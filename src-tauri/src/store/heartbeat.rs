//! A finding and its coordinator timeline entry commit together. The entry
//! itself is the outbox, so retrying a turn never creates another visible note.
use super::{unattended, Item, Store};
use anyhow::Result;
use rusqlite::{params, OptionalExtension};

impl Store {
    pub fn queue_heartbeat(
        &self,
        source: &str,
        key: &str,
        text: &str,
        now: i64,
    ) -> Result<Option<Item>> {
        let c = self.conn();
        let tx = c.unchecked_transaction()?;
        let target = tx.query_row(
            "SELECT c.id,c.project_id FROM threads t JOIN threads c ON c.project_id=t.project_id
             WHERE t.id=?1 AND c.kind='coordinator'", [source],
            |r| Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?)),
        ).optional()?;
        let Some((coord, project)) = target else {
            return Ok(None);
        };
        let window = unattended::active(&tx, now)?;
        let followup = key.strip_prefix("followup:");
        if let Some(id) = followup {
            if tx.execute("UPDATE followups SET fired_at=?1 WHERE id=?2 AND project_id=?3 AND fired_at IS NULL AND due_at<=?1",
                params![now,id,project])?==0 {return Ok(None)}
        } else if let Some(window) = &window {
            tx.execute(
                "INSERT OR IGNORE INTO unattended_findings VALUES (?1,?2,?3,?4)",
                params![window, source, key, text],
            )?;
        } else if key.starts_with("delegate:") {
            return Ok(None);
        }
        let id = uuid::Uuid::new_v4().to_string();
        // The same condition can span the end of a window. Keep its original
        // delivery ID, including when expiry falls between claim and retry.
        if key.starts_with("delivery:") || key.starts_with("stall:") {
            let duplicate: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM thread_items WHERE thread_id=?1 AND kind='note'
                 AND substr(ref,1,10)='heartbeat:' AND json_extract(data,'$.source')=?2
                 AND json_extract(data,'$.reason')=?3 AND (status='pending' OR rowid=(
                    SELECT max(rowid) FROM thread_items WHERE thread_id=?1 AND kind='note'
                    AND substr(ref,1,10)='heartbeat:' AND json_extract(data,'$.source')=?2)))",
                params![coord, source, key],
                |r| r.get(0),
            )?;
            if duplicate {
                tx.commit()?;
                return Ok(None);
            }
        }
        // Within a window the original finding key is unique. Outside it,
        // a condition may recur after a different state has been reported.
        let scope = window.as_deref().unwrap_or(&id);
        let reference = format!(
            "heartbeat:{}",
            serde_json::to_string(&(source, key, scope))?
        );
        let data = serde_json::json!({"source":source,"reason":key,"window":window});
        let added=tx.execute("INSERT OR IGNORE INTO thread_items(id,thread_id,kind,label,text,data,status,ref,created_at)
            VALUES(?1,?2,'note','Council',?3,?4,'pending',?5,?6)",
            params![id,coord,text,data.to_string(),reference,now])?;
        tx.commit()?;
        drop(c);
        if added == 0 {
            return Ok(None);
        }
        Ok(Some(self.item(&id)?))
    }

    /// Peek only. A failed spawn, channel send or interrupted turn leaves the
    /// same IDs pending. Recheck blockers at dispatch, including after restart.
    pub fn heartbeat_batch(&self, coord: &str, now: i64) -> Result<Vec<Item>> {
        if self.pending_owner(coord)? || self.delivery_paused(coord)? {
            return Ok(vec![]);
        }
        let ids = {
            let c = self.conn();
            let mut q=c.prepare("SELECT i.id FROM thread_items i JOIN threads t ON t.id=json_extract(i.data,'$.source')
                WHERE i.thread_id=?1 AND t.manual_resume=0 AND i.kind='note' AND i.status='pending' AND substr(i.ref,1,10)='heartbeat:'
                AND NOT EXISTS(SELECT 1 FROM decisions d WHERE d.answer IS NULL AND (d.thread_id=t.id OR d.signoff_for=t.id))
                AND (json_extract(i.data,'$.reason') NOT LIKE 'delegate:%' OR
                    (json_extract(i.data,'$.window')=?2 AND EXISTS(SELECT 1 FROM thread_items a
                     WHERE a.thread_id=t.id AND a.kind='approval' AND a.status='open'
                     AND 'delegate:' || a.id=json_extract(i.data,'$.reason'))))
                ORDER BY i.rowid LIMIT 32")?;
            let rows = q.query_map(params![coord, unattended::active(&c, now)?], |r| {
                r.get::<_, String>(0)
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        ids.iter().map(|id| self.item(id)).collect()
    }

    pub fn acknowledge_heartbeat(&self, coord: &str, ids: &[String]) -> Result<()> {
        let c = self.conn();
        let tx = c.unchecked_transaction()?;
        for id in ids {
            tx.execute(
                "UPDATE thread_items SET status='delivered' WHERE thread_id=?1 AND id=?2
                AND kind='note' AND status='pending' AND (substr(ref,1,10)='heartbeat:' OR ref LIKE 'answer:%')",
                params![coord, id],
            )?;
        }
        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::ProjectInput;

    #[test]
    fn crash_after_claim_replays_one_note_until_ack_even_after_expiry() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("outbox.db");
        let s = Store::open(&path).unwrap();
        let p = s
            .create_project(&ProjectInput {
                name: "Demo".into(),
                short: "demo".into(),
                ..Default::default()
            })
            .unwrap();
        let coord = s
            .create_thread_kind(
                &p.id,
                "Coordinator",
                "Plan",
                "claude",
                "a",
                None,
                "read_only",
                "user",
                "coordinator",
            )
            .unwrap()
            .id;
        let t = s
            .create_thread(
                &p.id,
                "Fix",
                "Fix",
                "claude",
                "a",
                None,
                "read_only",
                "user",
            )
            .unwrap();
        s.schedule_window(10, 20, 0).unwrap();
        let claim = |s: &Store| {
            s.queue_heartbeat(&t.id, "delivery:1", "Review one commit", 12)
                .unwrap()
        };
        let note = claim(&s).unwrap();
        drop(s); // process lost before any coordinator dispatch
        let s = Store::open(&path).unwrap();
        assert!(claim(&s).is_none());
        assert_eq!(s.heartbeat_batch(&coord, 13).unwrap(), [note.clone()]);
        let d = s
            .add_decision(&p.id, &t.id, "Worker", "Publish?", &[], None)
            .unwrap();
        assert!(s.heartbeat_batch(&coord, 14).unwrap().is_empty());
        s.answer_decision(&d.id, "Proceed").unwrap();
        assert!(s.finish_window(20).unwrap());
        drop(s); // even a dispatched but unacknowledged note is retried
        let s = Store::open(&path).unwrap();
        assert!(s
            .queue_heartbeat(&t.id, "delivery:1", "retry after expiry", 25)
            .unwrap()
            .is_none());
        assert_eq!(s.heartbeat_batch(&coord, 25).unwrap(), [note.clone()]);
        assert_eq!(s.items(&coord, None).unwrap().len(), 1);
        let f = s.add_followup(&p.id, 26, "Check CI").unwrap();
        let key = format!("followup:{}", f.id);
        assert!(s
            .queue_heartbeat(&coord, &key, "Check CI", 25)
            .unwrap()
            .is_none());
        let follow = s
            .queue_heartbeat(&coord, &key, "Check CI", 26)
            .unwrap()
            .unwrap();
        assert!(s.pending_followups(Some(&p.id)).unwrap().is_empty());
        for _ in 0..2 {
            s.acknowledge_heartbeat(&coord, std::slice::from_ref(&note.id))
                .unwrap();
        }
        drop(s);
        let s = Store::open(&path).unwrap();
        assert!(s
            .queue_heartbeat(&t.id, "delivery:1", "already delivered", 27)
            .unwrap()
            .is_none());
        assert_eq!(s.heartbeat_batch(&coord, 27).unwrap(), [follow.clone()]);
        assert!(s
            .queue_heartbeat(&coord, &key, "Check CI", 28)
            .unwrap()
            .is_none());
        s.acknowledge_heartbeat(&coord, &[follow.id]).unwrap();
        drop(s);
        assert!(Store::open(&path)
            .unwrap()
            .heartbeat_batch(&coord, 30)
            .unwrap()
            .is_empty());
    }
}
