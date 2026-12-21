//! Follow-ups the coordinator schedules for itself ("check the CI run in 20 minutes"). Kept in the
//! database, so they survive a restart; the heartbeat delivers them when due.

use super::{now_ms, Store};
use anyhow::Result;
use rusqlite::params;
use serde::Serialize;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Followup {
    pub id: String,
    pub project_id: String,
    pub due_at: i64,
    pub note: String,
}

impl Store {
    pub fn add_followup(&self, project_id: &str, due_at: i64, note: &str) -> Result<Followup> {
        let id = uuid::Uuid::new_v4().to_string();
        let note: String = note.trim().chars().take(2000).collect();
        anyhow::ensure!(!note.is_empty(), "Say what to follow up on");
        self.conn().execute("INSERT INTO followups(id, project_id, due_at, note, created_at) VALUES (?1, ?2, ?3, ?4, ?5)", params![id, project_id, due_at, note, now_ms()])?;
        Ok(Followup { id, project_id: project_id.into(), due_at, note })
    }

    /// Not yet delivered, soonest first (one project, or all).
    pub fn pending_followups(&self, project_id: Option<&str>) -> Result<Vec<Followup>> {
        let c = self.conn();
        let mut q = c.prepare("SELECT id, project_id, due_at, note FROM followups WHERE fired_at IS NULL AND (?1 IS NULL OR project_id = ?1) ORDER BY due_at")?;
        let v = q.query_map(params![project_id], |r| Ok(Followup { id: r.get(0)?, project_id: r.get(1)?, due_at: r.get(2)?, note: r.get(3)? }))?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    }

    pub fn fire_followup(&self, id: &str) -> Result<()> {
        self.conn().execute("UPDATE followups SET fired_at = ?1 WHERE id = ?2", params![now_ms(), id])?;
        Ok(())
    }

    /// The project's follow-ups delivered since `since` (ms).
    pub fn followups_fired_since(&self, project_id: &str, since: i64) -> Result<i64> {
        Ok(self.conn().query_row("SELECT COUNT(*) FROM followups WHERE project_id = ?1 AND fired_at >= ?2", params![project_id, since], |r| r.get(0))?)
    }

    /// Cancel one of the project's pending follow-ups. False if there was none.
    pub fn cancel_followup(&self, project_id: &str, id: &str) -> Result<bool> {
        Ok(self.conn().execute("DELETE FROM followups WHERE id = ?1 AND project_id = ?2 AND fired_at IS NULL", params![id, project_id])? > 0)
    }
}
