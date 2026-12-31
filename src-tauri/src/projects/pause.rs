//! Pausing a project. Nothing new starts until the user resumes it: no worker, review, message,
//! retry, reminder, pull request or coordinator turn that Council would begin by itself.
//!
//! The planner refuses a paused project's workers (`dispatch::snapshot`), so every start and every
//! message meets the same check, whichever path it takes, also after a restart. The passes that
//! act without a worker start (publishing, clearing, merging, reports) ask here themselves.
//!
//! What was already going on is kept: queued work keeps its place, local workers stop with their
//! files in place, one that waits for the user's answer goes on waiting, and a cloud task's late
//! push or verdict still counts. Council can't stop a cloud task, so it says which may go on.
use super::{autopilot, coordinator, note, status::RUNNING, Sink, Thread};
use crate::state::AppState;
use crate::store::{now_ms, Store};
use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::sync::Arc;

pub(crate) const REASON: &str = "paused";

pub(crate) fn init(c: &Connection) -> Result<()> {
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS project_pauses(
            project_id TEXT PRIMARY KEY REFERENCES projects(id) ON DELETE CASCADE,
            since INTEGER NOT NULL, reason TEXT, body TEXT NOT NULL DEFAULT '{}')",
    )?;
    Ok(())
}

#[derive(Debug, Clone)]
pub(crate) struct Pause {
    pub since: i64,
    pub reason: Option<String>,
    /// `stopped`: local workers to start again; `reminders`: the coordinator's, now cancelled.
    pub body: Value,
}

pub(crate) fn get(store: &Store, project: &str) -> Result<Option<Pause>> {
    // One that is being resumed holds nothing back any more.
    Ok(store.conn().query_row("SELECT since,reason,body FROM project_pauses WHERE project_id=?1 AND json_extract(body,'$.resuming') IS NULL", [project],
        |r| Ok(Pause { since: r.get(0)?, reason: r.get(1)?, body: serde_json::from_str(&r.get::<_, String>(2)?).unwrap_or_default() })).optional()?)
}

/// Unreadable counts as paused: this only ever holds work back.
pub(crate) fn is(st: &AppState, project: &str) -> bool {
    get(&st.store, project).map_or(true, |p| p.is_some())
}

/// Starts the error of work that a pause stopped on its way. It says nothing about the work itself.
pub(crate) const STOPPED: &str = "The project was paused meanwhile";

/// For work that takes many steps: asked again right before each one that changes something.
pub(crate) fn going(st: &AppState, project: &str) -> Result<()> {
    anyhow::ensure!(!is(st, project), "{STOPPED}, so Council stopped here. It goes on after the resume");
    Ok(())
}

/// For what an agent asks for and Council doesn't take up again by itself.
pub(crate) fn board_rests(st: &AppState, project: &str) -> Result<()> {
    anyhow::ensure!(!is(st, project), "This project is paused, so its plan board and its issues on GitHub stay as they are. Nothing was changed, and Council won't do this by itself later. Tell the user: they can change the board themselves now, or resume the project and ask again");
    Ok(())
}

/// Whether `e` only says that the project is paused.
pub(crate) fn caused(e: &anyhow::Error) -> bool {
    e.chain().filter_map(|c| c.downcast_ref::<crate::orchestration::dispatch::Held>()).any(|h| h.0 == REASON
        || serde_json::from_str::<Value>(&h.0).is_ok_and(|v| v.as_array().is_some_and(|a| a.iter().any(|b| b["reason"] == REASON))))
        || format!("{e:#}").contains(STOPPED)
}

/// The planner's answer for a worker of a paused project.
pub(crate) fn plan(t: &Thread) -> Value {
    json!({"ready": [], "assignments": {}, "reviews": [], "briefs": {}, "reason": REASON,
        "blocked": [{"id": t.id, "reason": REASON, "action": "This project is paused. The user resumes it in the project's Workspace, or allows it on your resume_project card."}]})
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array().into_iter().flatten().filter_map(|x| x.as_str().map(String::from)).collect()
}

/// Remember a local worker that Council stopped, or didn't continue, because of the pause.
pub(crate) fn remember(store: &Store, project: &str, thread: &str) -> Result<()> {
    let mut c = store.conn();
    let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let body: Option<String> = tx.query_row("SELECT body FROM project_pauses WHERE project_id=?1", [project], |r| r.get(0)).optional()?;
    if let Some(body) = body {
        let mut v: Value = serde_json::from_str(&body)?;
        let mut ids = strings(&v["stopped"]);
        if !ids.iter().any(|id| id == thread) {
            ids.push(thread.to_string());
        }
        v["stopped"] = json!(ids);
        tx.execute("UPDATE project_pauses SET body=?2 WHERE project_id=?1", params![project, v.to_string()])?;
    }
    tx.commit()?;
    Ok(())
}

/// Cloud work that Council can't stop, with what it knows about each.
fn remote(st: &AppState, project: &str) -> Vec<Value> {
    st.store.threads(Some(project)).unwrap_or_default().iter()
        .filter(|t| t.kind == "worker" && t.cloud && t.session_id.is_some() && !matches!(t.status.as_str(), "done" | "queued"))
        .filter_map(|t| match super::delivery::execution(st, t) {
            "completed" | "failed" => None,
            state => Some(json!({"number": t.number, "id": t.id, "title": t.title, "execution": state})),
        }).collect()
}

pub(crate) fn view(st: &AppState, p: &Pause) -> Value {
    let stopped: Vec<Value> = strings(&p.body["stopped"]).iter().filter_map(|id| st.store.thread(id).ok())
        .map(|t| json!({"number": t.number, "id": t.id, "title": t.title, "confirmed": !RUNNING.contains(&t.status.as_str())})).collect();
    let project = p.body["project"].as_str().unwrap_or_default();
    json!({"since": p.since, "reason": p.reason, "stopped": stopped, "remote": remote(st, project),
        "reminders_cancelled": p.body["reminders"].as_array().map_or(0, Vec::len)})
}

/// Pause a project. Pausing again keeps what the first one holds, and only renews its time: a resume
/// that was just asked for sees by it that it was overtaken (`go_on`).
pub(crate) async fn pause(st: &Arc<AppState>, sink: &Sink, project: &str, reason: Option<&str>) -> Result<Value> {
    st.store.project(project)?;
    {
        // With every start's own lock: whatever starts after this meets the pause.
        let _queue = st.queue_lock.lock().await;
        let _workers = st.workers.lock().await;
        let mut c = st.store.conn();
        let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let reminders: Vec<Value> = {
            let mut q = tx.prepare("SELECT id,note,due_at FROM followups WHERE project_id=?1 AND fired_at IS NULL ORDER BY due_at")?;
            let rows = q.query_map([project], |r| Ok(json!({"id": r.get::<_, String>(0)?, "note": r.get::<_, String>(1)?, "due_at": r.get::<_, i64>(2)?})))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        let earlier: Option<(i64, String)> = tx.query_row("SELECT since,body FROM project_pauses WHERE project_id=?1", [project], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
        let mut body = json!({"project": project, "reminders": reminders, "stopped": []});
        // A resume that is still under way gives way to this pause. What it hasn't continued yet stays
        // on the list, and it sees by the new time that the pause isn't the one it is ending.
        let since = match &earlier {
            Some((since, old)) => {
                let old: Value = serde_json::from_str(old).unwrap_or_default();
                body["stopped"] = json!(strings(&old["stopped"]));
                body["reminders"] = json!(old["reminders"].as_array().into_iter().flatten().chain(&reminders).collect::<Vec<_>>());
                now_ms().max(since + 1)
            }
            None => now_ms(),
        };
        tx.execute("INSERT INTO project_pauses VALUES(?1,?2,?3,?4) ON CONFLICT(project_id) DO UPDATE SET since=excluded.since, body=excluded.body,
            reason=CASE WHEN json_extract(project_pauses.body,'$.resuming') IS NULL THEN coalesce(excluded.reason,project_pauses.reason) ELSE excluded.reason END", params![project, since,
            reason.map(|r| r.trim().chars().take(300).collect::<String>()).filter(|r| !r.is_empty()), body.to_string()])?;
        for f in &reminders {
            tx.execute("DELETE FROM followups WHERE id=?1", [f["id"].as_str()])?;
        }
        tx.commit()?;
    }
    for t in st.store.threads(Some(project))? {
        // An open question or approval stays as it is, with the process that holds it.
        if t.kind != "worker" || t.cloud || !matches!(t.status.as_str(), "working" | "starting") || !super::is_running(st, &t.id).await {
            continue;
        }
        hold_worker(st, sink, &t).await?;
    }
    sink("projects-changed", json!({}));
    Ok(get(&st.store, project)?.map(|p| view(st, &p)).unwrap_or_default())
}

async fn hold_worker(st: &Arc<AppState>, sink: &Sink, t: &Thread) -> Result<()> {
    remember(&st.store, &t.project_id, &t.id)?;
    let _ = super::stop(st, &t.id).await;
    if super::wait_stopped(st, &t.id, super::STOP_CONFIRM).await.is_ok() {
        note(st, sink, &t.id, "Stopped because the project was paused. Its files stay as they are, and it goes on when the project is resumed.");
    }
    Ok(())
}

/// A worker that waited for the user goes on in a paused project, because it was answered or its
/// question ran out. The answer is saved, so it stops here and gets it with the resume.
pub(crate) fn answered(st: &Arc<AppState>, sink: &Sink, t: &Thread, old: &str, new: &str) {
    if t.kind != "worker" || t.cloud || old != "waiting_for_you" || new != "working" || !is(st, &t.project_id) {
        return;
    }
    let (st, sink, t) = (st.clone(), sink.clone(), t.clone());
    tokio::spawn(async move {
        if let Err(e) = hold_worker(&st, &sink, &t).await {
            eprintln!("council: couldn't stop thread {} for the pause: {e:#}", t.number);
        }
    });
}

/// The user lets a project go on. Its state is read again before anything is sent.
pub(crate) async fn resume(st: &Arc<AppState>, sink: &Sink, project: &str) -> Result<Value> {
    let Some(p) = get(&st.store, project)? else { return Ok(json!({"resumed": false})) };
    // What finished, was pushed or was reviewed meanwhile, while nothing can start yet.
    for t in st.store.threads(Some(project))? {
        if super::claude_cloud::applies(&t) && t.status == "cloud_pending" {
            if let Err(e) = super::claude_cloud::refresh(st, sink, &t).await {
                eprintln!("council: couldn't read thread {} before resuming: {e:#}", t.number);
            }
        }
    }
    autopilot::retire_stale_reviews(st, sink, Some(project)).await;
    go_on(st, sink, project, p.since).await
}

/// End the pause that began at `since`, unless the user paused again meanwhile.
pub(super) async fn go_on(st: &Arc<AppState>, sink: &Sink, project: &str, since: i64) -> Result<Value> {
    let going_on = remote(st, project);
    // Until every worker it stopped has been continued, the list outlives a restart (`finish`).
    let body: Option<String> = st.store.conn().query_row("UPDATE project_pauses SET body=json_set(body,'$.resuming',1)
        WHERE project_id=?1 AND since=?2 AND json_extract(body,'$.resuming') IS NULL RETURNING body", params![project, since], |r| r.get(0)).optional()?;
    let Some(body) = body else { return Ok(json!({"resumed": false, "paused_again": is(st, project)})) };
    finish(st, sink, project, since, &serde_json::from_str(&body)?, going_on).await
}

/// Resumes that an exit cut off.
pub(crate) async fn finish_resumes(st: &Arc<AppState>) {
    let rows: Vec<(String, i64, String)> = {
        let c = st.store.conn();
        let Ok(mut q) = c.prepare("SELECT project_id,since,body FROM project_pauses WHERE json_extract(body,'$.resuming')=1") else { return };
        q.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map(|r| r.flatten().collect()).unwrap_or_default()
    };
    for (project, since, body) in rows {
        let going_on = remote(st, &project);
        if let Err(e) = finish(st, &st.sink(), &project, since, &serde_json::from_str(&body).unwrap_or_default(), going_on).await {
            eprintln!("council: couldn't finish resuming project {project}: {e:#}");
        }
    }
}

pub(super) async fn finish(st: &Arc<AppState>, sink: &Sink, project: &str, since: i64, body: &Value, going_on: Vec<Value>) -> Result<Value> {
    let mine = || -> Result<bool> {
        Ok(st.store.conn().query_row("SELECT EXISTS(SELECT 1 FROM project_pauses WHERE project_id=?1 AND since=?2 AND json_extract(body,'$.resuming')=1)", params![project, since], |r| r.get(0))?)
    };
    let (mut again, mut failed) = (vec![], vec![]);
    for id in strings(&body["stopped"]) {
        // Paused once more: the rest stays stopped.
        if !mine()? {
            break;
        }
        let Ok(t) = st.store.thread(&id) else { continue };
        if t.status != "stopped" {
            continue;
        }
        let text = "The project was paused while you were working, and is on again now. Continue where you left off; check `git status` first.";
        match super::resume(st.clone(), sink.clone(), &id, Some(text.into())).await {
            Ok(()) => again.push(t.number),
            Err(e) if mine()? => {
                note(st, sink, &id, &format!("Council couldn't continue this after the pause: {e:#}"));
                failed.push(format!("thread {} ({e:#})", t.number));
            }
            Err(_) => break,
        }
    }
    if !mine()? {
        return Ok(json!({"resumed": false, "paused_again": true, "continued": again}));
    }
    let mut text = String::from("[Council] The user resumed this project. Check where the work stands (list_workers) before you start anything.");
    if !again.is_empty() {
        text.push_str(&format!(" Continued: thread {}.", again.iter().map(i64::to_string).collect::<Vec<_>>().join(", ")));
    }
    if !failed.is_empty() {
        text.push_str(&format!(" Couldn't continue, so decide what happens with them: {}.", failed.join("; ")));
    }
    if !going_on.is_empty() {
        text.push_str(&format!(" Cloud tasks that may have gone on meanwhile: thread {}.", going_on.iter().map(|t| t["number"].to_string()).collect::<Vec<_>>().join(", ")));
    }
    let reminders: Vec<&str> = body["reminders"].as_array().into_iter().flatten().filter_map(|r| r["note"].as_str()).collect();
    if !reminders.is_empty() {
        text.push_str(&format!(" The pause cancelled your reminders. Schedule again only those that still matter:\n- {}", reminders.join("\n- ")));
    }
    coordinator::note(st, sink, project, text).await;
    st.store.conn().execute("DELETE FROM project_pauses WHERE project_id=?1 AND since=?2 AND json_extract(body,'$.resuming')=1", params![project, since])?;
    // What the pause stopped on its way is looked at in the next pass, not half an hour later.
    let ids: Vec<String> = st.store.threads(Some(project))?.into_iter().map(|t| t.id).collect();
    st.claude_polls.lock().unwrap_or_else(|p| p.into_inner()).retain(|key, _| !ids.iter().any(|id| key.contains(id.as_str())));
    sink("projects-changed", json!({}));
    let (st2, sink2, id) = (st.clone(), sink.clone(), project.to_string());
    tokio::spawn(async move {
        for t in st2.store.threads(Some(&id)).unwrap_or_default().into_iter().filter(|t| t.kind == "worker" && t.status != "done") {
            autopilot::advance(&st2, &sink2, &t.id).await;
        }
        super::queue::start_queued(&st2, &sink2).await;
    });
    Ok(json!({"resumed": true, "continued": again, "remote": going_on}))
}

#[cfg(test)]
#[path = "pause_tests.rs"]
mod tests;
