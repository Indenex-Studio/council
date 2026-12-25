//! Old queued workers that a leftover queue row kept from starting, held once at the update that
//! stops such rows from holding anything.
//!
//! Dec 25 2026: launches cut off by a restart kept a project's queue shut for hours, and its
//! coordinator started newer copies of the same work outside it. Opening that queue would start the
//! old copies too. So the first start of a version with this module holds every worker that waited
//! behind such a row while its coordinator went on to start newer ones, and asks the coordinator
//! which to keep. Later starts hold nothing new: those rows no longer keep a queue shut.
use super::{coordinator, AppState, Thread};
use anyhow::Result;
use rusqlite::{params, Connection, TransactionBehavior};

const SCHEMA: &str = "CREATE TABLE queue_overtaken(
    id TEXT PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE) STRICT;";

/// The rows that admission used to count: a cloud worker that ended here, with an open attempt.
const LEFTOVER: &str = "t.kind='worker' AND t.cloud=1 AND t.status IN ('failed','stopped','done')
    AND q.phase IN ('uncertain','running','launch_unknown','worker_missing')";

fn exists(c: &Connection, table: &str) -> Result<bool> {
    Ok(c.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?)", [table], |r| r.get(0))?)
}

fn numbers(rows: &[(String, i64, String)], project: &str) -> String {
    rows.iter().filter(|r| r.0 == project).map(|r| r.1.to_string()).collect::<Vec<_>>().join(", ")
}

/// What the coordinator is asked, given the held workers and the launches that never got a session.
fn request(held: &str, failed: &str) -> String {
    let mut text = format!(
        "[Council] A Council bug kept this project's queue shut. It is fixed, and queued workers start again. \
         On hold, because you started newer workers after them: threads {held}. Read each task. If newer work covers it, remove it with remove_unstarted_worker. \
         If its work is still needed, start it with keep_queued_worker.");
    if !failed.is_empty() {
        text.push_str(&format!(" Launches that were cut off and never got a session: threads {failed}. Remove them the same way once you don't need their task text."));
    }
    text
}

/// Call once at startup, before anything can start from the queue. The table marks that it ran.
pub fn hold_once(st: &AppState) -> Result<()> {
    let (held, notes) = {
        let mut c = st.store.conn();
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if exists(&tx, "queue_overtaken")? {
            return Ok(());
        }
        tx.execute_batch(SCHEMA)?;
        let mut found = (vec![], vec![]);
        if exists(&tx, "optimization_work_queue")? {
            tx.execute(&format!(
                "INSERT INTO queue_overtaken(id) SELECT w.id FROM threads w
                 WHERE w.kind='worker' AND w.status='queued' AND w.generation=0 AND w.session_id IS NULL AND w.created_by='coordinator'
                   AND EXISTS(SELECT 1 FROM threads n WHERE n.project_id=w.project_id AND n.kind='worker'
                        AND n.created_by='coordinator' AND n.number>w.number AND n.started_at IS NOT NULL
                        AND n.status<>'queued')
                   AND EXISTS(SELECT 1 FROM optimization_work_queue q JOIN threads t ON t.id=q.id AND t.project_id=q.project
                        WHERE q.project=w.project_id AND {LEFTOVER})"), [])?;
            let list = |sql: &str| -> Result<Vec<(String, i64, String)>> {
                Ok(tx.prepare(sql)?.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<_>>()?)
            };
            found.0 = list("SELECT t.project_id,t.number,t.id FROM queue_overtaken o JOIN threads t ON t.id=o.id ORDER BY t.project_id,t.number")?;
            found.1 = list(&format!("SELECT t.project_id,t.number,t.id FROM optimization_work_queue q JOIN threads t ON t.id=q.id AND t.project_id=q.project
                WHERE {LEFTOVER} AND t.status<>'done' AND t.created_by='coordinator' AND trim(coalesce(t.session_id,''))='' ORDER BY t.number"))?;
        }
        // The notes commit with the hold: a crash can't leave workers on hold without a word.
        let mut notes = vec![];
        let mut projects: Vec<&str> = found.0.iter().map(|r| r.0.as_str()).collect();
        projects.dedup();
        for project in projects {
            let text = request(&numbers(&found.0, project), &numbers(&found.1, project));
            notes.push((project.to_owned(), crate::store::insert_coordinator_note(&tx, project, &text)?, text));
        }
        tx.commit()?;
        (found.0, notes)
    };
    for (project, seq, text) in notes {
        coordinator::hold_stored(st, &project, seq, text);
    }
    for (_, _, id) in &held {
        super::note(st, &st.sink(), id, "On hold: newer workers were started while this one was stuck in the queue. The coordinator decides whether it still starts.");
    }
    Ok(())
}

pub(crate) fn held(st: &AppState, id: &str) -> Result<bool> {
    let c = st.store.conn();
    Ok(exists(&c, "queue_overtaken")? && c.query_row("SELECT EXISTS(SELECT 1 FROM queue_overtaken WHERE id=?)", [id], |r| r.get(0))?)
}

/// The coordinator still wants this one. It keeps its place in the queue and every other check.
pub(crate) fn keep(st: &AppState, t: &Thread) -> Result<()> {
    anyhow::ensure!(held(st, &t.id)? && st.store.conn().execute("DELETE FROM queue_overtaken WHERE id=?", params![t.id])? == 1,
        "Thread {} ({}) isn't on hold. read_worker says what it waits for", t.number, t.title);
    Ok(())
}
