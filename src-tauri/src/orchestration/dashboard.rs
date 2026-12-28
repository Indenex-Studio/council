//! Read-only snapshot of one project's orchestration, for the live dashboard.
//!
//! Everything here is derived on read from rows other modules own: threads,
//! task facts, review verdicts, the work queue and (when installed) the
//! autopilot's action log. It never writes, wakes or starts anything, so it is
//! safe to poll. Tables that a store may not have yet are optional.
use crate::projects::{computers::{place, Place}, status::RUNNING};
use anyhow::Result;
use rusqlite::{params, Connection};
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Debug, Serialize, PartialEq)]
pub struct Verdict {
    pub passed: bool,
    pub commit: Option<String>,
    pub summary: String,
    pub by_thread: Option<String>,
    pub at: i64,
}

#[derive(Debug, Serialize)]
pub struct Task {
    pub id: String,
    pub number: i64,
    pub title: String,
    /// The worker's own status, as the CLI event stream left it.
    pub status: String,
    /// Where the task sits in the orchestration lifecycle (see `stage`).
    pub stage: &'static str,
    pub backend: String,
    pub model: Option<String>,
    pub cloud: bool,
    pub task_kind: Option<String>,
    pub priority: Option<i64>,
    pub review_of: Option<String>,
    pub dependencies: Vec<String>,
    /// Hidden from the board by the user (see `archive`). Not counted in the summary.
    pub archived: bool,
    /// Why automatic handoffs will not review this finished task, when they won't.
    pub untracked: Option<String>,
    /// Dependencies that are not done yet.
    pub blocked_by: Vec<String>,
    /// Reviewer threads assigned to this implementation.
    pub reviewers: Vec<String>,
    pub queue_phase: Option<String>,
    pub attempts: i64,
    pub started_at: Option<i64>,
    pub updated_at: Option<i64>,
    pub last_activity: Option<String>,
    pub error: Option<String>,
    pub branch: Option<String>,
    pub pr_url: Option<String>,
    pub latest_review: Option<Verdict>,
    pub reviews_passed: i64,
    pub reviews_failed: i64,
    /// Ready to start (every dependency done) but not running: since when.
    pub ready_since: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct Edge {
    pub from: String,
    pub to: String,
    /// "dependency": `to` waits for `from`. "review": `from` reviews `to`.
    pub kind: &'static str,
}

#[derive(Debug, Serialize)]
pub struct Seat {
    pub kind: String,
    pub status: String,
    pub backend: String,
    pub updated_at: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct Action {
    pub thread_id: String,
    pub action: String,
    pub sha: String,
    pub detail: Option<String>,
    pub at: i64,
}

#[derive(Debug, Default, Serialize)]
pub struct Summary {
    pub total: usize,
    pub stages: BTreeMap<&'static str, usize>,
    /// This project's workers that are running now (local and cloud).
    pub running: usize,
    /// Workers running on this computer across every project. They share its `max_workers`.
    pub local_running_all: usize,
    pub max_workers: u32,
    /// This computer's slots free right now, across every project.
    pub free_slots: usize,
    /// Ready tasks that could use a free slot but are not running.
    pub idle_ready: usize,
    pub oldest_ready_ms: Option<i64>,
    pub reviews_passed: i64,
    pub reviews_failed: i64,
    /// Implementations whose latest verdict failed and that are not done.
    pub awaiting_correction: usize,
    pub retries: i64,
    /// Archived tasks, left out of every other count.
    pub archived: usize,
}

#[derive(Debug, Serialize)]
pub struct Snapshot {
    pub project_id: String,
    pub generated_at: i64,
    pub auto_approve: String,
    pub summary: Summary,
    pub tasks: Vec<Task>,
    pub edges: Vec<Edge>,
    pub seats: Vec<Seat>,
    /// Newest first, when the autopilot's log is installed.
    pub actions: Vec<Action>,
}

/// Lifecycle stage from the worker status and what orchestration knows about it.
///
/// A finished task is only "awaiting review" when automatic handoffs will actually review it.
/// `untracked` says why they won't; such a task is "unreviewed" (or "finished" for read-only
/// work, which has nothing to review) instead of waiting forever for a review that never comes.
fn stage(status: &str, blocked: bool, review_of: bool, reviewers_active: bool, latest: Option<&Verdict>, untracked: bool, read_only: bool) -> &'static str {
    match status {
        "done" => "done",
        "failed" => "failed",
        "stopped" => "stopped",
        "usage_limit" => "limited",
        "waiting_for_you" => "needs_you",
        "starting" | "working" => if review_of { "reviewing" } else { "running" },
        // A Claude Code web session keeps this status while it works and while autopilot
        // reviews and corrects its pushed head.
        "cloud_pending" if review_of => "reviewing",
        "cloud_pending" if latest.is_some_and(|v| !v.passed) => "correcting",
        "cloud_pending" if reviewers_active => "in_review",
        "cloud_pending" => "running",
        "queued" if blocked => "blocked",
        "queued" => "ready",
        // A finished turn: where the result stands.
        _ if review_of => "reviewed",
        _ if latest.is_some_and(|v| !v.passed) => if untracked { "review_failed" } else { "correcting" },
        _ if reviewers_active => "in_review",
        _ if latest.is_some_and(|v| v.passed) => "verified",
        _ if untracked && read_only => "finished",
        _ if untracked => "unreviewed",
        _ => "awaiting_review",
    }
}

fn has_table(db: &Connection, name: &str) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?)",
        [name],
        |r| r.get(0),
    )?)
}

/// A worker's computer from its saved address, or else its folder, as the database has them.
fn place_of(cloud: bool, host: Option<String>, folder: Option<String>) -> Place {
    if cloud { Place::Cloud } else { place(host.as_deref(), folder.as_deref(), &[]) }
}

/// `max_workers` and `auto_approve` come from settings, which the database does not hold.
/// `untracked` maps finished workers that automatic handoffs won't review to why (see
/// `autopilot::untracked`); a worker missing from it is tracked.
pub fn snapshot(db: &Connection, project: &str, max_workers: u32, auto_approve: &str, untracked: &HashMap<String, &'static str>, now: i64) -> Result<Snapshot> {
    struct Row {
        id: String,
        number: i64,
        title: String,
        status: String,
        backend: String,
        model: Option<String>,
        cloud: bool,
        kind: String,
        profile: String,
        place: Place,
        started_at: Option<i64>,
        updated_at: Option<i64>,
        last_activity: Option<String>,
        error: Option<String>,
        branch: Option<String>,
        pr_url: Option<String>,
        facts: Value,
        attempts: i64,
    }
    let rows = db
        .prepare(
            "SELECT t.id,t.number,t.title,t.status,t.backend,t.model,t.cloud,t.kind,t.started_at,
                    t.updated_at,t.last_activity,t.error,t.branch,t.pr_url,f.body,COALESCE(f.attempts,0),t.profile,t.worktree_path,d.host
             FROM threads t LEFT JOIN orchestration_tasks f ON f.id=t.id
             LEFT JOIN worker_devices d ON d.thread_id=t.id
             WHERE t.project_id=? ORDER BY t.number, t.rowid",
        )?
        .query_map([project], |r| {
            let body: Option<String> = r.get(14)?;
            Ok(Row {
                id: r.get(0)?,
                number: r.get(1)?,
                title: r.get(2)?,
                status: r.get(3)?,
                backend: r.get(4)?,
                model: r.get(5)?,
                cloud: r.get(6)?,
                kind: r.get(7)?,
                started_at: r.get(8)?,
                updated_at: r.get(9)?,
                last_activity: r.get(10)?,
                error: r.get(11)?,
                branch: r.get(12)?,
                pr_url: r.get(13)?,
                // A malformed body reads as no facts rather than failing the page.
                facts: body.and_then(|b| serde_json::from_str(&b).ok()).unwrap_or(Value::Null),
                attempts: r.get(15)?,
                profile: r.get(16)?,
                place: place_of(r.get(6)?, r.get(18)?, r.get(17)?),
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    // Each computer has its own slots, shared by every project that uses it.
    let mut busy: HashMap<Place, usize> = HashMap::new();
    let local = db
        .prepare(&format!(
            "SELECT d.host,t.worktree_path FROM threads t LEFT JOIN worker_devices d ON d.thread_id=t.id
             WHERE t.kind='worker' AND t.cloud=0 AND t.status IN ({})",
            RUNNING.iter().map(|s| format!("'{s}'")).collect::<Vec<_>>().join(",")
        ))?
        .query_map([], |r| Ok(place_of(false, r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for place in local {
        *busy.entry(place).or_default() += 1;
    }
    let local_running_all = busy.get(&Place::Here).copied().unwrap_or(0);

    let phases: HashMap<String, String> = if has_table(db, "optimization_work_queue")? {
        db.prepare("SELECT id,phase FROM optimization_work_queue WHERE project=?")?
            .query_map([project], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?
    } else {
        HashMap::new()
    };

    let mut seats = Vec::new();
    let workers: Vec<&Row> = rows
        .iter()
        .filter(|r| {
            if r.kind == "worker" {
                return true;
            }
            seats.push(Seat { kind: r.kind.clone(), status: r.status.clone(), backend: r.backend.clone(), updated_at: r.updated_at });
            false
        })
        .collect();
    let by_id: HashMap<&str, &Row> = workers.iter().map(|r| (r.id.as_str(), *r)).collect();
    let ids = |v: &Value| -> Vec<String> {
        v.as_array()
            .map(|a| a.iter().filter_map(|d| d.as_str().map(str::to_owned)).collect())
            .unwrap_or_default()
    };

    let mut reviewers: HashMap<&str, Vec<&Row>> = HashMap::new();
    for r in &workers {
        if let Some(target) = r.facts["review_of"].as_str() {
            if let Some(t) = by_id.get(target) {
                reviewers.entry(t.id.as_str()).or_default().push(r);
            }
        }
    }

    let archived = super::archive::archived(db, Some(project))?;
    let mut review_stmt = db.prepare(
        "SELECT data,status,created_at,text FROM thread_items WHERE thread_id=? AND kind='review' ORDER BY rowid",
    )?;
    let mut edges = Vec::new();
    let mut summary = Summary { max_workers, local_running_all, ..Default::default() };
    let mut tasks = Vec::with_capacity(workers.len());
    for r in &workers {
        let dependencies = ids(&r.facts["dependencies"]);
        let blocked_by: Vec<String> = dependencies
            .iter()
            .filter(|d| by_id.get(d.as_str()).map_or(true, |t| t.status != "done"))
            .cloned()
            .collect();
        for d in &dependencies {
            edges.push(Edge { from: d.clone(), to: r.id.clone(), kind: "dependency" });
        }
        let review_of = r.facts["review_of"].as_str().filter(|t| by_id.contains_key(t)).map(str::to_owned);
        if let Some(t) = &review_of {
            edges.push(Edge { from: r.id.clone(), to: t.clone(), kind: "review" });
        }

        let (mut passed, mut failed, mut latest) = (0, 0, None);
        for v in review_stmt.query_map([&r.id], |x| {
            Ok((x.get::<_, Option<String>>(0)?, x.get::<_, Option<String>>(1)?, x.get::<_, i64>(2)?, x.get::<_, String>(3)?))
        })? {
            let (data, status, at, text) = v?;
            let d: Value = data.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(Value::Null);
            if d["invalidated"] == true {
                continue;
            }
            let ok = d["passed"] == true && status.as_deref() != Some("failed");
            if ok { passed += 1 } else { failed += 1 }
            latest = Some(Verdict {
                passed: ok,
                commit: d["commit"].as_str().map(str::to_owned),
                // record_review stores the summary as the item text.
                summary: text,
                by_thread: d["by_thread"].as_str().map(str::to_owned),
                at,
            });
        }

        let mine = reviewers.get(r.id.as_str()).map(Vec::as_slice).unwrap_or_default();
        let reviewers_active = mine.iter().any(|x| matches!(x.status.as_str(), "queued" | "starting" | "working" | "waiting_for_you"));
        let why = untracked.get(&r.id).copied();
        let st = stage(&r.status, !blocked_by.is_empty(), review_of.is_some(), reviewers_active, latest.as_ref(), why.is_some(), r.profile == "read_only");
        let is_archived = archived.contains(&r.id);
        // The later of when the last prerequisite finished and when the task
        // itself was queued: a task made after its prerequisites waits from then.
        let ready_since = (st == "ready").then(|| {
            dependencies
                .iter()
                .filter_map(|d| by_id.get(d.as_str()).and_then(|t| t.updated_at))
                .chain(r.updated_at)
                .max()
                .unwrap_or(now)
        });

        if is_archived {
            summary.archived += 1;
        }
        summary.total += usize::from(!is_archived);
        if !is_archived {
            *summary.stages.entry(st).or_default() += 1;
            if RUNNING.contains(&r.status.as_str()) {
                summary.running += 1;
            }
            if st == "correcting" {
                summary.awaiting_correction += 1;
            }
            summary.reviews_passed += passed;
            summary.reviews_failed += failed;
            summary.retries += r.attempts;
        }
        if let Some(s) = ready_since {
            summary.oldest_ready_ms = summary.oldest_ready_ms.max(Some(now.saturating_sub(s)));
        }

        tasks.push(Task {
            id: r.id.clone(),
            number: r.number,
            title: r.title.clone(),
            status: r.status.clone(),
            stage: st,
            backend: r.backend.clone(),
            model: r.model.clone(),
            cloud: r.cloud,
            task_kind: r.facts["task_kind"].as_str().map(str::to_owned),
            priority: r.facts["priority"].as_i64(),
            review_of,
            archived: is_archived,
            untracked: why.map(str::to_owned),
            dependencies,
            blocked_by,
            reviewers: mine.iter().map(|x| x.id.clone()).collect(),
            queue_phase: phases.get(&r.id).cloned(),
            attempts: r.attempts,
            started_at: r.started_at,
            updated_at: r.updated_at,
            last_activity: r.last_activity.clone(),
            error: r.error.clone(),
            branch: r.branch.clone(),
            pr_url: r.pr_url.clone(),
            latest_review: latest,
            reviews_passed: passed,
            reviews_failed: failed,
            ready_since,
        });
    }
    summary.free_slots = (max_workers as usize).saturating_sub(local_running_all);
    let mut ready: HashMap<&Place, usize> = HashMap::new();
    for t in tasks.iter().filter(|t| t.stage == "ready") {
        *ready.entry(&by_id[t.id.as_str()].place).or_default() += 1;
    }
    summary.idle_ready = ready
        .into_iter()
        .map(|(place, n)| match place {
            Place::Cloud => n,
            _ => n.min((max_workers as usize).saturating_sub(busy.get(place).copied().unwrap_or(0))),
        })
        .sum();

    let actions = if has_table(db, "autopilot_actions")? {
        let known: HashSet<&str> = by_id.keys().copied().collect();
        db.prepare(
            "SELECT a.thread_id,a.action,a.sha,a.detail,a.created_at FROM autopilot_actions a
             JOIN threads t ON t.id=a.thread_id WHERE t.project_id=? AND a.action NOT IN ('read','heard','files','messaged','held-files') ORDER BY a.created_at DESC LIMIT 50",
        )?
        .query_map(params![project], |r| {
            Ok(Action { thread_id: r.get(0)?, action: r.get(1)?, sha: r.get(2)?, detail: r.get(3)?, at: r.get(4)? })
        })?
        .filter(|a| a.as_ref().map_or(true, |a| known.contains(a.thread_id.as_str())))
        .collect::<rusqlite::Result<_>>()?
    } else {
        Vec::new()
    };

    Ok(Snapshot {
        project_id: project.to_owned(),
        generated_at: now,
        auto_approve: auto_approve.to_owned(),
        summary,
        tasks,
        edges,
        seats,
        actions,
    })
}

/// The project must exist. Unknown ids are an error, not an empty page.
pub fn for_project(st: &crate::state::AppState, project: &str) -> Result<Snapshot> {
    st.store.project(project)?;
    let settings = st.settings();
    let since = crate::projects::autopilot::handoffs_since(st);
    let untracked = st
        .store
        .threads(Some(project))?
        .iter()
        .filter(|t| t.kind == "worker")
        .filter_map(|t| Some((t.id.clone(), crate::projects::autopilot::untracked(t, since)?)))
        .collect();
    snapshot(&st.store.conn(), project, settings.max_workers, &settings.auto_approve, &untracked, crate::store::now_ms())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backends::BackendKind;
    use crate::store::{ProjectInput, Store};
    use serde_json::json;

    fn task(store: &Store, p: &str, a: &str, title: &str, profile: &str) -> String {
        store.create_thread(p, title, "do it", "claude", a, None, profile, "user").unwrap().id
    }

    fn facts(store: &Store, id: &str, v: Value) {
        store.conn().execute("INSERT OR REPLACE INTO orchestration_tasks(id,body) VALUES(?,?)", params![id, v.to_string()]).unwrap();
    }

    fn status(store: &Store, id: &str, s: &str) {
        store.conn().execute("UPDATE threads SET status=? WHERE id=?", params![s, id]).unwrap();
    }

    #[test]
    fn lifecycle_stages_edges_and_counts() {
        let store = Store::in_memory().unwrap();
        let p = store.create_project(&ProjectInput { name: "Dash".into(), short: "da".into(), ..Default::default() }).unwrap();
        let other = store.create_project(&ProjectInput { name: "Other".into(), short: "ot".into(), ..Default::default() }).unwrap();
        let a = store.add_account(BackendKind::Claude, "A", None).unwrap().id;

        let base = task(&store, &p.id, &a, "Base", "edit_in_worktree");
        let next = task(&store, &p.id, &a, "Next", "edit_in_worktree");
        let free = task(&store, &p.id, &a, "Free", "edit_in_worktree");
        let review = task(&store, &p.id, &a, "Review base", "read_only");
        let elsewhere = task(&store, &other.id, &a, "Elsewhere", "edit_in_worktree");
        facts(&store, &next, json!({"dependencies":[base]}));
        facts(&store, &review, json!({"review_of":base,"task_kind":"review"}));
        assert_eq!(store.review_targets().unwrap(), HashMap::from([(review.clone(), base.clone())]), "the thread lists tag reviewers by this");
        status(&store, &base, "idle");
        status(&store, &next, "queued");
        status(&store, &free, "queued");
        status(&store, &review, "working");
        status(&store, &elsewhere, "working");
        store.add_item(&base, "review", "Reviewer", "Missing test", Some(&json!({"passed":false,"commit":"abc","by_thread":review})), Some("failed"), None).unwrap();

        let s = snapshot(&store.conn(), &p.id, 3, "all", &HashMap::new(), 1_000).unwrap();
        let stage_of = |id: &str| s.tasks.iter().find(|t| t.id == id).unwrap().stage;
        assert_eq!(stage_of(&base), "correcting", "a failed verdict outranks an active reviewer");
        assert_eq!(stage_of(&next), "blocked");
        assert_eq!(stage_of(&free), "ready");
        assert_eq!(stage_of(&review), "reviewing");
        assert!(s.tasks.iter().all(|t| t.id != elsewhere), "only this project's tasks");
        assert_eq!(s.auto_approve, "all");
        assert_eq!(s.edges.len(), 2);
        assert!(s.edges.iter().any(|e| e.kind == "dependency" && e.from == base && e.to == next));
        assert!(s.edges.iter().any(|e| e.kind == "review" && e.from == review && e.to == base));
        let b = s.tasks.iter().find(|t| t.id == base).unwrap();
        assert_eq!((b.reviews_failed, b.reviews_passed, b.reviewers.clone()), (1, 0, vec![review.clone()]));
        assert_eq!(b.latest_review.as_ref().unwrap().summary, "Missing test");
        assert_eq!(s.summary.running, 1);
        assert_eq!(s.summary.local_running_all, 2, "slots are shared across projects");
        assert_eq!((s.summary.free_slots, s.summary.idle_ready), (1, 1));
        // The other project's worker is on another computer, which has slots of its own.
        let folder = |id: &str, f: &str| store.conn().execute("UPDATE threads SET worktree_path=? WHERE id=?", params![f, id]).unwrap();
        folder(&elsewhere, "@laptop:~/x");
        let read = |max| snapshot(&store.conn(), &p.id, max, "all", &HashMap::new(), 1_000).unwrap().summary;
        assert_eq!((read(1).local_running_all, read(1).free_slots, read(1).idle_ready), (1, 0, 0));
        folder(&free, "@studio:~/x");
        assert_eq!((read(1).free_slots, read(1).idle_ready), (0, 1), "ready work can use the studio's free slot");
        folder(&free, "/work");
        folder(&elsewhere, "/work");
        assert_eq!(s.summary.awaiting_correction, 1);

        // Correction passes review, the base is marked done, and its dependent is released.
        store.add_item(&base, "review", "Reviewer", "Good", Some(&json!({"passed":true,"commit":"def","by_thread":review})), Some("passed"), None).unwrap();
        status(&store, &review, "idle");
        let s = snapshot(&store.conn(), &p.id, 3, "all", &HashMap::new(), 2_000).unwrap();
        assert_eq!(s.tasks.iter().find(|t| t.id == base).unwrap().stage, "verified");
        status(&store, &base, "done");
        let s = snapshot(&store.conn(), &p.id, 3, "all", &HashMap::new(), 3_000).unwrap();
        let n = s.tasks.iter().find(|t| t.id == next).unwrap();
        assert_eq!((n.stage, n.blocked_by.len()), ("ready", 0));
        assert!(n.ready_since.is_some());

        // Queued long after its prerequisite finished: it waits from its own queueing.
        let late = task(&store, &p.id, &a, "Late", "edit_in_worktree");
        facts(&store, &late, json!({"dependencies":[base]}));
        store.conn().execute("UPDATE threads SET updated_at=10 WHERE id=?", [&base]).unwrap();
        store.conn().execute("UPDATE threads SET status='queued', updated_at=2500 WHERE id=?", [&late]).unwrap();
        let s4 = snapshot(&store.conn(), &p.id, 3, "all", &HashMap::new(), 3_000).unwrap();
        assert_eq!(s4.tasks.iter().find(|t| t.id == late).unwrap().ready_since, Some(2_500));
        assert_eq!(s.summary.stages.get("ready"), Some(&2));
    }

    #[test]
    fn read_only_and_tolerates_bad_facts() {
        let store = Store::in_memory().unwrap();
        let p = store.create_project(&ProjectInput { name: "Dash".into(), short: "da".into(), ..Default::default() }).unwrap();
        let a = store.add_account(BackendKind::Claude, "A", None).unwrap().id;
        let t = task(&store, &p.id, &a, "T", "edit_in_worktree");
        store.conn().execute("INSERT INTO orchestration_tasks(id,body) VALUES(?,'{')", [&t]).unwrap();
        let before = store.change_count();
        let s = snapshot(&store.conn(), &p.id, 3, "reads", &HashMap::new(), 0).unwrap();
        assert_eq!(s.tasks.len(), 1);
        assert_eq!(before, store.change_count());
    }
}
