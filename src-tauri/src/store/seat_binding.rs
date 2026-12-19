//! Change a stopped project seat and expire its pending approvals atomically.
//! The caller also holds the process registry lock until old tokens are revoked.
use anyhow::{ensure, Result};
use rusqlite::{params, Connection};

/// At app startup no local process survived, even if it was waiting for input.
/// These seats need no automatic resume and must not enter the interrupted queue.
pub(crate) fn recover_idle(db: &Connection) -> Result<()> {
    db.execute(
        "UPDATE threads SET status='stopped' WHERE status='idle'
         AND cloud=0 AND kind IN ('coordinator','reviewer')",
        [],
    )?;
    Ok(())
}

pub(crate) fn rebind(
    db: &mut Connection,
    id: &str,
    revision: i64,
    workspace: &str,
    backend: &str,
    account: &str,
    now: i64,
) -> Result<()> {
    let tx = db.transaction()?;
    let changed = tx.execute(
        "UPDATE threads SET worktree_path=?1, backend=?2,
            model=CASE WHEN account_id=?3 THEN model ELSE NULL END, account_id=?3,
            session_id=NULL, extra_allow='[]', updated_at=?4
         WHERE id=?5 AND kind IN ('coordinator','reviewer') AND cloud=0
           AND status IN ('stopped','failed','usage_limit')
           AND EXISTS (SELECT 1 FROM projects p WHERE p.id=threads.project_id AND p.updated_at=?6)",
        params![workspace, backend, account, now, id, revision],
    )?;
    ensure!(
        changed == 1,
        "Seat is still active or the project changed. Retry after it stops."
    );
    tx.execute(
        "UPDATE thread_items SET status='expired' WHERE thread_id=?1 AND kind='approval' AND status='open'",
        [id],
    )?;
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rebind_requires_a_stopped_seat_and_current_project() -> Result<()> {
        let mut db = Connection::open_in_memory()?;
        db.execute_batch("CREATE TABLE projects(id TEXT PRIMARY KEY, updated_at INTEGER);
            CREATE TABLE threads(id TEXT PRIMARY KEY,project_id TEXT,kind TEXT,cloud INTEGER,status TEXT,
                worktree_path TEXT,backend TEXT,account_id TEXT,model TEXT,session_id TEXT,extra_allow TEXT,updated_at INTEGER);
            CREATE TABLE thread_items(thread_id TEXT,kind TEXT,status TEXT);
            INSERT INTO projects VALUES('p',1);
            INSERT INTO threads VALUES('s','p','coordinator',0,'idle','/repo','claude','a','m','old','rules',1);
            INSERT INTO thread_items VALUES('s','approval','open');")?;
        let change = |db: &mut Connection, revision, path: &str| {
            rebind(db, "s", revision, path, "claude", "a", 2)
        };
        for status in ["starting", "working", "idle", "waiting_for_you"] {
            db.execute("UPDATE threads SET status=?1", [status])?;
            assert!(change(&mut db, 1, "/files").is_err());
        }
        db.execute_batch("UPDATE threads SET status='idle'; UPDATE projects SET updated_at=2;")?;
        recover_idle(&db)?;
        assert!(change(&mut db, 1, "/files").is_err());
        assert!(db.query_row("SELECT session_id='old' AND worktree_path='/repo' AND extra_allow='rules' FROM threads",[],|r| r.get::<_,bool>(0))?);
        change(&mut db, 2, "/files")?;
        assert!(db.query_row("SELECT session_id IS NULL AND worktree_path='/files' AND extra_allow='[]' AND model='m' FROM threads",[],|r| r.get::<_,bool>(0))?);
        assert!(
            db.query_row("SELECT status='expired' FROM thread_items", [], |r| r
                .get::<_, bool>(0))?
        );
        db.execute_batch("UPDATE threads SET kind='reviewer', session_id='second'; UPDATE projects SET updated_at=3;")?;
        change(&mut db, 3, "/repo")?;
        assert!(db.query_row(
            "SELECT session_id IS NULL AND worktree_path='/repo' FROM threads",
            [],
            |r| r.get::<_, bool>(0)
        )?);
        db.execute("UPDATE threads SET kind='worker'", [])?;
        assert!(change(&mut db, 3, "/files").is_err());
        Ok(())
    }
}
