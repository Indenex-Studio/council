//! One worker owns a deliverable from the assignment to its pull request (Settings → Workers →
//! "One worker owns each deliverable").
//!
//! This module keeps what has to survive a restart, a lost context or a replaced session: whether
//! the owner said it is ready and at which commit, the numbered review findings, the parts others
//! do for it, evidence, and what happened when. The lifecycle itself stays in `autopilot`, which
//! asks here. Only workers that the coordinator started while the setting was on are enrolled:
//! everything else goes the classic way, also after the setting is turned off.
//!
//! The tables are additive, and an older Council ignores them. The objective, the acceptance
//! criteria and the user's answers already have a place of their own (the thread, its task facts
//! and `decisions`), so they are read from there and never copied.
use super::{status::RUNNING, Thread};
use crate::state::AppState;
use crate::store::{now_ms, Item, Store};
use anyhow::{bail, ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

pub(crate) fn init(c: &Connection) -> Result<()> {
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS deliveries(
            thread_id TEXT PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE,
            created_at INTEGER NOT NULL, ready_sha TEXT, ready_at INTEGER);
         CREATE TABLE IF NOT EXISTS delivery_log(
            seq INTEGER PRIMARY KEY AUTOINCREMENT,
            thread_id TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
            at INTEGER NOT NULL, kind TEXT NOT NULL, sha TEXT, body TEXT NOT NULL DEFAULT '{}');
         CREATE INDEX IF NOT EXISTS delivery_log_thread ON delivery_log(thread_id, kind);
         CREATE TABLE IF NOT EXISTS review_findings(
            thread_id TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
            number INTEGER NOT NULL, origin TEXT NOT NULL, sha TEXT NOT NULL, reviewer TEXT NOT NULL,
            problem TEXT NOT NULL, steps TEXT NOT NULL, acceptance TEXT NOT NULL, evidence TEXT NOT NULL,
            status TEXT NOT NULL DEFAULT 'open', created_at INTEGER NOT NULL,
            closed_sha TEXT, closed_by TEXT, closed_at INTEGER, PRIMARY KEY(thread_id, number));
         CREATE TABLE IF NOT EXISTS review_rounds(
            reviewer_id TEXT PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE,
            thread_id TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
            sha TEXT NOT NULL, mode TEXT NOT NULL, since_sha TEXT, created_at INTEGER NOT NULL);
         CREATE INDEX IF NOT EXISTS review_rounds_thread ON review_rounds(thread_id, sha);
         CREATE TABLE IF NOT EXISTS delivery_parts(
            thread_id TEXT PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE,
            owner_id TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
            output TEXT NOT NULL, reason TEXT NOT NULL, state TEXT NOT NULL DEFAULT 'working',
            sha TEXT, updated_at INTEGER NOT NULL);
         CREATE TABLE IF NOT EXISTS delivery_scope(
            thread_id TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
            path TEXT NOT NULL, kind TEXT NOT NULL, PRIMARY KEY(thread_id, path, kind));
         CREATE TABLE IF NOT EXISTS spawn_requests(
            project_id TEXT NOT NULL, key TEXT NOT NULL, thread_id TEXT, created_at INTEGER NOT NULL,
            PRIMARY KEY(project_id, key));",
    )?;
    Ok(())
}

pub(crate) fn on(st: &AppState) -> bool {
    st.settings().single_owner
}

/// Enrol a new worker, from what `spawn_worker` was asked. One transaction, before any launch.
pub(crate) fn enrol(store: &Store, t: &Thread, v: &Value) -> Result<()> {
    let mut c = store.conn();
    let tx = c.transaction()?;
    let now = now_ms();
    if let Some(key) = v["request"].as_str() {
        tx.execute("UPDATE spawn_requests SET thread_id=?3 WHERE project_id=?1 AND key=?2", params![t.project_id, key, t.id])?;
    }
    if v["enrol"] == true {
        tx.execute("INSERT OR IGNORE INTO deliveries(thread_id,created_at) VALUES(?1,?2)", params![t.id, now])?;
        tx.execute("INSERT INTO delivery_log(thread_id,at,kind) VALUES(?1,?2,'requested')", params![t.id, now])?;
        for path in v["scope"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            tx.execute("INSERT OR IGNORE INTO delivery_scope VALUES(?1,?2,'allowed')", params![t.id, path])?;
        }
    }
    super::leads::enrol(&tx, t, v)?;
    if let Some(owner) = v["part_of"].as_str() {
        tx.execute(
            "INSERT INTO delivery_parts(thread_id,owner_id,output,reason,updated_at) VALUES(?1,?2,?3,?4,?5)",
            params![t.id, owner, v["output"].as_str(), v["why_parallel"].as_str(), now],
        )?;
    }
    if let Some(r) = v.get("review").filter(|r| r.is_object()) {
        tx.execute(
            "INSERT INTO review_rounds VALUES(?1,?2,?3,?4,?5,?6)",
            params![t.id, r["target"].as_str(), r["sha"].as_str(), r["mode"].as_str(), r["since"].as_str(), now],
        )?;
        tx.execute("INSERT INTO delivery_log(thread_id,at,kind,sha,body) SELECT ?1,?2,'review_started',?3,?4 WHERE EXISTS(SELECT 1 FROM deliveries WHERE thread_id=?1)",
            params![r["target"].as_str(), now, r["sha"].as_str(), json!({"reviewer": t.id, "mode": r["mode"]}).to_string()])?;
    }
    tx.commit()?;
    Ok(())
}

pub(crate) fn enrolled(store: &Store, thread: &str) -> Result<bool> {
    Ok(store.conn().query_row("SELECT EXISTS(SELECT 1 FROM deliveries WHERE thread_id=?1)", [thread], |r| r.get(0))?)
}

// ---- what happened when --------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub(crate) struct Event {
    pub at: i64,
    pub kind: String,
    pub sha: Option<String>,
    pub body: Value,
}

/// Note a milestone of an enrolled worker. Local records only, and never in the way of the work.
pub(crate) fn log(store: &Store, thread: &str, kind: &str, sha: Option<&str>, body: Value) {
    let done = store.conn().execute(
        "INSERT INTO delivery_log(thread_id,at,kind,sha,body) SELECT ?1,?2,?3,?4,?5 WHERE EXISTS(SELECT 1 FROM deliveries WHERE thread_id=?1)",
        params![thread, now_ms(), kind, sha, body.to_string()],
    );
    if let Err(e) = done {
        eprintln!("council: couldn't record {kind} of thread {thread}: {e}");
    }
}

pub(crate) fn events(store: &Store, thread: &str) -> Result<Vec<Event>> {
    let c = store.conn();
    let mut q = c.prepare("SELECT at,kind,sha,body FROM delivery_log WHERE thread_id=?1 ORDER BY seq")?;
    let rows = q.query_map([thread], |r| {
        Ok(Event { at: r.get(0)?, kind: r.get(1)?, sha: r.get(2)?, body: serde_json::from_str(&r.get::<_, String>(3)?).unwrap_or_default() })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// A worker's status changed. Queue and run times are measured from these.
pub(crate) fn observe(store: &Store, t: &Thread, old: &str, new: &str) {
    if old != new && t.kind == "worker" {
        log(store, &t.id, "status", None, json!({"old": old, "new": new}));
    }
}

// ---- readiness -----------------------------------------------------------------------------------

/// The line a worker without Council's tools ends its message with.
pub(crate) const READY_PREFIX: &str = "COUNCIL_READY:";
pub(crate) const EVIDENCE_PREFIX: &str = "COUNCIL_EVIDENCE:";

pub(crate) fn full_sha(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The author says that this exact commit is finished. A later commit needs its own word.
pub(crate) fn mark_ready(store: &Store, t: &Thread, sha: &str, by: &str) -> Result<()> {
    ensure!(full_sha(sha), "Give the full 40-character commit SHA");
    let changed = store.conn().execute(
        "UPDATE deliveries SET ready_sha=?2, ready_at=?3 WHERE thread_id=?1 AND ready_sha IS NOT ?2",
        params![t.id, sha, now_ms()],
    )?;
    if changed == 1 {
        log(store, &t.id, "ready", Some(sha), json!({"by": by}));
    }
    Ok(())
}

pub(crate) fn ready_sha(store: &Store, thread: &str) -> Result<Option<String>> {
    Ok(store.conn().query_row("SELECT ready_sha FROM deliveries WHERE thread_id=?1", [thread], |r| r.get(0)).optional()?.flatten())
}

fn line<'a>(text: &'a str, prefix: &'a str) -> impl DoubleEndedIterator<Item = &'a str> {
    text.lines().filter_map(move |l| l.trim_start_matches(['-', '*', '`', ' ', '\t']).trim_end_matches(['`', ' ', '\r']).strip_prefix(prefix)).map(str::trim)
}

/// Whether this worker said that `head` is ready: through Council's tool, or at the end of its last
/// message. Only an exact SHA counts, so a checkpoint is never mistaken for finished work.
pub(crate) fn is_ready(store: &Store, t: &Thread, items: &[Item], head: &str) -> Result<bool> {
    if ready_sha(store, &t.id)?.as_deref() == Some(head) {
        return Ok(true);
    }
    let Some(last) = items.iter().rev().find(|i| i.kind == "assistant") else { return Ok(false) };
    record_evidence_lines(store, t, &last.text);
    if line(&last.text, READY_PREFIX).next_back().map(|s| s.trim_matches('`').to_ascii_lowercase()).as_deref() != Some(head) {
        return Ok(false);
    }
    mark_ready(store, t, head, "its last message")?;
    Ok(true)
}

/// Whether the last message called something ready, whatever the commit: Council made the commit
/// itself when it applied the worker's patch.
pub(crate) fn said_ready(items: &[Item]) -> bool {
    items.iter().rev().find(|i| i.kind == "assistant").is_some_and(|i| line(&i.text, READY_PREFIX).next().is_some())
}

// ---- evidence ------------------------------------------------------------------------------------

/// Save what a check did. Application and packaging evidence stay apart, and a check of any other
/// tree (an unchanged base, a patch container) is no evidence for this work.
pub(crate) fn record_evidence(store: &Store, t: &Thread, v: &Value) -> Result<Value> {
    let text = |k: &str| v[k].as_str().map(str::trim).filter(|s| !s.is_empty()).map(|s| s.chars().take(500).collect::<String>());
    let kind = text("kind").context("`kind` is required")?;
    ensure!(matches!(kind.as_str(), "build" | "test" | "proof" | "packaging"), "kind must be build, test, proof or packaging");
    let outcome = text("outcome").context("`outcome` is required")?;
    ensure!(matches!(outcome.as_str(), "passed" | "failed" | "incomplete"), "outcome must be passed, failed or incomplete");
    let commit = text("commit").filter(|c| full_sha(c)).context("`commit` must be the full SHA the check ran on")?;
    let command = text("command").context("`command` is required")?;
    let tree = text("tree").filter(|c| full_sha(c));
    ensure!(kind != "proof" || tree.is_some(), "A proof needs the tree it ran on (`git rev-parse <commit>^{{tree}}`)");
    let list = |k: &str| v[k].as_array().map(|a| a.iter().filter_map(Value::as_str).take(50).map(|s| s.chars().take(300).collect::<String>()).collect::<Vec<_>>()).unwrap_or_default();
    let (skips, failures) = (list("skipped"), list("failures"));
    ensure!(outcome != "passed" || failures.is_empty(), "A check with failures didn't pass");
    let row = json!({"kind": kind, "command": command, "outcome": outcome, "commit": commit, "tree": tree, "environment": text("environment"), "skipped": skips, "failures": failures});
    if !events(store, &t.id)?.iter().any(|e| e.kind == "evidence" && e.body == row) {
        log(store, &t.id, "evidence", Some(&commit), row.clone());
    }
    Ok(row)
}

pub(crate) fn record_evidence_lines(store: &Store, t: &Thread, text: &str) {
    for v in line(text, EVIDENCE_PREFIX).filter_map(|l| serde_json::from_str::<Value>(l).ok()) {
        if let Err(e) = record_evidence(store, t, &v) {
            eprintln!("council: thread {} gave unusable evidence: {e:#}", t.number);
        }
    }
}

// ---- files ---------------------------------------------------------------------------------------

/// Files added to a running worker's reservation. Kept apart from its task facts, whose exact text
/// identifies its queue entry.
pub(crate) fn extra_files(store: &Store, thread: &str) -> Result<Vec<String>> {
    scope(store, thread, "added")
}

pub(crate) fn scope(store: &Store, thread: &str, kind: &str) -> Result<Vec<String>> {
    let c = store.conn();
    let mut q = c.prepare("SELECT path FROM delivery_scope WHERE thread_id=?1 AND kind=?2 ORDER BY path")?;
    let rows = q.query_map([thread, kind], |r| r.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Let a worker write more files without restarting it. The owner may do so by itself only inside
/// the scope it was given; the coordinator decides about anything else. All or nothing, under the
/// locks that every start takes, so nobody else can get the files in between.
pub(crate) async fn expand(st: &AppState, t: &Thread, files: &[String], coordinator: bool) -> Result<Vec<String>> {
    use crate::orchestration::{dispatch, planner};
    let _queue = st.queue_lock.lock().await;
    let _workers = st.workers.lock().await;
    let now = st.store.thread(&t.id)?;
    ensure!(now.status != "done", "This worker is done");
    let facts = dispatch::facts(&st.store, &t.id)?;
    let own: Vec<String> = facts["files"].as_array().into_iter().flatten().filter_map(|f| f.as_str().map(String::from)).collect();
    if own.is_empty() {
        return Ok(vec![]); // It already reserves the whole project.
    }
    let mut wanted = vec![];
    for f in files {
        wanted.push(planner::reservable(f).filter(|p| p == f.trim_end_matches('/')).with_context(|| format!("{f:?} isn't a project-relative path"))?);
    }
    ensure!(!wanted.is_empty(), "Give at least one path");
    if !coordinator {
        let allowed = scope(&st.store, &t.id, "allowed")?;
        for w in &wanted {
            ensure!(own.iter().chain(&allowed).any(|a| planner::within(w, a)),
                "{w} is outside the scope this work was approved for. Say in your summary or with ask_user why you need it; the coordinator can add it");
        }
    }
    if let Some((peer, path)) = dispatch::writer_of(st, &now, &wanted)? {
        bail!("Thread {} \"{}\" is using {path}. Nothing was added. Go on with the rest and try again once it is finished", peer.number, peer.title);
    }
    let c = st.store.conn();
    for w in &wanted {
        c.execute("INSERT OR IGNORE INTO delivery_scope VALUES(?1,?2,'added')", params![t.id, w])?;
    }
    drop(c);
    log(&st.store, &t.id, "scope", None, json!({"added": wanted, "by": if coordinator { "coordinator" } else { "owner" }}));
    Ok(wanted)
}

// ---- parts ---------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub(crate) struct Part {
    pub thread_id: String,
    pub owner_id: String,
    pub output: String,
    pub reason: String,
    /// working, handed, integrated or dropped.
    pub state: String,
    pub sha: Option<String>,
}

impl Part {
    pub fn open(&self) -> bool {
        matches!(self.state.as_str(), "working" | "handed")
    }
}

fn parts_where(store: &Store, column: &str, id: &str) -> Result<Vec<Part>> {
    let c = store.conn();
    let mut q = c.prepare(&format!("SELECT thread_id,owner_id,output,reason,state,sha FROM delivery_parts WHERE {column}=?1 ORDER BY rowid"))?;
    let rows = q.query_map([id], |r| Ok(Part { thread_id: r.get(0)?, owner_id: r.get(1)?, output: r.get(2)?, reason: r.get(3)?, state: r.get(4)?, sha: r.get(5)? }))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// What this worker contributes to another one's deliverable, if it does.
pub(crate) fn part(store: &Store, thread: &str) -> Result<Option<Part>> {
    Ok(parts_where(store, "thread_id", thread)?.pop())
}

pub(crate) fn parts_of(store: &Store, owner: &str) -> Result<Vec<Part>> {
    parts_where(store, "owner_id", owner)
}

pub(crate) fn set_part(store: &Store, thread: &str, state: &str, sha: Option<&str>) -> Result<bool> {
    let Some(p) = part(store, thread)? else { return Ok(false) };
    let n = store.conn().execute(
        "UPDATE delivery_parts SET state=?2, sha=coalesce(?3,sha), updated_at=?4 WHERE thread_id=?1 AND (state<>?2 OR sha IS NOT coalesce(?3,sha))",
        params![thread, state, sha, now_ms()],
    )?;
    if n == 1 {
        log(store, &p.owner_id, "part", sha.or(p.sha.as_deref()), json!({"part": thread, "output": p.output, "state": state}));
    }
    Ok(n == 1)
}

// ---- asking for the same worker twice --------------------------------------------------------------

/// A claimed request that never got a thread: the start is still under way, or was cut off.
const REQUEST_STALE_MS: i64 = 10 * 60_000;

#[derive(Debug, PartialEq)]
pub(crate) enum Request {
    /// This caller starts the worker.
    Mine,
    /// It exists already.
    Existing(String),
}

/// A failed cloud launch that the provider was asked for and never confirmed.
const UNCONFIRMED: &str = "(status='failed' AND cloud=1 AND cloud_phase='sent' AND coalesce(trim(session_id),'')='' AND coalesce(error,'') NOT LIKE '%No prompt sent.%')";

pub(crate) fn unconfirmed(store: &Store, thread: &str) -> Result<bool> {
    Ok(store.conn().query_row(&format!("SELECT {UNCONFIRMED} FROM threads WHERE id=?1"), [thread], |r| r.get(0))?)
}

/// Claim one spawn request. A repeated one finds the first one's worker, also after a restart.
/// `named` is the caller's own ID and stands for good; otherwise only work that hasn't ended counts
/// as the same. One that stopped hasn't: a restart stops whatever ran, and its files are still there.
/// Neither has a cloud launch that was sent but never confirmed: its task may be running.
pub(crate) fn request(store: &Store, project: &str, key: &str, named: bool) -> Result<Request> {
    let mut c = store.conn();
    let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let now = now_ms();
    let found: Option<(Option<String>, i64)> = tx.query_row(
        "SELECT thread_id, created_at FROM spawn_requests WHERE project_id=?1 AND key=?2", [project, key], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
    let answer = match found {
        Some((Some(id), _)) => {
            let row: Option<(String, bool)> = tx.query_row(
                &format!("SELECT status, {UNCONFIRMED} FROM threads WHERE id=?1"), [&id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
            match row {
                Some((s, unconfirmed)) if named || unconfirmed || !matches!(s.as_str(), "done" | "failed") => Request::Existing(id),
                _ => Request::Mine,
            }
        }
        Some((None, at)) if now - at < REQUEST_STALE_MS => bail!("The same worker is being started right now. Check list_workers instead of asking again"),
        _ => Request::Mine,
    };
    if answer == Request::Mine {
        tx.execute("INSERT OR REPLACE INTO spawn_requests VALUES(?1,?2,NULL,?3)", params![project, key, now])?;
    }
    tx.commit()?;
    Ok(answer)
}

/// Whether a worker came of this request already.
pub(crate) fn requested(store: &Store, project: &str, key: &str) -> Result<bool> {
    Ok(store.conn().query_row("SELECT EXISTS(SELECT 1 FROM spawn_requests r JOIN threads t ON t.id=r.thread_id WHERE r.project_id=?1 AND r.key=?2)", [project, key], |r| r.get(0))?)
}

/// The start failed before there was a worker, so it may be asked for again.
pub(crate) fn forget_request(store: &Store, project: &str, key: &str) {
    let _ = store.conn().execute(
        "DELETE FROM spawn_requests WHERE project_id=?1 AND key=?2 AND (thread_id IS NULL OR thread_id NOT IN (SELECT id FROM threads))", [project, key]);
}

/// Requests of a Council that exited before their worker existed can't be under way any more.
pub(crate) fn restarted(store: &Store) {
    let _ = store.conn().execute("DELETE FROM spawn_requests WHERE thread_id IS NULL", []);
}

// ---- what a session is told ------------------------------------------------------------------------

/// Added to an enrolled worker's instructions on every start, so that a restarted or replaced
/// session has what Council knows and not only the original task.
pub(crate) fn brief(st: &AppState, t: &Thread) -> String {
    if t.profile == "read_only" || !enrolled(&st.store, &t.id).unwrap_or(false) {
        return String::new();
    }
    let part = part(&st.store, &t.id).ok().flatten();
    let mut s = String::from("\nOwnership:\n");
    match &part {
        Some(p) => {
            let owner = st.store.thread(&p.owner_id).ok();
            s.push_str(&format!(
                "- You contribute one part to thread {} \"{}\": {}. Do only that, in the files you were given. That thread takes your commits in and owns the pull request; yours gets none and no review of its own.\n",
                owner.as_ref().map_or(0, |o| o.number), owner.as_ref().map_or("", |o| o.title.as_str()), p.output));
        }
        None => s.push_str("- You own this deliverable from start to finish: design, code, tests, docs, review corrections and the state of its pull request. Decide routine questions yourself. Keep one branch that builds, with the real source in it, never a chain of patches for somebody else to assemble.\n"),
    }
    s.push_str("- While you edit, run only the tests for what you touch. Run the repository's full proof once, on the commit you hand in, where its rules let you. Say exactly what you ran, on which commit, and what was skipped or couldn't run.\n");
    if super::claude_cloud::applies(t) {
        s.push_str(&format!("- Checkpoints are not reviewed: only your finish line hands a commit in. Put one line `{EVIDENCE_PREFIX} {}` per check in that commit's message.\n", EVIDENCE_SHAPE));
    } else if t.cloud {
        s.push_str(&format!("- Checkpoints are not reviewed. When everything is finished and pushed, end your final message with the line `{READY_PREFIX} <full commit SHA>`. Leave it out when you stop for any other reason, such as a question. Above it, put one line `{EVIDENCE_PREFIX} {}` per check.\n", EVIDENCE_SHAPE));
    } else {
        s.push_str(&format!("- Checkpoints are not reviewed. When everything is finished and committed, call Council's `ready_for_review` tool, or end your final message with the line `{READY_PREFIX} <full commit SHA>`. Do neither when you stop for any other reason, such as a question. Record checks with `record_evidence`, and ask for more files with `expand_files`.\n"));
    }
    s.push_str(&standing(st, t));
    s
}

const EVIDENCE_SHAPE: &str = r#"{"kind":"test","command":"…","outcome":"passed","commit":"<full SHA>","environment":"…","skipped":[],"failures":[]}"#;

/// The saved record of a deliverable, or "" when there is nothing beyond the task yet.
pub(crate) fn standing(st: &AppState, t: &Thread) -> String {
    let mut s = String::new();
    let short = |sha: &str| sha.chars().take(12).collect::<String>();
    for f in findings(&st.store, &t.id).unwrap_or_default().iter().filter(|f| f.open()) {
        s.push_str(&format!("\n- Open finding {}", f.text()));
    }
    for p in parts_of(&st.store, &t.id).unwrap_or_default().iter().filter(|p| p.open()) {
        let n = st.store.thread(&p.thread_id).map_or(0, |t| t.number);
        s.push_str(&format!("\n- Part of thread {n}: {} ({}{})", p.output, p.state, p.sha.as_deref().map(|h| format!(" at {}", short(h))).unwrap_or_default()));
    }
    for d in st.store.decisions(&t.project_id).unwrap_or_default().iter().filter(|d| d.thread_id == t.id).filter_map(|d| Some((&d.question, d.answer.as_ref()?))) {
        s.push_str(&format!("\n- Decided: {:.300} → {:.300}", d.0, d.1));
    }
    let added = extra_files(&st.store, &t.id).unwrap_or_default();
    if !added.is_empty() {
        s.push_str(&format!("\n- Files added to your scope: {}", added.join(", ")));
    }
    let log = events(&st.store, &t.id).unwrap_or_default();
    for e in log.iter().rev().filter(|e| e.kind == "evidence").take(5) {
        s.push_str(&format!("\n- Checked at {}: `{}` {}", short(e.sha.as_deref().unwrap_or_default()), e.body["command"].as_str().unwrap_or_default(), e.body["outcome"].as_str().unwrap_or_default()));
    }
    if let Some(sha) = ready_sha(&st.store, &t.id).ok().flatten() {
        s.push_str(&format!("\n- Last handed in for review: {sha}"));
    }
    if s.is_empty() { s } else { format!("\nWhere this work stands (Council's record; it outlives sessions):{s}\n") }
}

// ---- review findings -------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub(crate) struct Finding {
    pub number: i64,
    /// review, regression, gate or missed.
    pub origin: String,
    pub sha: String,
    pub reviewer: String,
    pub problem: String,
    pub steps: String,
    pub acceptance: String,
    pub evidence: String,
    pub status: String,
}

impl Finding {
    pub fn open(&self) -> bool {
        self.status == "open"
    }

    pub fn id(&self) -> String {
        format!("F{}", self.number)
    }

    pub fn text(&self) -> String {
        let mut s = format!("{} (found at {}): {}", self.id(), self.sha.chars().take(8).collect::<String>(), self.problem);
        for (label, v) in [("Reproduce", &self.steps), ("Done when", &self.acceptance), ("Evidence", &self.evidence)] {
            if !v.is_empty() {
                s.push_str(&format!("\n  {label}: {v}"));
            }
        }
        s
    }
}

pub(crate) fn findings(store: &Store, thread: &str) -> Result<Vec<Finding>> {
    findings_in(&store.conn(), thread)
}

fn findings_in(c: &Connection, thread: &str) -> Result<Vec<Finding>> {
    let mut q = c.prepare("SELECT number,origin,sha,reviewer,problem,steps,acceptance,evidence,status FROM review_findings WHERE thread_id=?1 ORDER BY number")?;
    let rows = q.query_map([thread], |r| Ok(Finding {
        number: r.get(0)?, origin: r.get(1)?, sha: r.get(2)?, reviewer: r.get(3)?, problem: r.get(4)?,
        steps: r.get(5)?, acceptance: r.get(6)?, evidence: r.get(7)?, status: r.get(8)?,
    }))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// When each finding was recorded, by number.
pub(super) fn found_at(store: &Store, thread: &str) -> Result<std::collections::HashMap<i64, i64>> {
    let c = store.conn();
    let mut q = c.prepare("SELECT number,created_at FROM review_findings WHERE thread_id=?1")?;
    let rows = q.query_map([thread], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub(crate) fn open_ids(store: &Store, thread: &str) -> Result<Vec<String>> {
    Ok(findings(store, thread)?.iter().filter(|f| f.open()).map(Finding::id).collect())
}

/// What a review looks at: everything once per required account, after that only the open findings
/// and what the corrections changed.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Round {
    pub target: String,
    pub sha: String,
    pub focused: bool,
    pub since: Option<String>,
}

pub(crate) fn round(store: &Store, reviewer: &str) -> Result<Option<Round>> {
    Ok(store.conn().query_row("SELECT thread_id,sha,mode,since_sha FROM review_rounds WHERE reviewer_id=?1", [reviewer],
        |r| Ok(Round { target: r.get(0)?, sha: r.get(1)?, focused: r.get::<_, String>(2)? == "focused", since: r.get(3)? })).optional()?)
}

/// Every reviewer that was started for a round, with the worker it looks at.
pub(crate) fn round_targets(store: &Store) -> Result<Vec<(String, String)>> {
    let c = store.conn();
    let mut q = c.prepare("SELECT reviewer_id,thread_id FROM review_rounds")?;
    let rows = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Reviewers of this worker at `sha`, oldest first.
pub(crate) fn reviewers_at(store: &Store, thread: &str, sha: &str) -> Result<Vec<String>> {
    let c = store.conn();
    let mut q = c.prepare("SELECT reviewer_id FROM review_rounds WHERE thread_id=?1 AND sha=?2 ORDER BY rowid")?;
    let rows = q.query_map([thread, sha], |r| r.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The accounts that gave a verdict on this work, with the last commit each one looked at, and
/// whether it has read all of it once.
fn readers(items: &[Item]) -> Vec<(String, String, bool)> {
    let mut out: Vec<(String, String, bool)> = vec![];
    for d in items.iter().filter(|i| i.kind == "review").filter_map(|i| i.data.as_ref()).filter(|d| d["mode"].is_string()) {
        let who = d["by_account"].as_str().or(d["by_thread"].as_str()).unwrap_or_default();
        let whole = d["mode"] == "full" || out.iter().any(|(a, _, whole)| a == who && *whole);
        out.retain(|(a, ..)| a != who);
        out.push((who.into(), d["commit"].as_str().unwrap_or_default().into(), whole));
    }
    out
}

/// How many accounts have read all of this work.
pub(crate) fn whole_readers(items: &[Item]) -> usize {
    readers(items).iter().filter(|r| r.2).count()
}

/// Plan a review of `head` by each of these accounts. As many accounts as the work requires read all
/// of it, so an account is asked for a recheck only once it did that itself or enough others have.
pub(crate) fn plan_rounds(store: &Store, t: &Thread, head: &str, required: usize, accounts: &[&str]) -> Result<Vec<Value>> {
    let read = readers(&store.items_of(&t.id, "review")?);
    let mut missing = required.saturating_sub(read.iter().filter(|r| r.2).count());
    Ok(accounts.iter().map(|account| {
        let own = read.iter().find(|r| r.0 == *account);
        let whole = own.is_some_and(|r| r.2);
        // From the last commit it saw itself, or else the last one anybody did.
        let since = own.or(read.last()).map(|r| r.1.clone()).filter(|s| s != head);
        let focused = since.is_some() && (whole || missing == 0);
        if !focused && !whole {
            missing = missing.saturating_sub(1);
        }
        json!({"target": t.id, "sha": head, "mode": if focused { "focused" } else { "full" }, "since": if focused { since } else { None }})
    }).collect())
}

/// What the reviewer is asked to look at and how to answer, for the end of its task.
pub(crate) fn review_contract(store: &Store, t: &Thread, round: &Value, cloud: bool) -> Result<String> {
    let open: Vec<Finding> = findings(store, &t.id)?.into_iter().filter(Finding::open).collect();
    let mut s = String::from("\n\n");
    let since = round["since"].as_str().unwrap_or_default();
    if round["mode"] == "focused" {
        s.push_str(&format!(
            "This is a recheck. The whole change was already reviewed at {since}. Check each open finding below, and what the corrections in `git diff {since}..{}` could have broken. Don't review the rest again. If {since} isn't an ancestor of that commit, compare the two trees instead.\n\
             A recheck fails only for a finding below that is still open, for a regression that a correction caused (kind \"regression\"), for a problem in security, permissions, data integrity or publication that must not ship (kind \"gate\", with the reason in \"why\"), or for another defect of this change that the earlier review missed and that blocks it, such as a crash or a requirement that isn't met (kind \"missed\"). Anything else you notice is separate work: report it as unrelated and don't fail for it.\n",
            round["sha"].as_str().unwrap_or_default()));
    } else {
        s.push_str("This is the one full review of this change. Read all of it before you answer, and report every blocking problem at once: later rounds only check these findings and what their corrections touch. A pass has to say what you checked: an entry for each thing the task requires, with how you checked it and what you saw. Problems that this change neither causes nor needs are separate work: report them as unrelated and don't fail for them.\n");
    }
    if !open.is_empty() {
        s.push_str("\nOpen findings. Say for each whether it is resolved at this commit; a pass has to resolve them all:\n");
        for f in &open {
            s.push_str(&format!("- {}\n", f.text()));
        }
    }
    s.push_str("\nA check that couldn't run in your environment is not a finding. Name it in your summary.\n");
    if cloud {
        s.push_str(&format!(
            "Above your {verdict} line, write these lines, each on a line of its own:\n\
             - `COUNCIL_FINDING: {{\"problem\":\"…\",\"steps\":\"how to reproduce it\",\"acceptance\":\"the test that must pass\",\"evidence\":\"file:line, output\",\"kind\":\"review|regression|gate|missed\",\"why\":\"\"}}` for every blocking problem\n\
             - `COUNCIL_CHECKED: {{\"requirement\":\"…\",\"how\":\"what you read or ran\",\"evidence\":\"file:line, output\"}}` for every requirement you checked. A full review can't pass without them\n\
             - `COUNCIL_RESOLVED: F1 F2` for open findings that are fixed, and `COUNCIL_STILL_OPEN: F3` for ones that are not\n\
             - `COUNCIL_UNRELATED: {{\"title\":\"…\",\"detail\":\"…\"}}` for separate work",
            verdict = super::cloud::VERDICT_PREFIX));
    } else {
        s.push_str("Give record_review the blocking problems in `findings` (each with problem, steps to reproduce, acceptance test and evidence), the fixed ones in `resolved`, the others in `still_open`, separate work in `unrelated`, and what you checked in `checked` (requirement, how and evidence). A full review can't pass without `checked`.");
    }
    Ok(s)
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct New {
    pub problem: String,
    pub steps: String,
    pub acceptance: String,
    pub evidence: String,
    pub kind: String,
    pub why: String,
}

/// One thing a reviewer checked.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Checked {
    pub requirement: String,
    pub how: String,
    pub evidence: String,
}

/// A reviewer's answer beyond pass or fail.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Report {
    pub findings: Vec<New>,
    pub resolved: Vec<i64>,
    pub still_open: Vec<i64>,
    pub unrelated: Vec<(String, String)>,
    pub checked: Vec<Checked>,
    /// From a tool call, where a finding number that doesn't exist is a slip that is easily put right.
    pub strict: bool,
    /// The reviewer was already asked to complete its report. A failure is now kept whatever its form,
    /// and never lost over it. A pass still has to be complete.
    pub asked: bool,
    /// The cloud reviewer's message it was read from.
    pub answer: Option<super::autopilot::Answer>,
}

/// The reviewer has to complete its answer. Nothing was recorded.
#[derive(Debug)]
pub(crate) struct Incomplete(pub String);

impl std::fmt::Display for Incomplete {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Incomplete {}

fn numbers(s: &str) -> Vec<i64> {
    s.split(|c: char| !c.is_ascii_alphanumeric()).filter_map(|w| w.strip_prefix(['F', 'f'])?.parse().ok()).collect()
}

impl New {
    fn read(v: &Value) -> Self {
        let get = |k: &str| v[k].as_str().unwrap_or_default().trim().chars().take(2000).collect::<String>();
        New { problem: get("problem"), steps: get("steps"), acceptance: get("acceptance"), evidence: get("evidence"), kind: get("kind"), why: get("why") }
    }
}

impl Checked {
    fn read(v: &Value) -> Self {
        let get = |k: &str| v[k].as_str().unwrap_or_default().trim().chars().take(1000).collect::<String>();
        Checked { requirement: get("requirement"), how: get("how"), evidence: get("evidence") }
    }

    fn whole(&self) -> bool {
        !self.requirement.is_empty() && !self.how.is_empty() && !self.evidence.is_empty()
    }
}

impl Report {
    pub fn from_args(args: &Value) -> Self {
        let ids = |k: &str| args[k].as_array().into_iter().flatten().filter_map(Value::as_str).flat_map(numbers).collect();
        Report {
            findings: args["findings"].as_array().into_iter().flatten().map(New::read).collect(),
            resolved: ids("resolved"),
            still_open: ids("still_open"),
            unrelated: args["unrelated"].as_array().into_iter().flatten()
                .filter_map(|v| Some((v["title"].as_str()?.to_string(), v["detail"].as_str().unwrap_or_default().to_string()))).collect(),
            checked: args["checked"].as_array().into_iter().flatten().map(Checked::read).collect(),
            strict: true,
            asked: false,
            answer: None,
        }
    }

    pub fn from_text(text: &str) -> Self {
        // A finding whose JSON is broken is still a finding.
        let object = |l: &str| serde_json::from_str::<Value>(l).ok().filter(Value::is_object);
        let ids = |p: &'static str| line(text, p).flat_map(numbers).collect();
        Report {
            findings: line(text, "COUNCIL_FINDING:").map(|l| object(l).map_or_else(|| New { problem: l.chars().take(2000).collect(), ..Default::default() }, |v| New::read(&v)))
                .filter(|f| !f.problem.is_empty()).collect(),
            resolved: ids("COUNCIL_RESOLVED:"),
            still_open: ids("COUNCIL_STILL_OPEN:"),
            unrelated: line(text, "COUNCIL_UNRELATED:").filter_map(object)
                .filter_map(|v| Some((v["title"].as_str()?.to_string(), v["detail"].as_str().unwrap_or_default().to_string()))).collect(),
            // One that can't be read is there and incomplete.
            checked: line(text, "COUNCIL_CHECKED:").map(|l| object(l).as_ref().map(Checked::read).unwrap_or_default()).collect(),
            strict: false,
            asked: false,
            answer: None,
        }
    }
}

/// What a verdict changes, decided before anything is written.
#[derive(Debug, Default, PartialEq)]
struct Change {
    add: Vec<New>,
    close: Vec<i64>,
    reopen: Vec<i64>,
    /// Open ones that a failure says nothing about.
    stands: Vec<i64>,
}

/// Judge a verdict against the findings. A pass has to answer every open one it may answer: what
/// somebody else found at this very commit is settled only by them or by a new commit.
fn judge(known: &[Finding], focused: bool, reviewer: &str, sha: &str, passed: bool, summary: &str, r: &Report) -> std::result::Result<Change, Incomplete> {
    let ids = |v: &[i64]| v.iter().map(|n| format!("F{n}")).collect::<Vec<_>>().join(", ");
    let incomplete = |s: String| Err(Incomplete(s));
    let unknown: Vec<i64> = r.resolved.iter().chain(&r.still_open).copied().filter(|n| !known.iter().any(|f| f.number == *n)).collect();
    // A failure that was already asked about once is kept as it is.
    let keep = !passed && r.asked;
    if r.strict && !keep && !unknown.is_empty() {
        return incomplete(format!("there is no finding {} on this work", ids(&unknown)));
    }
    let mine = |f: &&Finding| f.open() && (f.sha != sha || f.reviewer == reviewer);
    let due: Vec<i64> = known.iter().filter(mine).map(|f| f.number).collect();
    let still: Vec<i64> = r.still_open.iter().copied().filter(|n| known.iter().any(|f| f.number == *n)).collect();
    let close: Vec<i64> = due.iter().copied().filter(|n| r.resolved.contains(n) && !still.contains(n)).collect();
    let left: Vec<i64> = due.iter().copied().filter(|n| !close.contains(n)).collect();
    if passed {
        if !r.findings.is_empty() || !still.is_empty() {
            return incomplete("a pass can't come with blocking findings. Fail the review, or report separate work as unrelated".into());
        }
        if !left.is_empty() {
            let text = known.iter().filter(|f| left.contains(&f.number)).map(|f| format!("\n- {}", f.text())).collect::<String>();
            return incomplete(format!("a pass has to say that each open finding is resolved at this commit; nothing was said about:{text}"));
        }
        if !focused && (r.checked.is_empty() || !r.checked.iter().all(Checked::whole)) {
            return incomplete("the pass of a full review has to say what was checked, and doesn't. Give for each requirement of the task the requirement, how you checked it and the evidence: in `checked` of record_review, or from the cloud as one line `COUNCIL_CHECKED: {\"requirement\":\"…\",\"how\":\"…\",\"evidence\":\"…\"}` each. If something wasn't checked, check it now".into());
        }
        return Ok(Change { close, ..Default::default() });
    }
    let mut add = vec![];
    for f in &r.findings {
        let mut f = f.clone();
        // What a recheck fails for has one of three kinds, in whatever form it was reported. Anything
        // that still has none when it is kept wasn't on the list, so an earlier review missed it.
        let named = matches!(f.kind.as_str(), "regression" | "gate") || focused && f.kind == "missed";
        if !named {
            f.kind = if focused { "missed" } else { "review" }.into();
        }
        if !keep {
            if f.problem.is_empty() || f.steps.is_empty() || f.acceptance.is_empty() {
                return incomplete("each finding needs the problem, the steps that reproduce it and the acceptance test that shows it is fixed".into());
            }
            if focused && !named {
                return incomplete(format!("this is a recheck, so \"{:.80}\" needs its kind: regression if a correction caused it; gate, with why, if it must not ship for security, permissions, data integrity or publication; missed if it is another defect of this change that blocks it and the earlier review didn't see; otherwise report it as unrelated", f.problem));
            }
            if f.kind == "gate" && f.why.is_empty() {
                return incomplete("a gate finding needs the reason in `why`".into());
            }
        }
        if !f.why.is_empty() {
            f.evidence = format!("{} {}", f.evidence, f.why).trim().to_string();
        }
        if !f.problem.is_empty() {
            add.push(f);
        }
    }
    // Without either, what it wrote may be about something new. An open finding must not hide that.
    if add.is_empty() && still.is_empty() {
        if !keep {
            return incomplete("a failure needs at least one finding, with its problem, steps and acceptance test, or `still_open` with each open one that isn't fixed".into());
        }
        add.push(New { problem: summary.chars().take(2000).collect(), kind: if focused { "missed" } else { "review" }.into(), ..Default::default() });
    }
    Ok(Change { add, close, reopen: still, stands: left })
}

fn same_problem(a: &str, b: &str) -> bool {
    let norm = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect::<String>();
    norm(a) == norm(b)
}

/// Record a verdict and what it does to the findings, together or not at all. Returns the timeline
/// entry's ID and the findings that are open now.
pub(crate) fn record(store: &Store, t: &Thread, reviewer: &Thread, by: &str, passed: bool, summary: &str, mut data: Value, r: &Report) -> Result<(String, Vec<String>)> {
    let sha = data["commit"].as_str().context("Missing commit")?.to_string();
    let round = round(store, &reviewer.id)?;
    if let Some(round) = &round {
        ensure!(round.target == t.id && round.sha == sha, "This review was started for another commit");
    }
    let focused = round.as_ref().is_some_and(|r| r.focused);
    let id = uuid::Uuid::new_v4().to_string();
    let now = now_ms();
    let open = {
        let mut c = store.conn();
        let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if let Some(answer) = &r.answer {
            answer.check(&tx, &t.id)?;
            data["answer"] = json!(answer.item);
        }
        let known = findings_in(&tx, &t.id)?;
        let change = judge(&known, focused, &reviewer.id, &sha, passed, summary, r)?;
        let mut next = known.iter().map(|f| f.number).max().unwrap_or(0);
        let mut added = vec![];
        for n in &change.close {
            tx.execute("UPDATE review_findings SET status='fixed',closed_sha=?3,closed_by=?4,closed_at=?5 WHERE thread_id=?1 AND number=?2", params![t.id, n, sha, reviewer.id, now])?;
        }
        let mut reopen = change.reopen.clone();
        for f in &change.add {
            if let Some(same) = known.iter().find(|k| same_problem(&k.problem, &f.problem)) {
                reopen.push(same.number);
                // The same title can stand for another cause, so what is new is added to what is known.
                let more = |old: &str, new: &str| if new.is_empty() || old.contains(new) { old.to_string() } else if old.is_empty() { new.to_string() } else { format!("{old}\nAt {}: {new}", &sha[..8.min(sha.len())]) };
                tx.execute("UPDATE review_findings SET steps=?3,acceptance=?4,evidence=?5 WHERE thread_id=?1 AND number=?2",
                    params![t.id, same.number, more(&same.steps, &f.steps), more(&same.acceptance, &f.acceptance), more(&same.evidence, &f.evidence)])?;
                continue;
            }
            next += 1;
            tx.execute(
                "INSERT INTO review_findings(thread_id,number,origin,sha,reviewer,problem,steps,acceptance,evidence,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
                params![t.id, next, f.kind, sha, reviewer.id, f.problem, f.steps, f.acceptance, f.evidence, now],
            )?;
            added.push(format!("F{next}"));
        }
        for n in &reopen {
            tx.execute("UPDATE review_findings SET status='open',closed_sha=NULL,closed_by=NULL,closed_at=NULL WHERE thread_id=?1 AND number=?2 AND status<>'open'", params![t.id, n])?;
        }
        // Seen again at this commit, or not answered for: only this reviewer or a new commit settles
        // it now. A late failure is about a commit that the work has left, so it moves nothing.
        if data["late"] != true {
            for n in reopen.iter().chain(&change.stands) {
                tx.execute("UPDATE review_findings SET sha=?3,reviewer=?4 WHERE thread_id=?1 AND number=?2 AND status='open'", params![t.id, n, sha, reviewer.id])?;
            }
        }
        data["mode"] = json!(if focused { "focused" } else { "full" });
        if !r.checked.is_empty() {
            data["checked"] = json!(r.checked.iter().map(|c| json!({"requirement": c.requirement, "how": c.how, "evidence": c.evidence})).collect::<Vec<_>>());
        }
        data["findings"] = json!(added);
        data["resolved"] = json!(change.close.iter().map(|n| format!("F{n}")).collect::<Vec<_>>());
        tx.execute("INSERT INTO thread_items(id,thread_id,kind,label,text,data,status,created_at) VALUES(?1,?2,'review',?3,?4,?5,?6,?7)",
            params![id, t.id, by, summary, data.to_string(), if passed { "passed" } else { "failed" }, now])?;
        tx.execute("INSERT INTO delivery_log(thread_id,at,kind,sha,body) VALUES(?1,?2,'verdict',?3,?4)",
            params![t.id, now, sha, json!({"passed": passed, "reviewer": reviewer.id, "mode": data["mode"], "added": added, "resolved": data["resolved"]}).to_string()])?;
        if !passed {
            super::corrections::mark_after_done(&tx, &t.id, &sha, &id)?;
        }
        let open = findings_in(&tx, &t.id)?.iter().filter(|f| f.open()).map(Finding::id).collect();
        tx.commit()?;
        open
    };
    // Separate work goes on the project's parking lot, once per title.
    for (title, detail) in &r.unrelated {
        let parked = store.add_parked(crate::store::NewParked {
            project_id: &t.project_id,
            title,
            detail: &format!("{detail}\n\nNoticed in the review of thread {} \"{}\" at {}. It didn't hold that work up.", t.number, t.title, &sha[..8]),
            source_kind: Some("thread"),
            source_id: Some(&t.id),
            source_item: Some(&id),
            by_label: by,
        });
        if let Err(e) = parked {
            eprintln!("council: couldn't park {title:?}: {e:#}");
        }
    }
    Ok((id, open))
}

// ---- where it stands -------------------------------------------------------------------------------

/// Council's own view of a worker's run, kept apart from its assignment, files, review and pull
/// request. What only the provider knows is never presented as a fact.
pub(crate) fn execution(st: &AppState, t: &Thread) -> &'static str {
    let monitor = t.cloud_monitor.as_ref();
    match t.status.as_str() {
        "done" => "completed",
        "queued" => "queued",
        "starting" if t.cloud => "sent",
        "failed" if t.cloud => "uncertain",
        "failed" | "usage_limit" => "failed",
        // Stopping only ends the monitoring here: the task may go on in the provider's cloud.
        "stopped" if t.cloud => "disconnected",
        "stopped" => "stopped",
        "cloud_pending" if t.session_id.is_none() => "uncertain",
        "cloud_pending" if super::web_turns::finished(&st.store, t).unwrap_or(false) => "completed",
        "cloud_pending" if super::autopilot::web_session_active(&st.store, t).unwrap_or(false) => {
            if super::web_watch::checked_in(&st.store, &t.id).ok().flatten().is_some() || super::autopilot::head_read(&st.store, &t.id).ok().flatten().is_some() { "running" } else { "acknowledged" }
        }
        "cloud_pending" => "uncertain",
        s if RUNNING.contains(&s) && t.cloud && monitor.is_some_and(|m| m.disconnected) => "disconnected",
        s if RUNNING.contains(&s) => "running",
        "idle" => "completed",
        _ => "uncertain",
    }
}

fn first(log: &[Event], f: impl Fn(&Event) -> bool) -> Option<i64> {
    log.iter().find(|e| f(e)).map(|e| e.at)
}

/// Times and counts of one deliverable, from its own records. A time that wasn't reached is null.
pub(crate) fn metrics(store: &Store, t: &Thread, now: i64) -> Result<Value> {
    let log = events(store, &t.id)?;
    let Some(start) = log.first().map(|e| e.at) else { return Ok(Value::Null) };
    let ended = if t.status == "done" { t.updated_at.unwrap_or(now) } else { now };
    let mut queued = 0;
    let mut since = None;
    for e in log.iter().filter(|e| e.kind == "status") {
        if e.body["new"] == "queued" { since = since.or(Some(e.at)); }
        // The queue may have taken it in before its status was announced.
        if e.body["old"] == "queued" && e.body["new"] != "queued" { queued += e.at - since.take().unwrap_or(start); }
    }
    if t.status == "queued" { queued += now - since.unwrap_or(start); }
    // From the author's word to the verdict on that commit.
    let mut review = 0;
    for r in log.iter().filter(|e| e.kind == "ready") {
        let over = log.iter().find(|e| e.at >= r.at && (e.kind == "ready" && e.sha != r.sha || e.kind == "verdict" && e.sha == r.sha)).map_or(ended, |e| e.at);
        review += (over - r.at).max(0);
    }
    let count = |f: &dyn Fn(&Event) -> bool| log.iter().filter(|e| f(e)).count();
    let evidence = |e: &Event, kind: &[&str]| e.kind == "evidence" && kind.iter().any(|k| e.body["kind"] == *k);
    Ok(json!({
        "since": start,
        "to_first_build_ms": first(&log, |e| evidence(e, &["build", "test", "proof"]) && e.body["outcome"] == "passed").map(|at| at - start),
        "to_ready_ms": first(&log, |e| e.kind == "ready").map(|at| at - start),
        "to_pr_ready_ms": first(&log, |e| e.kind == "accepted").map(|at| at - start),
        "waiting_for_slot_or_files_ms": queued,
        "waiting_for_review_ms": review,
        "handoffs": count(&|e| matches!(e.kind.as_str(), "correction" | "supplement" | "part")),
        "sessions_started": count(&|e| e.kind == "status" && e.body["old"] == "queued" || e.kind == "restart"),
        "duplicate_launches_avoided": count(&|e| e.kind == "duplicate"),
        "full_proofs": count(&|e| evidence(e, &["proof"])),
        "reviews": count(&|e| e.kind == "review_started"),
        "correction_rounds": count(&|e| e.kind == "correction"),
    }))
}

/// Everything the user and the coordinator see about one deliverable. The five states are separate
/// on purpose: letting files go, say, neither finishes the work nor settles a finding.
pub(crate) fn overview_of(st: &AppState, t: &Thread, now: i64) -> Result<Value> {
    use crate::orchestration::dispatch;
    let store = &st.store;
    let log = events(store, &t.id)?;
    let open: Vec<Finding> = findings(store, &t.id)?.into_iter().filter(Finding::open).collect();
    let parts: Vec<Part> = parts_of(store, &t.id)?;
    let own_part = part(store, &t.id)?;
    let ready = ready_sha(store, &t.id)?;
    let paused = super::pause::get(store, &t.project_id)?;
    let asks = super::autopilot::history(st, &t.id)?;
    let head = log.iter().rev().find(|e| matches!(e.kind.as_str(), "ready" | "verdict" | "evidence")).and_then(|e| e.sha.clone()).or(super::autopilot::head_read(store, &t.id)?);
    let last_verdict = log.iter().rev().find(|e| e.kind == "verdict");
    let accepted = log.iter().rev().find(|e| e.kind == "accepted");
    let current = |e: &&Event| ready.is_some() && e.sha == ready;
    let reviewers: Vec<Thread> = match &ready { Some(sha) => reviewers_at(store, &t.id, sha)?.iter().filter_map(|r| store.thread(r).ok()).collect(), None => vec![] };
    let reviewing = reviewers.iter().any(|r| r.status != "done" && !matches!(r.status.as_str(), "failed" | "stopped"));
    let review = if !open.is_empty() {
        "changes requested"
    } else if accepted.as_ref().is_some_and(current) {
        "passed"
    } else if reviewing {
        "under review"
    } else if last_verdict.as_ref().is_some_and(current) {
        if last_verdict.is_some_and(|v| v.body["passed"] == true) { "partly reviewed" } else { "failed" }
    } else if ready.is_some() {
        "waiting for a reviewer"
    } else {
        "not handed in"
    };
    let run = execution(st, t);
    let hold = super::auto_publish::held(st, &t.id);
    let waits_for_part = parts.iter().any(Part::open);
    let publication = match (&t.pr_url, &hold, review) {
        (Some(_), ..) => "pull request open",
        (None, Some(_), _) => "on hold",
        (None, None, "passed") if !waits_for_part => "ready for a pull request",
        _ => "not eligible yet",
    };
    let waiting = if t.status == "queued" { super::queue::waiting_for(st, t) } else { None };
    let decisions: Vec<Value> = store.decisions(&t.project_id)?.iter().filter(|d| d.thread_id == t.id && d.answer.is_none()).map(|d| json!({"id": d.id, "question": d.question})).collect();
    let approvals = t.status == "waiting_for_you" && decisions.is_empty();
    let mut blockers: Vec<String> = vec![];
    if let Some(p) = &paused { blockers.push(format!("The project is paused{}", p.reason.as_deref().map(|r| format!(": {r}")).unwrap_or_default())); }
    if let Some(w) = &waiting { blockers.push(format!("Queued: {}", wait_words(w))); }
    for a in asks.iter().rev().filter(|a| a.action.starts_with("no-reviewer:") && Some(a.sha.as_str()) == ready.as_deref() && review == "waiting for a reviewer").take(1) {
        blockers.push(a.detail.clone().unwrap_or_else(|| "No permitted reviewer is available".into()));
    }
    let undelivered = !open.is_empty() && last_verdict.is_some_and(|v| v.body["passed"] != true && !log.iter().any(|e| matches!(e.kind.as_str(), "correction" | "supplement") && e.at >= v.at));
    if undelivered && (super::autopilot::is_held(st, &t.id) || dispatch::hold(st, t)?.is_some()) { blockers.push("The findings wait to be sent: a slot or its files are taken".into()); }
    if t.error.is_some() && run == "failed" { blockers.push(t.error.clone().unwrap_or_default()); }
    let escalated = asks.iter().rev().find(|a| a.action == "escalate" && (Some(a.sha.as_str()) == ready.as_deref() || a.sha.is_empty() || Some(&a.sha) == head.as_ref()));
    if let Some(e) = escalated.filter(|_| t.status != "done") { blockers.push(e.detail.clone().unwrap_or_default()); }
    let numbered = |id: &str| store.thread(id).map_or(0, |t| t.number);
    let (who, action) = if t.status == "done" && review != "passed" && super::corrections::failed_after_done(&asks) {
        ("coordinator", "Decide about the review that failed after it was done".to_string())
    } else if t.status == "done" && review != "passed" && own_part.is_none() {
        ("nobody", "Closed without an accepted review".to_string())
    } else if paused.is_some() {
        ("you", "Resume the project".into())
    } else if !decisions.is_empty() || approvals {
        ("you", "Answer the open request".into())
    } else if escalated.is_some() && t.status != "done" {
        ("coordinator", "Decide how to go on".into())
    } else if t.status == "queued" {
        ("council", "Start it when it is free to go".into())
    } else if review == "passed" && !waits_for_part {
        match (&t.pr_url, &hold) {
            (Some(_), _) => ("you", "Review the pull request".into()),
            (None, Some(why)) => ("you", format!("On hold: {why}")),
            _ => ("council", "Open the pull request".into()),
        }
    } else if undelivered {
        ("council", format!("Send {} back to the owner", open.iter().map(Finding::id).collect::<Vec<_>>().join(", ")))
    } else if !open.is_empty() {
        ("owner", format!("Correct {}", open.iter().map(Finding::id).collect::<Vec<_>>().join(", ")))
    } else if review == "under review" {
        ("reviewer", "Give a verdict".into())
    } else if ready.is_some() && !waits_for_part {
        ("council", "Start the review".into())
    } else if own_part.as_ref().is_some_and(|p| p.state == "handed") {
        ("owner", format!("Take this part in (thread {})", numbered(&own_part.as_ref().unwrap().owner_id)))
    } else if waits_for_part {
        ("owner", "Take in the open parts".into())
    } else {
        ("owner", "Finish and hand in".into())
    };
    let evidence: Vec<Value> = log.iter().rev().filter(|e| e.kind == "evidence").take(6).map(|e| {
        let mut v = e.body.clone();
        // Evidence for an older commit is history, not proof of what is there now.
        v["current"] = json!(head.is_some() && e.sha == head);
        v["at"] = json!(e.at);
        v
    }).collect();
    let milestone = log.iter().rev().find_map(|e| {
        let what = match e.kind.as_str() {
            "accepted" => "Passed review".to_string(),
            "verdict" => format!("Review {}", if e.body["passed"] == true { "passed" } else { "failed" }),
            "ready" => "Handed in".into(),
            "evidence" if e.body["outcome"] == "passed" => format!("{} passed", match e.body["kind"].as_str() { Some("build") => "Build", Some("proof") => "Proof", Some("packaging") => "Packaging", _ => "Tests" }),
            "part" if e.body["state"] == "integrated" => format!("Took in: {}", e.body["output"].as_str().unwrap_or_default()),
            "requested" => "Requested".into(),
            _ => return None,
        };
        Some(json!({"text": what, "sha": e.sha, "at": e.at}))
    });
    let account = t.account_id.as_deref().and_then(|a| store.account(a).ok()).map(|a| a.name);
    let facts = dispatch::facts(store, &t.id)?;
    let files: Vec<String> = facts["files"].as_array().into_iter().flatten().filter_map(|f| f.as_str().map(String::from)).chain(extra_files(store, &t.id)?).collect();
    Ok(json!({
        "id": t.id, "number": t.number, "title": t.title, "backend": t.backend, "account": account, "cloud": t.cloud,
        "branch": t.branch, "head": head, "pr_url": t.pr_url,
        "acceptance": facts["acceptance"],
        "assignment": if t.status == "done" { "closed" } else if review == "passed" && !waits_for_part { "accepted" } else { "open" },
        "execution": run,
        "files": {"paths": files, "held": dispatch::holds_files(store, t)?},
        "review": review, "publication": publication,
        "ready_sha": ready, "milestone": milestone, "blockers": blockers,
        "next": {"who": who, "action": action},
        "decisions": decisions, "findings": open.iter().map(|f| json!({"id": f.id(), "problem": f.problem, "origin": f.origin})).collect::<Vec<_>>(),
        "parts": parts.iter().map(|p| json!({"number": numbered(&p.thread_id), "id": p.thread_id, "output": p.output, "state": p.state, "why": p.reason})).collect::<Vec<_>>(),
        "part_of": own_part.map(|p| numbered(&p.owner_id)),
        "led_by": super::leads::lead_of(store, &t.id)?.map(|l| l.number),
        "evidence": evidence, "metrics": metrics(store, t, now)?,
    }))
}

fn wait_words(w: &Value) -> String {
    match w["reason"].as_str().unwrap_or("not ready") {
        "file_conflict" => format!("its files are used{}", w["capacity"]["owner_number"].as_i64().map(|n| format!(" by thread {n}")).unwrap_or_default()),
        "dependencies" => "work it depends on isn't finished".into(),
        "parallel_limit" | "provider_limit" => "no free slot".into(),
        "paused" => "the project is paused".into(),
        other => other.to_string(),
    }
}

/// The project's deliverables, newest first: open ones, and those closed within a day.
pub(crate) fn overview(st: &AppState, project: &str) -> Result<Value> {
    let now = now_ms();
    let mut rows = vec![];
    for t in st.store.threads(Some(project))? {
        if t.kind == "worker" && enrolled(&st.store, &t.id)? && !crate::orchestration::archive::is_archived(&st.store.conn(), &t.id)
            && (t.status != "done" || now - t.updated_at.unwrap_or(0) < 24 * 60 * 60_000)
        {
            rows.push(overview_of(st, &t, now)?);
        }
    }
    rows.sort_by_key(|r| (r["assignment"] == "closed", std::cmp::Reverse(r["number"].as_i64())));
    Ok(json!({"enabled": on(st), "paused": super::pause::get(&st.store, project)?.map(|p| super::pause::view(st, &p)), "deliverables": rows}))
}

#[cfg(test)]
#[path = "delivery_tests.rs"]
mod tests;
