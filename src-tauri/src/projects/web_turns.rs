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
            PRIMARY KEY(thread_id, turn));
         CREATE TABLE IF NOT EXISTS web_messages(
            thread_id TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE, turn INTEGER NOT NULL,
            text TEXT NOT NULL, PRIMARY KEY(thread_id, turn))",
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

/// Keep what message `turn` says, for a session that may have to take over.
pub(super) fn keep(store: &Store, thread: &str, turn: i64, text: &str) -> Result<()> {
    store.conn().execute("INSERT OR REPLACE INTO web_messages(thread_id,turn,text) VALUES(?1,?2,?3)", params![thread, turn, text])?;
    Ok(())
}

/// Every message that no finish line answers, oldest first. Only a finish line counts: a push
/// without one may be a checkpoint from before the message was read.
pub(super) fn unanswered(store: &Store, t: &Thread) -> Result<Vec<String>> {
    let c = store.conn();
    init(&c)?;
    autopilot::init(&c)?;
    let marked: i64 = c.query_row(
        "SELECT coalesce(max(CAST(detail AS INTEGER)),0) FROM autopilot_actions WHERE thread_id=?1 AND action='marked' AND completed=1",
        [&t.id], |r| r.get(0))?;
    let since: i64 = c.query_row(
        "SELECT coalesce(max(sent_at),?3) FROM web_turns WHERE thread_id=?1 AND turn=?2",
        params![t.id, marked, t.started_at.unwrap_or(0)], |r| r.get(0))?;
    let mut q = c.prepare(
        "SELECT w.sent_at, m.text, m.turn>?2 AND w.failed=0 FROM web_messages m JOIN web_turns w USING(thread_id,turn) WHERE m.thread_id=?1 ORDER BY m.turn")?;
    let kept: Vec<(i64, String, bool)> = q.query_map(params![t.id, marked], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<_>>()?;
    // Messages from before their text was kept with their number.
    let mut q = c.prepare(
        "SELECT created_at, text FROM thread_items WHERE thread_id=?1 AND kind='user' AND coalesce(status,'')<>'failed' AND created_at>?2 ORDER BY created_at,rowid")?;
    let older: Vec<(i64, String)> = q.query_map(params![t.id, since], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
    let mut open: Vec<(i64, String)> = older.into_iter().filter(|(_, text)| !kept.iter().any(|(_, k, _)| k.contains(text.as_str()))).collect();
    open.extend(kept.into_iter().filter(|k| k.2).map(|(at, text, _)| (at, text)));
    open.sort_by_key(|m| m.0);
    Ok(open.into_iter().map(|m| m.1).collect())
}

/// This message certainly never reached the session.
pub(crate) fn fail(store: &Store, thread: &str, turn: i64) -> Result<()> {
    store.conn().execute("UPDATE web_turns SET failed=1 WHERE thread_id=?1 AND turn=?2", params![thread, turn])?;
    Ok(())
}

/// The newest number given to this session, and the newest one that may have reached it.
pub(crate) fn latest(store: &Store, thread: &str) -> Result<(i64, i64)> {
    latest_in(&store.conn(), thread)
}

pub(crate) fn latest_in(c: &rusqlite::Connection, thread: &str) -> Result<(i64, i64)> {
    init(c)?;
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

    /// Two messages that wait for each other: a finish line for the first says nothing about the
    /// second, whenever each was written down.
    #[test]
    fn only_a_finish_line_for_it_answers_a_message() {
        let store = Store::in_memory().unwrap();
        store.add_account(crate::backends::BackendKind::Claude, "a", None).unwrap();
        let p = store.create_project(&crate::store::ProjectInput { name: "One".into(), short: "one".into(), ..Default::default() }).unwrap();
        let t = store.create_thread(&p.id, "Web", "task", "claude", "a", None, "edit_in_worktree", "user").unwrap();
        for text in ["from before numbers", "first", "second", "third"] {
            store.add_item(&t.id, "user", "Coordinator", text, None, None, None).unwrap();
        }
        store.conn().execute("UPDATE thread_items SET created_at=created_at-1000", []).unwrap();
        for text in ["first", "second", "third"] {
            let turn = begin(&store, &t.id).unwrap();
            keep(&store, &t.id, turn, text).unwrap();
        }
        fail(&store, &t.id, 3).unwrap();
        assert_eq!(unanswered(&store, &t).unwrap(), ["from before numbers", "first", "second"]);
        autopilot::web_session_read(&store, &t.id, Some("c")).unwrap();
        assert_eq!(unanswered(&store, &t).unwrap().len(), 3, "a push alone answers nothing");
        store.conn().execute("INSERT INTO autopilot_actions(thread_id,sha,action,detail,created_at,completed) VALUES(?1,'c','marked','1',0,1)", [&t.id]).unwrap();
        assert_eq!(unanswered(&store, &t).unwrap(), ["second"]);
    }
}
