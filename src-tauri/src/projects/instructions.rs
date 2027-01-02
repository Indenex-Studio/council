//! Durable instructions to local workers: survive restarts, retry a bounded number of times, and
//! let newer directions supersede stale ones.
//!
//! Before this module a coordinator's `message_worker` to a local worker was written straight to
//! the CLI's stdin. The timeline item said "sent" as soon as the write succeeded, so a message the
//! CLI had queued but not yet read was lost if the process or Council stopped. Nothing retried it,
//! and nothing could tell a stale direction from a current one.
//!
//! Each instruction is now a row in `worker_instructions`, written before any handoff:
//!
//! * `pending` → `handed` is claimed atomically, once per attempt, so only one caller hands a
//!   given attempt to the worker.
//! * `handed` → `consumed` only on proof the worker read it: Claude echoes each user message it
//!   accepts (`--replay-user-messages`), matched by the instruction's marker; Codex accepts the
//!   exact `turn/start` or `turn/steer` request that carried it.
//! * A `handed` row whose process is gone (exit, crash, Council restart) goes back to `pending`
//!   with exponential backoff, or to `failed` after `max_attempts`, with one note to the coordinator.
//!   The redelivered text says it is a redelivery, so a worker that had already acted on it can
//!   ignore it.
//! * A newer instruction with the same `key` supersedes older ones that have not been consumed.
//!   An instruction pinned to a commit (`for_commit`) is dropped as stale if the worker's branch has
//!   moved on before delivery. Instructions to a worker that is done are cancelled.
//! * The same `request_id`, or the identical text still outstanding, is a replay: it returns the
//!   existing instruction and never queues a second copy.
//!
//! Redelivery never starts a worker the user stopped. It waits until the worker runs again, except
//! after a crash (`failed`), where it restarts it within the local worker limit. Approval settings,
//! including Everything (`auto_approve = "all"`), are untouched. Cloud workers keep their own
//! durable queue and are not enrolled.
use super::Sink;
use crate::state::AppState;
use crate::store::{now_ms, Thread};
use anyhow::{bail, ensure, Result};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex as StdMutex};

/// Attempts per instruction, the first delivery included.
pub const MAX_ATTEMPTS: i64 = 3;
/// First retry delay. Doubles per attempt, capped at [MAX_BACKOFF_MS].
const BACKOFF_MS: i64 = 30_000;
const MAX_BACKOFF_MS: i64 = 10 * 60_000;
/// A claim whose handoff never recorded a generation is treated as interrupted after this long.
const HANDOFF_GRACE_MS: i64 = 60_000;
/// Rows each reconcile pass looks at, so one tick stays cheap.
const PAGE: i64 = 64;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS worker_instructions(
    seq INTEGER PRIMARY KEY,
    id TEXT NOT NULL UNIQUE,
    project_id TEXT NOT NULL,
    thread_id TEXT NOT NULL,
    sender TEXT NOT NULL,
    text TEXT NOT NULL,
    key TEXT,
    revision INTEGER NOT NULL DEFAULT 0,
    request_id TEXT,
    for_commit TEXT,
    phase TEXT NOT NULL CHECK(phase IN ('pending','handed','consumed','superseded','failed','cancelled')),
    attempts INTEGER NOT NULL DEFAULT 0,
    max_attempts INTEGER NOT NULL CHECK(max_attempts >= 1),
    next_at INTEGER NOT NULL DEFAULT 0,
    handed_generation INTEGER,
    handed_at INTEGER,
    superseded_by TEXT,
    last_error TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    CHECK((key IS NULL AND revision=0) OR (key IS NOT NULL AND revision>0)),
    UNIQUE(thread_id, request_id)
);
CREATE INDEX IF NOT EXISTS worker_instructions_open
    ON worker_instructions(thread_id, seq) WHERE phase IN ('pending','handed');
";

pub fn init(c: &Connection) -> Result<()> {
    c.execute_batch(SCHEMA)?;
    Ok(())
}

/// Whether an instruction to this worker is still on its way or being worked on.
pub(super) fn waiting(store: &crate::store::Store, thread_id: &str) -> Result<bool> {
    let c = store.conn();
    init(&c)?;
    Ok(c.query_row(
        "SELECT EXISTS(SELECT 1 FROM worker_instructions WHERE thread_id=?1 AND phase IN ('pending','handed'))",
        [thread_id],
        |r| r.get(0),
    )?)
}

/// Whether a message to a worker on this computer reached it. One that was never kept here
/// (the user's own) did, as far as anybody knows.
pub(super) fn arrived(store: &crate::store::Store, thread_id: &str, text: &str) -> Result<bool> {
    let text = if text.starts_with(REDELIVERED) { text.split_once("\n\n").map_or(text, |(_, own)| own) } else { text };
    let c = store.conn();
    init(&c)?;
    Ok(c.query_row(
        "SELECT count(*)=0 OR max(phase='consumed') FROM worker_instructions WHERE thread_id=?1 AND text=?2",
        [thread_id, text],
        |r| r.get(0),
    )?)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Instruction {
    pub id: String,
    pub thread_id: String,
    pub sender: String,
    pub text: String,
    pub key: Option<String>,
    pub revision: i64,
    pub for_commit: Option<String>,
    pub phase: String,
    pub attempts: i64,
    pub max_attempts: i64,
    pub next_at: i64,
    pub handed_generation: Option<i64>,
    pub superseded_by: Option<String>,
    pub last_error: Option<String>,
}

fn row(r: &rusqlite::Row) -> rusqlite::Result<Instruction> {
    Ok(Instruction {
        id: r.get("id")?, thread_id: r.get("thread_id")?, sender: r.get("sender")?, text: r.get("text")?,
        key: r.get("key")?, revision: r.get("revision")?, for_commit: r.get("for_commit")?, phase: r.get("phase")?,
        attempts: r.get("attempts")?, max_attempts: r.get("max_attempts")?, next_at: r.get("next_at")?,
        handed_generation: r.get("handed_generation")?, superseded_by: r.get("superseded_by")?, last_error: r.get("last_error")?,
    })
}

/// What a caller asks for. Only `text` is required.
#[derive(Clone, Debug, Default)]
pub struct Request<'a> {
    pub sender: &'a str,
    pub text: &'a str,
    /// A newer instruction with the same key supersedes this one until the worker reads it.
    pub key: Option<&'a str>,
    /// Caller's idempotency key. A retry with the same ID never queues a second copy.
    pub request_id: Option<&'a str>,
    /// Drop as stale if the worker's branch is no longer at this commit when it is due.
    pub for_commit: Option<&'a str>,
    pub max_attempts: Option<i64>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Issued {
    pub instruction: Instruction,
    /// True when an earlier identical request was found instead.
    pub replay: bool,
    /// Older instructions this one replaced.
    pub superseded: Vec<String>,
}

fn clean(s: Option<&str>) -> Option<&str> {
    s.map(str::trim).filter(|s| !s.is_empty())
}

/// Record an instruction before any delivery. Pure SQL in one IMMEDIATE transaction.
pub fn issue_in(c: &mut Connection, thread: &Thread, req: &Request, now: i64) -> Result<Issued> {
    init(c)?;
    ensure!(!req.text.trim().is_empty(), "Empty instruction");
    let key = clean(req.key);
    let request_id = clean(req.request_id);
    let for_commit = clean(req.for_commit);
    if let Some(sha) = for_commit {
        ensure!(sha.len() == 40 && sha.chars().all(|c| c.is_ascii_hexdigit()), "for_commit must be a full 40-character commit SHA");
    }
    let max_attempts = req.max_attempts.unwrap_or(MAX_ATTEMPTS).clamp(1, 10);
    let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let existing = if let Some(rid) = request_id {
        tx.query_row("SELECT * FROM worker_instructions WHERE thread_id=?1 AND request_id=?2", params![thread.id, rid], row).optional()?
    } else {
        // The identical direction still outstanding: a retried tool call, not a new instruction.
        tx.query_row("SELECT * FROM worker_instructions WHERE thread_id=?1 AND sender=?2 AND text=?3 AND key IS ?4
                      AND for_commit IS ?5 AND phase IN ('pending','handed') ORDER BY seq DESC LIMIT 1",
            params![thread.id, req.sender, req.text, key, for_commit], row).optional()?
    };
    if let Some(found) = existing {
        if found.text != req.text || found.key.as_deref() != key || found.for_commit.as_deref() != for_commit || found.sender != req.sender {
            bail!("request_id was already used for a different instruction. Use a new request_id.");
        }
        return Ok(Issued { instruction: found, replay: true, superseded: vec![] });
    }
    let revision: i64 = match key {
        Some(k) => tx.query_row("SELECT coalesce(max(revision),0)+1 FROM worker_instructions WHERE thread_id=?1 AND key=?2",
            params![thread.id, k], |r| r.get(0))?,
        None => 0,
    };
    let id = format!("ins-{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
    tx.execute(
        "INSERT INTO worker_instructions(id,project_id,thread_id,sender,text,key,revision,request_id,for_commit,
             phase,attempts,max_attempts,next_at,created_at,updated_at)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,'pending',0,?10,?11,?11,?11)",
        params![id, thread.project_id, thread.id, req.sender, req.text, key, revision, request_id, for_commit, max_attempts, now],
    )?;
    let mut superseded = vec![];
    if let Some(k) = key {
        // Pending rows go at once. A handed row may still be read; it is superseded only if its
        // process ends without reading it (see `requeue_in`).
        let mut q = tx.prepare("UPDATE worker_instructions SET phase='superseded', superseded_by=?3, updated_at=?4
                                WHERE thread_id=?1 AND key=?2 AND revision<?5 AND phase='pending' RETURNING id")?;
        superseded = q.query_map(params![thread.id, k, id, now, revision], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    }
    let instruction = tx.query_row("SELECT * FROM worker_instructions WHERE id=?1", [&id], row)?;
    tx.commit()?;
    Ok(Issued { instruction, replay: false, superseded })
}

const REDELIVERED: &str = "[Council] Redelivered after an interruption";

/// The text shown and sent for one attempt. The worker also receives [marker], which lets Council
/// recognize the CLI's echo of it; the timeline doesn't show it.
pub fn delivered_text(i: &Instruction, attempt: i64) -> String {
    if attempt <= 1 {
        i.text.clone()
    } else {
        format!("{REDELIVERED} (attempt {attempt} of {}). If you already acted on this instruction, don't repeat the work.\n\n{}", i.max_attempts, i.text)
    }
}

fn marker(id: &str) -> String {
    format!("[instruction {id}]")
}

fn backoff(attempts: i64) -> i64 {
    (BACKOFF_MS << (attempts - 1).clamp(0, 10)).min(MAX_BACKOFF_MS)
}

/// Claim the next due instruction for one attempt. Returns it only if this caller won.
fn claim_in(c: &Connection, thread_id: &str, now: i64) -> Result<Option<Instruction>> {
    init(c)?;
    // FIFO: the oldest open row decides. A pending row still backing off holds later ones.
    let Some(head) = c.query_row("SELECT * FROM worker_instructions WHERE thread_id=?1 AND phase='pending'
                                  ORDER BY seq LIMIT 1", [thread_id], row).optional()? else { return Ok(None) };
    if head.next_at > now { return Ok(None); }
    let n = c.execute("UPDATE worker_instructions SET phase='handed', attempts=attempts+1, handed_generation=NULL,
                           handed_at=?2, last_error=NULL, updated_at=?2
                       WHERE id=?1 AND phase='pending'", params![head.id, now])?;
    if n != 1 { return Ok(None); }
    Ok(Some(c.query_row("SELECT * FROM worker_instructions WHERE id=?1", [&head.id], row)?))
}

fn close_in(c: &Connection, id: &str, phase: &str, why: Option<&str>, now: i64) -> Result<bool> {
    Ok(c.execute("UPDATE worker_instructions SET phase=?2, last_error=coalesce(?3,last_error), updated_at=?4
                  WHERE id=?1 AND phase IN ('pending','handed')", params![id, phase, why, now])? == 1)
}

/// A handed attempt that was not read. Supersede, fail, or schedule the next attempt.
/// Returns the new phase, or None if the row had moved on.
fn requeue_in(c: &Connection, id: &str, error: &str, now: i64) -> Result<Option<String>> {
    let Some(i) = c.query_row("SELECT * FROM worker_instructions WHERE id=?1 AND phase='handed'", [id], row).optional()? else {
        return Ok(None);
    };
    if let Some(k) = &i.key {
        let newer: Option<String> = c.query_row("SELECT id FROM worker_instructions WHERE thread_id=?1 AND key=?2 AND revision>?3
                                                 ORDER BY revision DESC LIMIT 1", params![i.thread_id, k, i.revision], |r| r.get(0)).optional()?;
        if let Some(newer) = newer {
            c.execute("UPDATE worker_instructions SET phase='superseded', superseded_by=?2, updated_at=?3 WHERE id=?1 AND phase='handed'",
                params![id, newer, now])?;
            return Ok(Some("superseded".into()));
        }
    }
    let (phase, next) = if i.attempts >= i.max_attempts { ("failed", 0) } else { ("pending", now + backoff(i.attempts)) };
    c.execute("UPDATE worker_instructions SET phase=?2, next_at=?3, last_error=?4, handed_generation=NULL, updated_at=?5
               WHERE id=?1 AND phase='handed'", params![id, phase, next, error, now])?;
    Ok(Some(phase.into()))
}

/// Proof the worker read it: the text Claude echoed, or Codex accepted, carries the marker.
pub fn echoed(st: &AppState, thread_id: &str, text: &str) {
    let Some(start) = text.rfind("[instruction ins-") else { return };
    let Some(end) = text[start..].find(']') else { return };
    let id = &text[start + "[instruction ".len()..start + end];
    let c = st.store.conn();
    if init(&c).is_err() { return; }
    let _ = c.execute("UPDATE worker_instructions SET phase='consumed', updated_at=?3
                       WHERE id=?1 AND thread_id=?2 AND phase='handed'", params![id, thread_id, now_ms()]);
}

// One handoff at a time per worker keeps FIFO order across concurrent callers.
static PUMPS: LazyLock<StdMutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> = LazyLock::new(Default::default);

fn pump_lock(thread_id: &str) -> Arc<tokio::sync::Mutex<()>> {
    PUMPS.lock().unwrap_or_else(|p| p.into_inner()).entry(thread_id.to_string()).or_default().clone()
}

/// Why an instruction can't go to this worker now: Err = never (close it), Ok(false) = later.
async fn deliverable(st: &AppState, t: &Thread, i: &Instruction, start: bool) -> Result<bool, String> {
    if t.kind != "worker" || t.cloud || crate::orchestration::review_host::assigned(t) {
        return Err("This worker can't receive instructions".into());
    }
    if t.status == "done" {
        return Err("The worker is done".into());
    }
    if let (Some(pin), Some(wt)) = (&i.for_commit, &t.worktree_path) {
        let head = match super::worktree_cleanup::head_without_folder(st, t) {
            Ok(None) => super::git::git(std::path::Path::new(wt), &["rev-parse", "HEAD"]),
            Ok(Some(head)) => Ok(head),
            Err(e) => Err(e),
        };
        match head {
            Ok(head) if head.trim() != pin => return Err(format!("Stale: the worker's branch moved from {} to {}", &pin[..12], &head.trim()[..12.min(head.trim().len())])),
            Ok(_) => {}
            Err(_) => return Ok(false),
        }
    }
    if super::is_running(st, &t.id).await || start {
        // Issued just now: like any message, it starts a stopped worker.
        return Ok(true);
    }
    // In the background Council never restarts a worker someone stopped. After a crash it does,
    // within the local worker limit.
    // A lead ends its turns to wait for these, so an idle one is started again too.
    let again = match t.status.as_str() {
        "failed" => i.attempts > 0,
        "idle" => super::leads::is_lead(&st.store, &t.id).unwrap_or(false),
        _ => false,
    };
    Ok(again
        && super::coordinator::running_workers(st, Some(&t.id)) < st.settings().max_workers as usize)
}

/// Hand every due instruction for one worker over, oldest first. `start` lets the first one start
/// a stopped worker, as a message sent now would.
pub async fn pump(st: &Arc<AppState>, sink: &Sink, thread_id: &str, mut start: bool) {
    let lock = pump_lock(thread_id);
    let _held = lock.lock().await;
    for _ in 0..PAGE {
        let Ok(t) = st.store.thread(thread_id) else { return };
        let head = {
            let c = st.store.conn();
            if init(&c).is_err() { return; }
            c.query_row("SELECT * FROM worker_instructions WHERE thread_id=?1 AND phase='pending' ORDER BY seq LIMIT 1",
                [thread_id], row).optional().ok().flatten()
        };
        let Some(head) = head else { return };
        // It keeps its place, and its attempts, until the project is resumed.
        if head.next_at > now_ms() || super::pause::is(st, &t.project_id) { return; }
        match deliverable(st, &t, &head, start).await {
            Ok(true) => {}
            Ok(false) => return,
            Err(why) => {
                let phase = if why.starts_with("Stale") { "superseded" } else { "cancelled" };
                let _ = close_in(&st.store.conn(), &head.id, phase, Some(&why), now_ms());
                continue;
            }
        }
        let claimed = claim_in(&st.store.conn(), thread_id, now_ms());
        let Ok(Some(i)) = claimed else { return };
        start = false;
        let text = delivered_text(&i, i.attempts);
        let sent = super::send_marked(st.clone(), sink.clone(), thread_id, &text, &i.sender, &[], None, None, Some(&marker(&i.id))).await;
        let now = now_ms();
        match sent {
            Ok(()) => {
                let generation = st.store.thread(thread_id).map(|t| t.generation).ok();
                let c = st.store.conn();
                // The echo may already have marked it consumed; that wins.
                let _ = c.execute("UPDATE worker_instructions SET handed_generation=?2, updated_at=?3 WHERE id=?1 AND phase='handed'",
                    params![i.id, generation, now]);
            }
            Err(e) => {
                let phase = requeue_in(&st.store.conn(), &i.id, &format!("{e:#}"), now).ok().flatten();
                if phase.as_deref() == Some("failed") {
                    report_failed(st, sink, &t, &i, &format!("{e:#}")).await;
                }
                return;
            }
        }
    }
}

async fn report_failed(st: &Arc<AppState>, sink: &Sink, t: &Thread, i: &Instruction, why: &str) {
    let short: String = i.text.chars().take(200).collect();
    super::coordinator::note(st, sink, &t.project_id, format!(
        "[Council] An instruction to thread {} \"{}\" was not delivered after {} attempts ({why}). Send it again if it still applies: {short}",
        t.number, t.title, i.attempts)).await;
}

/// Restart, exit and crash recovery, then delivery of everything due. Safe to call any time;
/// runs at startup, on every heartbeat tick and when a local worker process ends.
pub async fn reconcile(st: &Arc<AppState>, sink: &Sink) {
    let now = now_ms();
    let handed: Vec<Instruction> = {
        let c = st.store.conn();
        if init(&c).is_err() { return; }
        // Only in-flight handoffs, so few. No limit: live ones must not hide orphans.
        let Ok(mut q) = c.prepare("SELECT * FROM worker_instructions WHERE phase='handed' ORDER BY seq") else { return };
        q.query_map([], row).map(|r| r.flatten().collect()).unwrap_or_default()
    };
    let live: HashMap<String, i64> = st.workers.lock().await.iter().map(|(id, r)| (id.clone(), r.generation())).collect();
    for i in handed {
        let orphan = match i.handed_generation {
            Some(g) => live.get(&i.thread_id) != Some(&g),
            None => st.store.conn().query_row("SELECT handed_at FROM worker_instructions WHERE id=?1", [&i.id], |r| r.get::<_, Option<i64>>(0))
                .ok().flatten().is_none_or(|at| at + HANDOFF_GRACE_MS < now),
        };
        if !orphan { continue; }
        let phase = requeue_in(&st.store.conn(), &i.id, "The worker stopped before reading it", now).ok().flatten();
        if phase.as_deref() == Some("failed") {
            if let Ok(t) = st.store.thread(&i.thread_id) {
                report_failed(st, sink, &t, &i, "the worker kept stopping before reading it").await;
            }
        }
    }
    // Workers that stay stopped keep their rows pending. Walk the due workers from a rotating
    // cursor, so a full page of waiting ones can't hide the rest.
    let after = st.instruction_cursor.lock().unwrap_or_else(|p| p.into_inner()).clone();
    let due = due_page(st, now, &after);
    let next = if (due.len() as i64) < PAGE { String::new() } else { due.last().cloned().unwrap_or_default() };
    let mut due = due;
    if (due.len() as i64) < PAGE && !after.is_empty() {
        // Wrap around once to the workers before the cursor.
        let room = PAGE as usize - due.len();
        due.extend(due_page(st, now, "").into_iter().filter(|id| id.as_str() <= after.as_str()).take(room));
    }
    *st.instruction_cursor.lock().unwrap_or_else(|p| p.into_inner()) = next;
    for thread_id in due {
        if st.store.thread(&thread_id).is_err() {
            // The worker was deleted: nothing can deliver these.
            let _ = st.store.conn().execute("UPDATE worker_instructions SET phase='cancelled', last_error='The worker was deleted', updated_at=?2
                                             WHERE thread_id=?1 AND phase IN ('pending','handed')", params![thread_id, now]);
            continue;
        }
        let step = format!("instructions:{thread_id}");
        super::steps::run(st, sink, step, std::time::Duration::from_secs(60), |st, sink| Box::pin(async move { pump(&st, &sink, &thread_id, false).await })).await;
    }
    super::leads::mind(st, sink, None);
    if let Err(e) = super::leads::turns(st, sink, None, 2 * 60_000).await {
        eprintln!("council: couldn't pass on what a lead's workers said: {e:#}");
    }
}

fn due_page(st: &AppState, now: i64, after: &str) -> Vec<String> {
    let c = st.store.conn();
    let Ok(mut q) = c.prepare("SELECT DISTINCT thread_id FROM worker_instructions WHERE phase='pending' AND next_at<=?1
                               AND thread_id>?2 ORDER BY thread_id LIMIT ?3") else { return vec![] };
    q.query_map(params![now, after, PAGE], |r| r.get(0)).map(|r| r.flatten().collect()).unwrap_or_default()
}

/// Whether something for this worker still has to be read.
pub(crate) fn underway(store: &crate::store::Store, thread_id: &str) -> Result<bool> {
    let c = store.conn();
    init(&c)?;
    Ok(c.query_row("SELECT EXISTS(SELECT 1 FROM worker_instructions WHERE thread_id=?1 AND phase IN ('pending','handed'))", [thread_id], |r| r.get(0))?)
}

/// Called when a local worker process has ended and been unregistered.
pub fn after_exit(st: Arc<AppState>) {
    tokio::spawn(async move {
        let sink = st.sink();
        reconcile(&st, &sink).await;
    });
}

/// Record and deliver. Returns once the first handoff was tried; failures are retried later.
pub async fn issue(st: &Arc<AppState>, sink: &Sink, thread: &Thread, req: &Request<'_>) -> Result<(Issued, Instruction)> {
    issue_and(st, sink, thread, req, true).await
}

/// [`issue`] for what Council sends by itself: starting the worker again waits for a free slot.
pub(super) async fn issue_in_turn(st: &Arc<AppState>, sink: &Sink, thread: &Thread, req: &Request<'_>) -> Result<(Issued, Instruction)> {
    issue_and(st, sink, thread, req, false).await
}

async fn issue_and(st: &Arc<AppState>, sink: &Sink, thread: &Thread, req: &Request<'_>, start: bool) -> Result<(Issued, Instruction)> {
    let issued = issue_in(&mut st.store.conn(), thread, req, now_ms())?;
    pump(st, sink, &thread.id, start).await;
    let now = st.store.conn().query_row("SELECT * FROM worker_instructions WHERE id=?1", [&issued.instruction.id], row)?;
    Ok((issued, now))
}

/// Instructions for one worker, newest first, for tools and the UI.
pub fn list(st: &AppState, thread_id: &str, limit: i64) -> Result<Vec<Instruction>> {
    let c = st.store.conn();
    init(&c)?;
    let mut q = c.prepare("SELECT * FROM worker_instructions WHERE thread_id=?1 ORDER BY seq DESC LIMIT ?2")?;
    let rows = q.query_map(params![thread_id, limit], row)?.collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::store::{ProjectInput, Store};

    /// A store with one project and worker "w". Tests use its connection directly.
    fn setup() -> (Store, Thread) {
        let store = Store::in_memory().unwrap();
        let p = store.create_project(&ProjectInput { name: "P".into(), short: "p".into(), ..Default::default() }).unwrap();
        let t = store.create_thread(&p.id, "T", "task", "claude", "a", None, "edit_in_worktree", "user").unwrap();
        init(&store.conn()).unwrap();
        (store, t)
    }

    fn req<'a>(text: &'a str) -> Request<'a> {
        Request { sender: "Coordinator", text, ..Default::default() }
    }

    fn phase(c: &Connection, id: &str) -> String {
        c.query_row("SELECT phase FROM worker_instructions WHERE id=?1", [id], |r| r.get(0)).unwrap()
    }

    #[test]
    fn same_request_or_same_outstanding_text_is_a_replay() {
        let (store, t) = setup();
        let mut c = store.conn();
                let a = issue_in(&mut c, &t, &Request { request_id: Some("r1"), ..req("fix the parser") }, 1).unwrap();
        let b = issue_in(&mut c, &t, &Request { request_id: Some("r1"), ..req("fix the parser") }, 2).unwrap();
        assert!(!a.replay && b.replay);
        assert_eq!(a.instruction.id, b.instruction.id);
        assert!(issue_in(&mut c, &t, &Request { request_id: Some("r1"), ..req("something else") }, 3).is_err());
        // Without a request ID the identical outstanding text is the same instruction.
        let x = issue_in(&mut c, &t, &req("run the tests"), 4).unwrap();
        let y = issue_in(&mut c, &t, &req("run the tests"), 5).unwrap();
        assert!(y.replay && x.instruction.id == y.instruction.id);
        // Once read, the same words are a new instruction.
        c.execute("UPDATE worker_instructions SET phase='consumed' WHERE id=?1", [&x.instruction.id]).unwrap();
        assert!(!issue_in(&mut c, &t, &req("run the tests"), 6).unwrap().replay);
        let n: i64 = c.query_row("SELECT count(*) FROM worker_instructions", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 3);
    }

    #[test]
    fn newer_key_supersedes_pending_and_unread_handed_rows() {
        let (store, t) = setup();
        let mut c = store.conn();
        let w = t.id.clone();
        let k = |text| Request { key: Some("review"), ..req(text) };
        let one = issue_in(&mut c, &t, &k("findings v1"), 1).unwrap().instruction;
        let handed = claim_in(&c, &w, 2).unwrap().unwrap();
        assert_eq!(handed.id, one.id);
        let two = issue_in(&mut c, &t, &k("findings v2"), 3).unwrap();
        assert!(two.superseded.is_empty(), "a handed row may still be read");
        let three = issue_in(&mut c, &t, &k("findings v3"), 4).unwrap();
        assert_eq!(three.superseded, vec![two.instruction.id.clone()]);
        assert_eq!(three.instruction.revision, 3);
        // The first process dies unread: v1 is not redelivered, because v3 replaced it.
        assert_eq!(requeue_in(&c, &one.id, "exit", 5).unwrap().as_deref(), Some("superseded"));
        // Unkeyed instructions never replace each other.
        let plain = issue_in(&mut c, &t, &req("also update the docs"), 6).unwrap();
        assert!(plain.superseded.is_empty());
        assert_eq!(phase(&c, &three.instruction.id), "pending");
    }

    #[test]
    fn retries_are_bounded_with_backoff_and_fifo() {
        let (store, t) = setup();
        let mut c = store.conn();
        let w = t.id.clone();
        let first = issue_in(&mut c, &t, &Request { max_attempts: Some(2), ..req("first") }, 0).unwrap().instruction;
        let second = issue_in(&mut c, &t, &req("second"), 0).unwrap().instruction;
        let a = claim_in(&c, &w, 10).unwrap().unwrap();
        assert_eq!((a.id.as_str(), a.attempts), (first.id.as_str(), 1));
        // The CLI reads its input in order, so the next one can follow before the first is read.
        assert_eq!(claim_in(&c, &w, 10).unwrap().unwrap().id, second.id);
        assert!(claim_in(&c, &w, 10).unwrap().is_none(), "each attempt is claimed once");
        // The process dies with both unread. Both come back, and the older one still goes first.
        assert_eq!(requeue_in(&c, &first.id, "exit", 100).unwrap().as_deref(), Some("pending"));
        assert_eq!(requeue_in(&c, &second.id, "exit", 100).unwrap().as_deref(), Some("pending"));
        assert!(claim_in(&c, &w, 100).unwrap().is_none(), "backing off");
        let again = claim_in(&c, &w, 100 + BACKOFF_MS).unwrap().unwrap();
        assert_eq!((again.id.as_str(), again.attempts), (first.id.as_str(), 2));
        assert!(delivered_text(&again, 2).contains("Redelivered"));
        assert_eq!(requeue_in(&c, &first.id, "exit", 200 + BACKOFF_MS).unwrap().as_deref(), Some("failed"));
        let next = claim_in(&c, &w, 200 + BACKOFF_MS).unwrap().unwrap();
        assert_eq!((next.id.as_str(), next.attempts), (second.id.as_str(), 2));
        assert_eq!(backoff(1), BACKOFF_MS);
        assert_eq!(backoff(2), 2 * BACKOFF_MS);
        assert_eq!(backoff(30), MAX_BACKOFF_MS);
    }

    #[test]
    fn marker_round_trips_and_pins_are_validated() {
        let (store, t) = setup();
        let mut c = store.conn();
                assert!(issue_in(&mut c, &t, &Request { for_commit: Some("abc"), ..req("x") }, 0).is_err());
        let sha = "a".repeat(40);
        let i = issue_in(&mut c, &t, &Request { for_commit: Some(&sha), ..req("x") }, 0).unwrap().instruction;
        assert_eq!(delivered_text(&i, 1), "x");
        assert!(delivered_text(&i, 2).starts_with("[Council] Redelivered") && delivered_text(&i, 2).ends_with("\n\nx"));
        assert_eq!(marker(&i.id), format!("[instruction {}]", i.id));
        assert!(issue_in(&mut c, &t, &req("  "), 0).is_err());
    }

    // ---- End to end, with a fake Claude CLI that echoes what it reads ---------------------------

    use crate::backends::BackendKind;
    use std::time::Duration;

    async fn wait_until(what: &str, mut ok: impl FnMut() -> bool) {
        for _ in 0..300 {
            if ok() { return; }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("timed out waiting until {what}");
    }

    fn phase_of(st: &AppState, id: &str) -> String {
        st.store.conn().query_row("SELECT phase FROM worker_instructions WHERE id=?1", [id], |r| r.get(0)).unwrap()
    }

    fn read_by_worker(t: &Thread) -> Vec<String> {
        let dir = std::path::Path::new(t.worktree_path.as_deref().unwrap());
        std::fs::read_to_string(dir.join(".fake-read")).unwrap_or_default().lines().map(String::from).collect()
    }

    /// The worker dies before reading an instruction, is retried and reads it exactly once. Then
    /// Council "closes" with an instruction handed but unread: it waits while the worker is
    /// stopped, and is delivered once the worker runs again. A newer keyed direction replaces an
    /// older unread one instead of both arriving.
    #[tokio::test]
    async fn instructions_survive_crashes_and_restarts_and_newer_ones_win() {
        let (_home, st, sink, _, proj) = crate::projects::tests::setup(false);
        st.settings.write().unwrap().claude_path = format!("{}/tests/fakes/fake_instruction_claude.py", env!("CARGO_MANIFEST_DIR"));
        let a = st.store.accounts().unwrap().into_iter().find(|a| a.kind == BackendKind::Claude).unwrap();
        let n = super::super::NewThread { project_id: proj.id.clone(), title: "Parser".into(), task: "Build the parser".into(),
            account_id: a.id, profile: "edit_in_worktree".into(), model: None, created_by: "user".into(), issue: None,
            visual: false, cloud: false, device: None, start_from: None };
        let t = super::super::start_thread(st.clone(), sink.clone(), n).await.unwrap();
        wait_until("the task turn ends", || st.store.thread(&t.id).unwrap().status == "idle").await;
        let t = st.store.thread(&t.id).unwrap();

        // 1. Crash before reading. The first attempt is lost with the process.
        let ask = |text: &'static str, key: Option<&'static str>| Request { sender: "Coordinator", text, key, ..Default::default() };
        let (_, first) = issue(&st, &sink, &t, &ask("die-before-reading: fix the off-by-one", None)).await.unwrap();
        wait_until("the crashed attempt is queued again", || phase_of(&st, &first.id) == "pending").await;
        let row = &list(&st, &t.id, 10).unwrap()[0];
        assert_eq!((row.attempts, row.last_error.as_deref()), (1, Some("The worker stopped before reading it")));
        assert!(row.next_at > now_ms(), "backs off before the next attempt");
        assert_eq!(st.store.thread(&t.id).unwrap().status, "failed");
        // A replayed tool call while it waits is the same instruction, not a second one.
        let (again, _) = issue(&st, &sink, &t, &ask("die-before-reading: fix the off-by-one", None)).await.unwrap();
        assert!(again.replay);
        st.store.conn().execute("UPDATE worker_instructions SET next_at=0", []).unwrap();
        reconcile(&st, &sink).await;
        wait_until("the retry is read", || phase_of(&st, &first.id) == "consumed").await;
        let read = read_by_worker(&t);
        assert_eq!(read.iter().filter(|l| l.contains("fix the off-by-one")).count(), 1, "{read:?}");
        assert!(read.last().unwrap().contains("Redelivered after an interruption (attempt 2 of 3)"));
        wait_until("idle", || st.store.thread(&t.id).unwrap().status == "idle").await;

        // 2. Council closes while an instruction is handed but unread.
        let (_, second) = issue(&st, &sink, &t, &ask("also add a test", None)).await.unwrap();
        wait_until("read", || phase_of(&st, &second.id) == "consumed").await;
        super::super::stop_and_wait(&st, &t.id).await;
        let closed = st.store.thread(&t.id).unwrap();
        {
            let mut c = st.store.conn();
            let lost = issue_in(&mut c, &closed, &ask("rename the module", None), now_ms()).unwrap().instruction;
            let lost_handed = claim_in(&c, &closed.id, now_ms()).unwrap().unwrap();
            assert_eq!(lost.id, lost_handed.id);
            c.execute("UPDATE worker_instructions SET handed_generation=?2 WHERE id=?1", params![lost.id, closed.generation]).unwrap();
            c.execute("UPDATE threads SET status='stopped', error='Council was closed while this worker was running. Resume to continue.' WHERE id=?1", [&closed.id]).unwrap();
        }
        let lost = list(&st, &t.id, 1).unwrap().remove(0);
        // Two directions on the same topic were recorded before Council closed, never handed over.
        let older = issue_in(&mut st.store.conn(), &closed, &ask("use the v1 review findings", Some("review")), now_ms()).unwrap();
        let newer = issue_in(&mut st.store.conn(), &closed, &ask("use the v2 review findings", Some("review")), now_ms()).unwrap();
        assert_eq!(newer.superseded, vec![older.instruction.id.clone()]);
        // Startup recovery: the handed one's process is gone.
        reconcile(&st, &sink).await;
        assert_eq!(phase_of(&st, &lost.id), "pending");
        st.store.conn().execute("UPDATE worker_instructions SET next_at=0 WHERE phase='pending'", []).unwrap();
        reconcile(&st, &sink).await;
        assert!(!super::super::is_running(&st, &t.id).await, "a redelivery doesn't restart a stopped worker");
        assert_eq!(phase_of(&st, &lost.id), "pending");

        // 3. The worker runs again: everything still owed arrives once, in order.
        super::super::resume(st.clone(), sink.clone(), &t.id, None).await.unwrap();
        wait_until("running", || super::super::status::RUNNING.contains(&st.store.thread(&t.id).unwrap().status.as_str())
            || st.store.thread(&t.id).unwrap().status == "idle").await;
        reconcile(&st, &sink).await;
        wait_until("the lost one is read", || phase_of(&st, &lost.id) == "consumed").await;
        reconcile(&st, &sink).await;
        wait_until("the newest review direction is read", || phase_of(&st, &newer.instruction.id) == "consumed").await;
        assert_eq!(phase_of(&st, &older.instruction.id), "superseded");
        let read = read_by_worker(&t);
        assert_eq!(read.iter().filter(|l| l.contains("rename the module")).count(), 1, "{read:?}");
        assert!(!read.iter().any(|l| l.contains("v1 review findings")), "{read:?}");
        assert_eq!(read.iter().filter(|l| l.contains("v2 review findings")).count(), 1, "{read:?}");
        let order: Vec<usize> = ["rename the module", "v2 review findings"].iter()
            .map(|w| read.iter().position(|l| l.contains(w)).unwrap()).collect();
        assert!(order[0] < order[1], "FIFO: {read:?}");
        // The worker saw each marker; the timeline shows the plain words.
        assert!(read.iter().filter(|l| l.contains("[Coordinator]")).all(|l| l.contains("[instruction ins-")), "{read:?}");
        let shown: Vec<_> = st.store.items(&t.id, None).unwrap().into_iter().filter(|i| i.label == "Coordinator").map(|i| i.text).collect();
        assert!(shown.contains(&"also add a test".to_string()) && !shown.iter().any(|x| x.contains("[instruction")), "{shown:?}");
        super::super::stop_and_wait(&st, &t.id).await;
    }

    /// A direction pinned to a commit is dropped once the worker's branch has moved on.
    #[tokio::test]
    async fn pinned_instruction_is_dropped_when_the_branch_moves() {
        let (home, st, sink, _, proj) = crate::projects::tests::setup(true);
        let repo = home.path().join("repo");
        let t = st.store.create_thread(&proj.id, "T", "task", "claude", "a", None, "edit_in_worktree", "user").unwrap();
        st.store.set_thread_worktree(&t.id, repo.to_str().unwrap(), None, None).unwrap();
        st.store.set_thread_status(&t.id, "stopped", None).unwrap();
        let t = st.store.thread(&t.id).unwrap();
        let head = super::super::git::git(&repo, &["rev-parse", "HEAD"]).unwrap().trim().to_string();
        let pinned = |text: &'static str, sha: &str| {
            issue_in(&mut st.store.conn(), &t, &Request { sender: "Council", text, for_commit: Some(sha), ..Default::default() }, 0).unwrap().instruction
        };
        let current = pinned("findings for the current commit", &head);
        pump(&st, &sink, &t.id, false).await;
        assert_eq!(phase_of(&st, &current.id), "pending", "still valid; waits for the worker");
        std::fs::write(repo.join("b.txt"), "b").unwrap();
        super::super::git::git(&repo, &["add", "."]).unwrap();
        super::super::git::git(&repo, &["commit", "-qm", "next"]).unwrap();
        pump(&st, &sink, &t.id, false).await;
        assert_eq!(phase_of(&st, &current.id), "superseded");
        let row = list(&st, &t.id, 1).unwrap().remove(0);
        assert!(row.last_error.unwrap().starts_with("Stale: the worker's branch moved"));
        // A done worker gets nothing more.
        let late = pinned("late", &super::super::git::git(&repo, &["rev-parse", "HEAD"]).unwrap().trim().to_string());
        st.store.set_thread_status(&t.id, "done", None).unwrap();
        pump(&st, &sink, &t.id, false).await;
        assert_eq!(phase_of(&st, &late.id), "cancelled");
    }

    /// The same for a worker whose folder Council removed: its branch says where it is.
    #[tokio::test]
    async fn a_pinned_instruction_reaches_a_worker_without_a_folder() {
        let (home, st, sink, _, proj) = crate::projects::tests::setup(true);
        let repo = home.path().join("repo");
        let git = |args: &[&str]| super::super::git::git(&repo, args).unwrap().trim().to_string();
        let old = git(&["rev-parse", "HEAD"]);
        git(&["commit", "-q", "--allow-empty", "-m", "next"]);
        let head = git(&["rev-parse", "HEAD"]);
        git(&["branch", "task"]);
        let t = st.store.create_thread(&proj.id, "T", "task", "claude", "a", None, "edit_in_worktree", "user").unwrap();
        st.store.reserve_branch(&t.id, &proj, "task", "main").unwrap();
        st.store.set_thread_worktree(&t.id, home.path().join("gone").to_str().unwrap(), Some("task"), Some("main")).unwrap();
        st.store.set_thread_status(&t.id, "stopped", None).unwrap();
        st.store.conn().execute("INSERT INTO removed_worktrees VALUES(?1,?2,0,0)", [&t.id, &head]).unwrap();
        let t = st.store.thread(&t.id).unwrap();
        let pinned = |text: &'static str, sha: &str| {
            issue_in(&mut st.store.conn(), &t, &Request { sender: "Council", text, for_commit: Some(sha), ..Default::default() }, 0).unwrap().instruction
        };
        let stale = pinned("findings for an older commit", &old);
        pump(&st, &sink, &t.id, false).await;
        assert_eq!(phase_of(&st, &stale.id), "superseded");
        assert_eq!(deliverable(&st, &t, &pinned("findings for this commit", &head), true).await, Ok(true));
    }

    /// A message is judged by its own instruction, not by an older one with some of the same words.
    #[test]
    fn only_the_same_instruction_shows_that_a_message_arrived() {
        let (store, t) = setup();
        let ask = |text: &str, phase: &str| {
            let i = issue_in(&mut store.conn(), &t, &Request { sender: "Coordinator", text, ..Default::default() }, 1).unwrap().instruction;
            store.conn().execute("UPDATE worker_instructions SET phase=?2 WHERE id=?1", [i.id.as_str(), phase]).unwrap();
            i
        };
        let short = ask("Make it short.", "consumed");
        ask("Drop the header.\n\nMake it short.", "handed");
        let arrived = |text: &str| arrived(&store, &t.id, text).unwrap();
        assert!(arrived("Make it short.") && arrived(&delivered_text(&short, 2)));
        assert!(!arrived("Drop the header.\n\nMake it short."));
        assert!(arrived("The user's own words"));
    }

    /// Codex: only the response to the request that carried the instruction counts. A turn that
    /// was already running when it was sent, and ends without accepting it, does not.
    #[tokio::test]
    async fn codex_consumes_only_on_the_accepting_request() {
        let (_home, st, sink, _, proj) = crate::projects::tests::setup(false);
        let a = st.store.accounts().unwrap().into_iter().find(|a| a.kind == BackendKind::Codex).unwrap();
        let n = super::super::NewThread { project_id: proj.id.clone(), title: "Docs".into(), task: "Write docs".into(),
            account_id: a.id, profile: "edit_in_worktree".into(), model: None, created_by: "user".into(), issue: None,
            visual: false, cloud: false, device: None, start_from: None };
        let t = super::super::start_thread(st.clone(), sink.clone(), n).await.unwrap();
        wait_until("the first turn asks for approval", || st.store.thread(&t.id).unwrap().status == "waiting_for_you").await;
        let t = st.store.thread(&t.id).unwrap();
        // Mid-turn: sent as turn/steer, which this fake never answers.
        let ask = |text: &'static str| Request { sender: "Coordinator", text, ..Default::default() };
        let (_, steered) = issue(&st, &sink, &t, &ask("ignored steer")).await.unwrap();
        assert_eq!(steered.phase, "handed");
        let approval = st.store.items(&t.id, None).unwrap().into_iter().rev()
            .find(|i| i.kind == "approval" && i.status.as_deref() == Some("open")).unwrap();
        super::super::answer(&st, &t.id, &approval.id, true, false).await.unwrap();
        wait_until("the turn ends", || st.store.thread(&t.id).unwrap().status == "idle").await;
        assert_eq!(phase_of(&st, &steered.id), "handed", "the earlier turn's end is no proof");
        // Its reviewer isn't told that the worker had it, only that something may be missing.
        let told = super::super::autopilot::later_instructions(&st.store, &t).unwrap();
        assert!(!told.contains("ignored steer") && told.contains("may not have reached the worker"), "{told}");
        // Idle: a new turn/start whose response accepts it.
        let (_, started) = issue(&st, &sink, &t, &ask("start a new turn")).await.unwrap();
        wait_until("accepted", || phase_of(&st, &started.id) == "consumed").await;
        assert_eq!(phase_of(&st, &steered.id), "handed");
        assert!(super::super::autopilot::later_instructions(&st.store, &t).unwrap().contains("start a new turn"));
        // When the process ends the unaccepted one goes back for another attempt.
        super::super::stop_and_wait(&st, &t.id).await;
        wait_until("requeued", || phase_of(&st, &steered.id) == "pending").await;
    }

    /// A page of workers that stay stopped can't hide others, and a deleted worker's rows close.
    #[tokio::test]
    async fn reconcile_pages_past_waiting_workers() {
        let (_home, st, sink, _, proj) = crate::projects::tests::setup(false);
        let mut ids = vec![];
        for n in 0..(PAGE + 6) {
            let t = st.store.create_thread(&proj.id, "T", "task", "claude", "a", None, "edit_in_worktree", "user").unwrap();
            st.store.set_thread_status(&t.id, "stopped", None).unwrap();
            let t = st.store.thread(&t.id).unwrap();
            let text = format!("instruction {n}");
            let i = issue_in(&mut st.store.conn(), &t, &Request { sender: "Coordinator", text: &text, ..Default::default() }, 0).unwrap().instruction;
            // Already tried once, so background delivery waits for the worker.
            st.store.conn().execute("UPDATE worker_instructions SET attempts=1 WHERE id=?1", [&i.id]).unwrap();
            ids.push((t.id.clone(), i.id));
        }
        // Delete workers spread across the order; their rows must still be reached.
        let mut sorted: Vec<_> = ids.iter().map(|(t, _)| t.clone()).collect();
        sorted.sort();
        let gone = [sorted[0].clone(), sorted[sorted.len() - 1].clone()];
        for g in &gone {
            st.store.conn().execute("DELETE FROM threads WHERE id=?1", [g]).unwrap();
        }
        reconcile(&st, &sink).await;
        reconcile(&st, &sink).await;
        for (t, i) in &ids {
            let want = if gone.contains(t) { "cancelled" } else { "pending" };
            assert_eq!(phase_of(&st, i), want);
        }
    }
}
