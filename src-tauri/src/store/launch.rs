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

    // local_launch identifies the Council-side process, including a cloud
    // follower. A reconnect gets a new owner but keeps the dispatch attempt.
    pub(crate) fn begin_cloud_launch(&self, t: &Thread, fresh: Option<i64>) -> Result<LocalLaunch> {
        let token = uuid::Uuid::new_v4().to_string();
        ensure!(fresh == t.session_id.is_none().then_some(t.cloud_attempt), "Cloud launch changed");
        let changed = self.conn().execute(
            "UPDATE threads SET local_launch = ?1, cloud_attempt = cloud_attempt + ?2, dispatch_attempted = 1
             WHERE id = ?3 AND cloud = 1 AND local_launch IS NULL AND cloud_attempt = ?4
               AND status = ?5 AND status != 'done' AND session_id IS ?6 AND account_id IS ?7
               AND branch IS ?8 AND start_branch IS ?9 AND start_sha IS ?10
               AND (session_id IS NOT NULL OR (start_sha IS NOT NULL AND start_branch IS NOT NULL))",
            params![token, fresh.is_some(), t.id, t.cloud_attempt, t.status, t.session_id,
                    t.account_id, t.branch, t.start_branch, t.start_sha],
        )?;
        ensure!(changed == 1, "Cloud launch changed or already reserved. Refresh the thread.");
        Ok(LocalLaunch { id: t.id.clone(), token })
    }

    /// Commit the device intent and claim setup before SSH can create anything.
    pub(crate) fn plan_device_worktree(&self, id: &str, path: &str, branch: &str, base: &str, sha: &str) -> Result<LocalLaunch> {
        let token = uuid::Uuid::new_v4().to_string();
        let changed = self.conn().execute(
            "UPDATE threads SET worktree_path = ?1, branch = ?2, base = ?3, start_sha = ?4,
                    updated_at = ?5, local_launch = ?7
             WHERE id = ?6 AND worktree_path IS NULL AND start_sha IS NULL AND started_at IS NULL
               AND status != 'done' AND cloud = 0 AND local_launch IS NULL AND dispatch_attempted = 0",
            params![path, branch, base, sha, now_ms(), id, token],
        )?;
        ensure!(changed == 1, "Missing, completed or already initialized device thread");
        Ok(LocalLaunch { id: id.to_owned(), token })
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
    pub(crate) fn close_open_approvals(&self, store: &Store) -> Result<()> {
        store.conn().execute(
            "UPDATE thread_items SET status = 'expired'
             WHERE thread_id = ?1 AND kind = 'approval' AND status = 'open'
               AND EXISTS (SELECT 1 FROM threads WHERE id = ?1 AND local_launch = ?2 AND status != 'done')",
            params![self.id, self.token],
        )?;
        Ok(())
    }

    pub(crate) fn confirm_cloud_session(&self, store: &Store, attempt: i64, session: &str) -> Result<()> {
        ensure!(attempt > 0 && !session.trim().is_empty(), "Invalid cloud session");
        let changed = store.conn().execute(
            "UPDATE threads SET session_id = ?1, started_at = COALESCE(started_at, ?2)
             WHERE id = ?3 AND cloud = 1 AND cloud_attempt = ?4 AND session_id IS NULL
               AND local_launch = ?5 AND status != 'done'",
            params![session, now_ms(), self.id, attempt, self.token],
        )?;
        ensure!(changed == 1, "Cloud launch changed before the session was confirmed");
        Ok(())
    }

    pub(crate) fn finish_setup(&self, store: &Store, error: Option<&str>) -> Result<()> {
        let changed = store.conn().execute(
            "UPDATE threads SET local_launch = NULL, error = ?1, updated_at = ?2,
                    status = CASE WHEN ?1 IS NULL THEN status ELSE 'failed' END
             WHERE id = ?3 AND local_launch = ?4 AND status != 'done'",
            params![error, now_ms(), self.id, self.token],
        )?;
        ensure!(changed == 1, "Device setup is no longer current");
        Ok(())
    }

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
            "UPDATE threads SET session_id = ?1 WHERE id = ?2 AND local_launch = ?3 AND cloud = 0 AND status != 'done'",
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
