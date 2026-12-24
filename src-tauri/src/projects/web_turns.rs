//! Which message a Claude web session has finished.
//!
//! A web session reports no end of turn, only the commits it pushes. Times can't match a push to a
//! message: Council learns of a push at its next branch read, and of a delivery when the CLI
//! returns. So each message carries its own number, and the finish trailer it asks for repeats
//! that number. The launch is turn 0, with a bare trailer. A trailer for turn `n` proves that the
//! session read message `n` and finished everything sent before it.
use super::{autopilot, Thread};
use crate::store::{now_ms, Store};
use anyhow::Result;
use rusqlite::params;

fn init(c: &rusqlite::Connection) -> Result<()> {
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS web_turns(
            thread_id TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE, turn INTEGER NOT NULL,
            sent_at INTEGER NOT NULL, failed INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY(thread_id, turn))",
    )?;
    Ok(())
}

/// Number the next message, before it can leave this computer. Until [`fail`], it counts as
/// delivered: a send that was cut off or never confirmed may have reached the session. Numbers are
/// never reused, so a late trailer can't be taken for a newer message's.
pub(crate) fn begin(store: &Store, thread: &str) -> Result<i64> {
    let c = store.conn();
    init(&c)?;
    Ok(c.query_row(
        "INSERT INTO web_turns(thread_id,turn,sent_at)
         SELECT ?1, coalesce(max(turn),0)+1, ?2 FROM web_turns WHERE thread_id=?1 RETURNING turn",
        params![thread, now_ms()],
        |r| r.get(0),
    )?)
}

/// This message certainly never reached the session.
pub(crate) fn fail(store: &Store, thread: &str, turn: i64) -> Result<()> {
    store.conn().execute("UPDATE web_turns SET failed=1 WHERE thread_id=?1 AND turn=?2", params![thread, turn])?;
    Ok(())
}

/// The newest number given to this session, and the newest one that may have reached it.
pub(crate) fn latest(store: &Store, thread: &str) -> Result<(i64, i64)> {
    let c = store.conn();
    init(&c)?;
    Ok(c.query_row(
        "SELECT coalesce(max(turn),0), coalesce(max(CASE WHEN failed=0 THEN turn END),0) FROM web_turns WHERE thread_id=?",
        [thread],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

/// Whether the branch head that was read last carries the trailer for the latest message that may
/// have reached this session. Silence, an unmarked push, a verdict and an escalation prove nothing.
pub(crate) fn finished(store: &Store, t: &Thread) -> Result<bool> {
    let Some(marked) = autopilot::head_marked(store, &t.id)? else { return Ok(false) };
    let (_, turn) = latest(store, &t.id)?;
    if turn > 0 || marked > 0 {
        return Ok(marked >= turn);
    }
    // Messages sent before they were numbered asked for the launch's own trailer again, so a bare
    // one can't say which it answers. The launch prompt is saved before the launch.
    Ok(!store.conn().query_row(
        "SELECT EXISTS(SELECT 1 FROM thread_items WHERE thread_id=?1 AND kind='user'
             AND coalesce(status,'')<>'failed' AND created_at>?2)",
        params![t.id, t.started_at],
        |r| r.get::<_, bool>(0),
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_never_reused() {
        let store = Store::in_memory().unwrap();
        store.add_account(crate::backends::BackendKind::Claude, "a", None).unwrap();
        let p = store.create_project(&crate::store::ProjectInput { name: "One".into(), short: "one".into(), ..Default::default() }).unwrap();
        let t = store.create_thread(&p.id, "Web", "task", "claude", "a", None, "edit_in_worktree", "user").unwrap();
        assert_eq!(latest(&store, &t.id).unwrap(), (0, 0));
        assert_eq!(begin(&store, &t.id).unwrap(), 1);
        assert_eq!(begin(&store, &t.id).unwrap(), 2);
        fail(&store, &t.id, 2).unwrap();
        assert_eq!(latest(&store, &t.id).unwrap(), (2, 1));
        assert_eq!(begin(&store, &t.id).unwrap(), 3);
    }
}
