//! Archiving finished tasks off the orchestration board.
//!
//! Archiving only hides a task: its thread, history, branch, worktree and any
//! pull request stay exactly as they are, and it can be restored at any time.
//! An archived task is never advanced by automatic handoffs. Archiving is not
//! "done": tasks that depend on an archived task stay blocked.
//!
//! `stale` suggests what to archive. It is read-only, and only ever names tasks
//! that nothing is working on and that Council will not pick up by itself.
use super::dashboard::{Snapshot, Task};
use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use std::collections::{HashMap, HashSet};

/// Statuses with no turn in progress and nothing queued.
const ARCHIVABLE: &[&str] = &["idle", "failed", "stopped", "usage_limit", "done"];

const HOUR: i64 = 3_600_000;
/// A task that finished this recently is left alone: someone may still be reading it.
pub const SETTLE_MS: i64 = HOUR;
/// Failed, stopped or out-of-usage tasks untouched this long are suggested.
pub const FAILED_AFTER_MS: i64 = 6 * HOUR;
/// Finished work that automatic handoffs track but never reviewed in this long.
pub const UNREVIEWED_AFTER_MS: i64 = 24 * HOUR;

pub fn init(c: &Connection) -> Result<()> {
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS archived_threads(
            thread_id TEXT PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE,
            archived_at INTEGER NOT NULL, reason TEXT
        );
        -- A task that runs again (a message, a resume, a relaunch) comes back on the board.
        CREATE TRIGGER IF NOT EXISTS archived_thread_runs_again AFTER UPDATE OF status ON threads
        WHEN NEW.status NOT IN ('idle','failed','stopped','usage_limit','done')
        BEGIN DELETE FROM archived_threads WHERE thread_id=NEW.id; END;",
    )?;
    Ok(())
}

fn table(c: &Connection) -> Result<bool> {
    Ok(c.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='archived_threads')", [], |r| r.get(0))?)
}

pub fn is_archived(c: &Connection, thread: &str) -> bool {
    table(c).unwrap_or(false)
        && c.query_row("SELECT 1 FROM archived_threads WHERE thread_id=?", [thread], |_| Ok(()))
            .optional()
            .ok()
            .flatten()
            .is_some()
}

/// Archived thread ids, in one project or everywhere. Read-only.
pub fn archived(c: &Connection, project: Option<&str>) -> Result<HashSet<String>> {
    if !table(c)? {
        return Ok(HashSet::new());
    }
    let mut s = c.prepare(
        "SELECT a.thread_id FROM archived_threads a JOIN threads t ON t.id=a.thread_id WHERE ?1 IS NULL OR t.project_id=?1",
    )?;
    let ids = s.query_map([project], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    Ok(ids)
}

#[derive(Debug, Serialize, PartialEq)]
pub struct Outcome {
    pub archived: Vec<String>,
    /// Tasks left as they were, with why.
    pub skipped: Vec<(String, String)>,
}

/// Archive worker threads of `project`. Anything running, queued or waiting
/// for a cloud turn is skipped, never stopped.
pub fn archive(c: &Connection, project: &str, ids: &[String], reason: &str, now: i64) -> Result<Outcome> {
    init(c)?;
    let mut out = Outcome { archived: vec![], skipped: vec![] };
    for id in ids {
        let row: Option<(String, String, String)> = c
            .query_row("SELECT project_id,kind,status FROM threads WHERE id=?", [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()?;
        let why = match &row {
            None => Some("no such task"),
            Some((p, _, _)) if p != project => Some("in another project"),
            Some((_, k, _)) if k != "worker" => Some("not a worker task"),
            Some((_, _, s)) if !ARCHIVABLE.contains(&s.as_str()) => Some("still running or queued"),
            _ => None,
        };
        if let Some(why) = why {
            out.skipped.push((id.clone(), why.into()));
            continue;
        }
        // Checked and written together: a worker that starts in between is not archived.
        let n = c.execute(
            &format!(
                "INSERT OR IGNORE INTO archived_threads(thread_id,archived_at,reason)
                 SELECT id,?2,?3 FROM threads WHERE id=?1 AND status IN ({})",
                ARCHIVABLE.iter().map(|s| format!("'{s}'")).collect::<Vec<_>>().join(",")
            ),
            params![id, now, reason],
        )?;
        if n == 1 || is_archived(c, id) {
            out.archived.push(id.clone());
        } else {
            out.skipped.push((id.clone(), "started again".into()));
        }
    }
    Ok(out)
}

pub fn restore(c: &Connection, project: &str, ids: &[String]) -> Result<usize> {
    if !table(c)? {
        return Ok(0);
    }
    let mut n = 0;
    for id in ids {
        n += c.execute(
            "DELETE FROM archived_threads WHERE thread_id=?1 AND thread_id IN (SELECT id FROM threads WHERE project_id=?2)",
            params![id, project],
        )?;
    }
    Ok(n)
}

#[derive(Debug, Serialize)]
pub struct Candidate {
    pub id: String,
    pub number: i64,
    pub title: String,
    pub stage: &'static str,
    /// Plain-language reason it looks stale.
    pub reason: String,
    pub idle_ms: i64,
    pub branch: Option<String>,
    pub pr_url: Option<String>,
    /// Open tasks that wait on this one. Archiving does not release them.
    pub dependents: Vec<i64>,
}

fn age(t: &Task, now: i64) -> i64 {
    now.saturating_sub(t.updated_at.or(t.started_at).unwrap_or(0))
}

fn days(ms: i64) -> String {
    let h = ms / HOUR;
    if h < 48 { format!("{h} h") } else { format!("{} days", h / 24) }
}

/// Tasks that look stale, from a dashboard snapshot (archived tasks excluded).
pub fn stale(snap: &Snapshot, now: i64) -> Vec<Candidate> {
    let mut dependents: HashMap<&str, Vec<i64>> = HashMap::new();
    for t in snap.tasks.iter().filter(|t| !t.archived && t.status != "done") {
        for d in &t.dependencies {
            dependents.entry(d.as_str()).or_default().push(t.number);
        }
    }
    let mut out = vec![];
    // Only what `archive` would accept: never anything running, queued or in a cloud turn.
    for t in snap.tasks.iter().filter(|t| !t.archived && ARCHIVABLE.contains(&t.status.as_str())) {
        let idle = age(t, now);
        let error = t.error.as_deref().map(|e| e.lines().next().unwrap_or(e).to_owned());
        let reason = match t.stage {
            "unreviewed" | "finished" | "review_failed" if idle >= SETTLE_MS => {
                let what = match t.stage {
                    "finished" => "Read-only task finished",
                    "review_failed" => "Failed review",
                    _ => "Finished",
                };
                format!("{what} {} ago; {}", days(idle), t.untracked.as_deref().unwrap_or("nothing will pick it up"))
            }
            "failed" | "stopped" | "limited" if idle >= FAILED_AFTER_MS => {
                let what = match t.stage { "failed" => "Failed", "stopped" => "Stopped", _ => "Hit a usage limit" };
                match error {
                    Some(e) if !e.is_empty() => format!("{what} {} ago: {e}", days(idle)),
                    _ => format!("{what} {} ago", days(idle)),
                }
            }
            "awaiting_review" | "correcting" if idle >= UNREVIEWED_AFTER_MS => {
                format!("No progress for {}", days(idle))
            }
            _ => continue,
        };
        out.push(Candidate {
            id: t.id.clone(),
            number: t.number,
            title: t.title.clone(),
            stage: t.stage,
            reason,
            idle_ms: idle,
            branch: t.branch.clone(),
            pr_url: t.pr_url.clone(),
            dependents: dependents.get(t.id.as_str()).cloned().unwrap_or_default(),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backends::BackendKind;
    use crate::orchestration::dashboard::snapshot;
    use crate::store::{ProjectInput, Store};
    use serde_json::json;

    const DAY: i64 = 24 * HOUR;

    fn task(store: &Store, p: &str, a: &str, title: &str, profile: &str, status: &str, updated: i64) -> String {
        let id = store.create_thread(p, title, "do it", "claude", a, None, profile, "user").unwrap().id;
        store.conn().execute("UPDATE threads SET status=?, updated_at=? WHERE id=?", params![status, updated, id]).unwrap();
        id
    }

    #[test]
    fn untracked_finished_work_is_not_awaiting_review_and_can_be_archived() {
        let store = Store::in_memory().unwrap();
        let p = store.create_project(&ProjectInput { name: "Arc".into(), short: "ar".into(), ..Default::default() }).unwrap();
        let other = store.create_project(&ProjectInput { name: "Other".into(), short: "ot".into(), ..Default::default() }).unwrap();
        let a = store.add_account(BackendKind::Claude, "A", None).unwrap().id;
        let now = 10 * DAY;

        let old_edit = task(&store, &p.id, &a, "Old edit", "edit_in_worktree", "idle", now - 2 * DAY);
        let research = task(&store, &p.id, &a, "Research", "read_only", "idle", now - 2 * DAY);
        let tracked = task(&store, &p.id, &a, "Tracked", "edit_in_worktree", "idle", now - 2 * HOUR);
        let fresh = task(&store, &p.id, &a, "Fresh", "edit_in_worktree", "idle", now - 10 * 60_000);
        let failed = task(&store, &p.id, &a, "Failed", "edit_in_worktree", "failed", now - DAY);
        let running = task(&store, &p.id, &a, "Running", "edit_in_worktree", "working", now - 3 * DAY);
        let cloud = task(&store, &p.id, &a, "Claude web", "edit_in_worktree", "cloud_pending", now - 3 * DAY);
        let rejected = task(&store, &p.id, &a, "Rejected", "edit_in_worktree", "idle", now - 2 * DAY);
        let dependent = task(&store, &p.id, &a, "Dependent", "edit_in_worktree", "queued", now);
        let elsewhere = task(&store, &other.id, &a, "Elsewhere", "edit_in_worktree", "idle", now - 2 * DAY);
        store.conn().execute("UPDATE threads SET error='Routing blocked: unverified\nmore' WHERE id=?", [&failed]).unwrap();
        store.conn().execute("INSERT INTO orchestration_tasks(id,body) VALUES(?,?)", params![dependent, json!({"dependencies":[failed]}).to_string()]).unwrap();
        store.add_item(&rejected, "review", "Reviewer", "Missing test", Some(&json!({"passed":false,"commit":"abc"})), Some("failed"), None).unwrap();

        let before = "it started before automatic handoffs were on";
        let untracked: HashMap<String, &'static str> = [
            (old_edit.clone(), before),
            (research.clone(), "read-only tasks are not reviewed"),
            (fresh.clone(), before),
            (rejected.clone(), before),
        ]
        .into_iter()
        .collect();
        let snap = |s: &Store| snapshot(&s.conn(), &p.id, 3, "all", &untracked, now).unwrap();
        let s = snap(&store);
        let stage_of = |s: &Snapshot, id: &str| s.tasks.iter().find(|t| t.id == id).unwrap().stage;
        assert_eq!(stage_of(&s, &old_edit), "unreviewed");
        assert_eq!(stage_of(&s, &research), "finished");
        assert_eq!(stage_of(&s, &tracked), "awaiting_review");
        assert_eq!(stage_of(&s, &rejected), "review_failed", "nobody sends corrections to untracked work");
        assert_eq!(stage_of(&s, &cloud), "running", "a Claude web session is working in the cloud");
        store.add_item(&cloud, "review", "Reviewer", "Broken", Some(&json!({"passed":false,"commit":"c1"})), Some("failed"), None).unwrap();
        assert_eq!(stage_of(&snap(&store), &cloud), "correcting", "autopilot corrects it in the same session");
        assert!(s.summary.stages.get("awaiting_review") == Some(&1));

        let c = stale(&s, now);
        let ids: HashSet<&str> = c.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, HashSet::from([old_edit.as_str(), research.as_str(), failed.as_str(), rejected.as_str()]));
        let f = c.iter().find(|c| c.id == failed).unwrap();
        assert_eq!(f.reason, "Failed 24 h ago: Routing blocked: unverified");
        assert_eq!(f.dependents, vec![s.tasks.iter().find(|t| t.id == dependent).unwrap().number]);
        assert!(c.iter().find(|c| c.id == old_edit).unwrap().reason.ends_with(before));

        // Running, queued and cloud work is never archived; other projects are untouched.
        let all: Vec<String> = vec![old_edit.clone(), research.clone(), failed.clone(), running.clone(), cloud.clone(), dependent.clone(), elsewhere.clone()];
        let out = archive(&store.conn(), &p.id, &all, "user", now).unwrap();
        assert_eq!(out.archived, vec![old_edit.clone(), research.clone(), failed.clone()]);
        let skipped: HashMap<_, _> = out.skipped.into_iter().collect();
        assert_eq!(skipped[&running], "still running or queued");
        assert_eq!(skipped[&cloud], "still running or queued");
        assert_eq!(skipped[&elsewhere], "in another project");

        let s = snap(&store);
        assert_eq!(s.summary.archived, 3);
        assert_eq!(s.summary.total, 6);
        assert_eq!(s.summary.stages.get("unreviewed"), Some(&1), "only the one that just finished");
        assert!(s.tasks.iter().find(|t| t.id == failed).unwrap().archived);
        assert_eq!(stage_of(&s, &dependent), "blocked", "archiving is not done: dependents stay blocked");
        assert!(stale(&s, now).iter().all(|c| c.id == rejected));
        assert!(is_archived(&store.conn(), &research));

        // Nothing was deleted, and restoring puts it back.
        assert_eq!(store.thread(&failed).unwrap().status, "failed");
        assert_eq!(restore(&store.conn(), &other.id, &[failed.clone()]).unwrap(), 0, "only within its project");
        assert_eq!(restore(&store.conn(), &p.id, &[failed.clone()]).unwrap(), 1);
        assert!(!snap(&store).tasks.iter().find(|t| t.id == failed).unwrap().archived);

        // A task that runs again comes back by itself.
        store.conn().execute("UPDATE threads SET status='working' WHERE id=?", [&old_edit]).unwrap();
        assert!(!is_archived(&store.conn(), &old_edit));
        archive(&store.conn(), &p.id, &[failed.clone()], "user", now).unwrap();
        store.conn().execute("UPDATE threads SET status='queued' WHERE id=?", [&failed]).unwrap();
        assert!(!is_archived(&store.conn(), &failed), "a relaunched launch is visible again");
        assert!(archive(&store.conn(), &p.id, &[old_edit.clone()], "user", now).unwrap().archived.is_empty(), "not while it runs");
        store.conn().execute("UPDATE threads SET status='idle' WHERE id=?", [&old_edit]).unwrap();
        archive(&store.conn(), &p.id, &[old_edit.clone()], "user", now).unwrap();
        assert!(is_archived(&store.conn(), &old_edit));

        // Removing a thread removes its archive row.
        store.delete_thread(&research).unwrap();
        assert_eq!(archived(&store.conn(), None).unwrap(), HashSet::from([old_edit.clone()]));
    }
}
