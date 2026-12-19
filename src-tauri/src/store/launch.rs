//! A process may only publish a session, send work or change status while
//! it owns this launch. A crash before the first send leaves the task pending.
use super::{now_ms, Store, Thread};
use anyhow::{ensure, Result};
use rusqlite::params;

#[derive(Clone)]
pub(crate) struct LocalLaunch {
    id: String,
    token: String,
}

impl Store {
    pub(crate) fn begin_local_launch(&self, t: &Thread) -> Result<LocalLaunch> {
        let token = uuid::Uuid::new_v4().to_string();
        let changed = self.conn().execute(
            "UPDATE threads SET local_launch = ?1, status = 'starting', error = NULL, updated_at = ?2
             WHERE id = ?3 AND cloud = 0 AND local_launch IS NULL
               AND status = ?4 AND status != 'done' AND dispatch_attempted = ?5
               AND started_at IS ?6 AND session_id IS ?7 AND branch IS ?8
               AND worktree_path IS ?9 AND account_id IS ?10",
            params![token, now_ms(), t.id, t.status, t.dispatch_attempted, t.started_at,
                    t.session_id, t.branch, t.worktree_path, t.account_id],
        )?;
        ensure!(changed == 1, "Worker launch changed during preparation. Refresh the thread.");
        Ok(LocalLaunch { id: t.id.clone(), token })
    }

    pub(crate) fn finish_thread(&self, id: &str) -> Result<()> {
        self.conn().execute(
            "UPDATE threads SET status = 'done', error = NULL, local_launch = NULL, updated_at = ?1 WHERE id = ?2",
            params![now_ms(), id],
        )?;
        Ok(())
    }
}

impl LocalLaunch {
    pub(crate) fn check(&self, store: &Store) -> Result<()> {
        let active: bool = store.conn().query_row(
            "SELECT EXISTS(SELECT 1 FROM threads WHERE id = ?1 AND local_launch = ?2 AND status != 'done')",
            params![self.id, self.token], |r| r.get(0),
        )?;
        ensure!(active, "Worker launch is no longer current");
        Ok(())
    }

    pub(crate) fn session(&self, store: &Store, session: &str) -> Result<()> {
        let changed = store.conn().execute(
            "UPDATE threads SET session_id = ?1 WHERE id = ?2 AND local_launch = ?3 AND status != 'done'",
            params![session, self.id, self.token],
        )?;
        ensure!(changed == 1, "Session belongs to an expired launch");
        Ok(())
    }

    pub(crate) fn reserve_first(&self, store: &Store) -> Result<()> {
        let changed = store.conn().execute(
            "UPDATE threads SET dispatch_attempted = 1
             WHERE id = ?1 AND local_launch = ?2 AND kind = 'worker' AND cloud = 0
               AND dispatch_attempted = 0 AND started_at IS NULL AND status != 'done'",
            params![self.id, self.token],
        )?;
        ensure!(changed == 1, "First dispatch already reserved or worker no longer pending");
        Ok(())
    }

    pub(crate) fn confirm(&self, store: &Store) -> Result<()> {
        store.conn().execute(
            "UPDATE threads SET started_at = ?1 WHERE id = ?2 AND local_launch = ?3
               AND kind = 'worker' AND started_at IS NULL AND dispatch_attempted = 1",
            params![now_ms(), self.id, self.token],
        )?;
        Ok(())
    }

    pub(crate) fn status(&self, store: &Store, status: &str, error: Option<&str>) -> Result<bool> {
        Ok(store.conn().execute(
            "UPDATE threads SET status = ?1, error = ?2, updated_at = ?3
             WHERE id = ?4 AND local_launch = ?5 AND status != 'done'",
            params![status, error, now_ms(), self.id, self.token],
        )? == 1)
    }

    pub(crate) fn release(&self, store: &Store) -> Result<()> {
        store.conn().execute("UPDATE threads SET local_launch = NULL WHERE id = ?1 AND local_launch = ?2",
            params![self.id, self.token])?;
        Ok(())
    }
}
