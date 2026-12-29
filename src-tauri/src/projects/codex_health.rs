//! How often Council loses its connection to Codex, for whom, in which version, and whether an answer
//! still came (Settings → Optimization). One row per Codex turn. It holds IDs, times and Council's own
//! labels only, never anything a CLI printed. Losing a row never matters to the work itself, so nothing
//! here may fail a turn.

use crate::store::{now_ms, CloudDisconnect, CloudDisconnectCause as Cause, Store};
use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};

/// A turn's end when a local session lost its connection. Cloud turns use their own cause.
const LOCAL: &str = "connection";
/// How many lost turns the page lists.
const RECENT: usize = 12;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum End {
    Completed,
    Failed,
    Stopped,
}

fn init(c: &Connection) -> Result<()> {
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS codex_turns(
            turn TEXT PRIMARY KEY, thread_id TEXT NOT NULL, role TEXT NOT NULL, cloud INTEGER NOT NULL,
            version TEXT NOT NULL, codex TEXT, started_at INTEGER NOT NULL, ended_at INTEGER,
            end TEXT, cause TEXT, exit_code INTEGER, silent_ms INTEGER, answered_at INTEGER);
         CREATE INDEX IF NOT EXISTS codex_turns_thread ON codex_turns(thread_id);
         -- The page is read every few seconds, and a timeline can be long.
         CREATE INDEX IF NOT EXISTS timeline_disconnects ON thread_items(thread_id) WHERE kind='system' AND ref LIKE 'disconnect-%'",
    )?;
    Ok(())
}

/// Says in the log what couldn't be kept, and goes on.
fn keep(what: &str, r: Result<()>) {
    if let Err(e) = r {
        eprintln!("council: couldn't record {what} of a Codex turn: {e:#}");
    }
}

fn role(c: &Connection, thread: &str) -> Result<&'static str> {
    let lead: bool = c.query_row("SELECT EXISTS(SELECT 1 FROM leads WHERE thread_id=?1)", [thread], |r| r.get(0))?;
    // Read-only alone is no review: the coordinator and research run that way too.
    let (kind, origin): (String, String) = c.query_row("SELECT kind,created_by FROM threads WHERE id=?1", [thread], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let reviews = matches!(origin.as_str(), super::autopilot::ORIGIN | crate::orchestration::review_host::OWNER_REVIEW)
        || c.query_row("SELECT EXISTS(SELECT 1 FROM orchestration_tasks WHERE id=?1 AND json_valid(body) AND json_type(body,'$.review_of')='text')", [thread], |r| r.get(0))?;
    Ok(if lead { "lead" } else if kind == "coordinator" { "coordinator" } else if reviews { "reviewer" } else { "worker" })
}

pub(super) fn began(store: &Store, thread: &str, turn: &str, cloud: bool, codex: Option<&str>) {
    let c = store.conn();
    keep("the start", (|| {
        init(&c)?;
        let role = role(&c, thread)?;
        // A busy retry is the same turn starting again.
        c.execute("INSERT OR REPLACE INTO codex_turns(turn,thread_id,role,cloud,version,codex,started_at) VALUES(?1,?2,?3,?4,?5,?6,?7)",
            params![turn, thread, role, cloud, env!("CARGO_PKG_VERSION"), codex, now_ms()])?;
        Ok(())
    })());
}

/// Codex never took this turn (busy, refused, or nothing was started).
pub(super) fn never_began(store: &Store, turn: &str) {
    let c = store.conn();
    keep("the end", (|| {
        init(&c)?;
        c.execute("DELETE FROM codex_turns WHERE turn=?1 AND end IS NULL", [turn])?;
        Ok(())
    })());
}

pub(super) fn ended(store: &Store, thread: &str, turn: &str, end: End) {
    let c = store.conn();
    keep("the end", (|| {
        init(&c)?;
        let now = now_ms();
        let label = match end { End::Completed => "completed", End::Failed => "failed", End::Stopped => "stopped" };
        c.execute("UPDATE codex_turns SET end=?2,ended_at=?3 WHERE turn=?1 AND end IS NULL", params![turn, label, now])?;
        if end == End::Completed {
            c.execute("UPDATE codex_turns SET answered_at=?2 WHERE thread_id=?1 AND end='lost' AND answered_at IS NULL", params![thread, now])?;
        }
        Ok(())
    })());
}

fn label(cause: Cause) -> String {
    serde_json::to_value(cause).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default()
}

/// The first loss of a turn stays, as on the monitor.
pub(super) fn lost(store: &Store, turn: &str, loss: &CloudDisconnect) {
    let c = store.conn();
    keep("the loss", (|| {
        init(&c)?;
        c.execute(
            "UPDATE codex_turns SET end='lost',ended_at=?2,cause=?3,exit_code=?4,silent_ms=max(0,?2-max(started_at,coalesce(?5,0))) WHERE turn=?1 AND end IS NULL",
            params![turn, loss.at, label(loss.cause), loss.exit_code, loss.last_progress])?;
        Ok(())
    })());
}

/// A session on this computer whose turn failed on a lost connection.
pub(super) fn lost_here(store: &Store, turn: &str) {
    let c = store.conn();
    keep("the loss", (|| {
        init(&c)?;
        c.execute("UPDATE codex_turns SET end='lost',ended_at=?2,cause=?3 WHERE turn=?1 AND end IS NULL", params![turn, now_ms(), LOCAL])?;
        Ok(())
    })());
}

/// Codex's own version, for telling whether an update helped. Asked at most every ten minutes.
pub(super) async fn codex_version(program: &std::path::Path) -> Option<String> {
    use std::sync::Mutex;
    static SEEN: Mutex<Option<(std::path::PathBuf, i64, Option<String>)>> = Mutex::new(None);
    if cfg!(test) {
        return None; // The stand-ins count their calls.
    }
    let now = now_ms();
    if let Some((_, _, v)) = SEEN.lock().ok()?.as_ref().filter(|(p, at, _)| p == program && now - at < 10 * 60_000) {
        return v.clone();
    }
    let mut c = tokio::process::Command::new(program);
    c.arg("--version").stdin(std::process::Stdio::null()).kill_on_drop(true);
    // One that doesn't answer isn't asked again for a while either.
    let out = tokio::time::timeout(std::time::Duration::from_secs(2), c.output()).await.ok().and_then(Result::ok);
    let v = out.and_then(|out| version_in(&String::from_utf8_lossy(&out.stdout)));
    *SEEN.lock().ok()? = Some((program.to_owned(), now, v.clone()));
    v
}

/// Only something shaped like a version is kept.
fn version_in(text: &str) -> Option<String> {
    text.split_whitespace().find(|w| {
        w.len() <= 40 && w.contains('.') && w.starts_with(|c: char| c.is_ascii_digit())
            && w.bytes().all(|b| b.is_ascii_alphanumeric() || b".-+".contains(&b))
    }).map(str::to_owned)
}

// ---- the page --------------------------------------------------------------------------------------

#[derive(Debug, Default, Serialize, PartialEq)]
pub struct Health {
    /// Newest version first. Work from before Council kept this has no version.
    pub groups: Vec<Group>,
    pub recent: Vec<Loss>,
}

/// Counted in sessions, so one that was asked again five times counts once.
#[derive(Debug, Default, Clone, Serialize, PartialEq)]
pub struct Group {
    pub version: Option<String>,
    pub codex: Option<String>,
    /// coordinator, lead, worker or reviewer.
    pub role: String,
    pub cloud: bool,
    pub sessions: usize,
    pub lost: usize,
    /// Of the lost ones, those that a later turn got an answer from.
    pub answered: usize,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Loss {
    pub project_id: String,
    pub thread_id: String,
    pub number: i64,
    pub role: String,
    pub at: i64,
    pub why: String,
    /// How long the turn had run, and how long nothing had come before the loss.
    pub ran_ms: Option<i64>,
    pub silent_ms: Option<i64>,
    pub answered: bool,
}

/// Fixed wording per cause.
fn why(cause: &str, exit_code: Option<i32>) -> String {
    if cause == LOCAL {
        return "The connection was lost".into();
    }
    let cause = serde_json::from_value(serde_json::json!(cause)).unwrap_or(Cause::Unknown);
    let text = super::worker::loss_phrase(cause, exit_code).unwrap_or_else(|| "The reason wasn't recorded".into());
    let mut chars = text.chars();
    chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

type Key = (Option<String>, Option<String>, String, bool);

pub(crate) fn read(store: &Store) -> Result<Health> {
    let c = store.conn();
    init(&c)?;
    let mut groups: BTreeMap<Key, Group> = BTreeMap::new();
    // One session can go on after an update. It then counts once for each version.
    let mut q = c.prepare(
        "SELECT version,codex,role,cloud,count(*),sum(lost),sum(lost AND answered) FROM (
            SELECT version,codex,role,cloud,max(end='lost') AS lost,
                   min(CASE WHEN end='lost' THEN answered_at IS NOT NULL ELSE 1 END) AS answered
            FROM codex_turns GROUP BY thread_id,version,codex,role,cloud)
         GROUP BY version,codex,role,cloud")?;
    let rows = q.query_map([], |r| Ok(Group {
        version: r.get(0)?, codex: r.get(1)?, role: r.get(2)?, cloud: r.get(3)?,
        sessions: r.get(4)?, lost: r.get::<_, Option<usize>>(5)?.unwrap_or(0), answered: r.get::<_, Option<usize>>(6)?.unwrap_or(0),
    }))?;
    for g in rows {
        let g = g?;
        groups.insert((g.version.clone(), g.codex.clone(), g.role.clone(), g.cloud), g);
    }
    // When each session's first kept turn began. What came before it is counted from its timeline.
    let kept: HashMap<String, i64> = c.prepare("SELECT thread_id,min(started_at) FROM codex_turns GROUP BY thread_id")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;

    let mut recent = Vec::new();
    let mut q = c.prepare(
        "SELECT t.project_id,n.thread_id,t.number,n.role,n.ended_at,n.cause,n.exit_code,n.ended_at-n.started_at,n.silent_ms,n.answered_at IS NOT NULL
         FROM codex_turns n JOIN threads t ON t.id=n.thread_id WHERE n.end='lost' ORDER BY n.ended_at DESC LIMIT ?1")?;
    for l in q.query_map([RECENT], |r| Ok(Loss {
        project_id: r.get(0)?, thread_id: r.get(1)?, number: r.get(2)?, role: r.get(3)?, at: r.get(4)?,
        why: why(&r.get::<_, String>(5)?, r.get(6)?), ran_ms: r.get(7)?, silent_ms: r.get(8)?, answered: r.get(9)?,
    }))? {
        recent.push(l?);
    }

    // Cloud sessions from before: Council wrote each loss into the thread's timeline, with its cause.
    let mut losses: HashMap<String, Vec<(i64, i64, CloudDisconnect)>> = HashMap::new();
    let mut q = c.prepare("SELECT thread_id,rowid,created_at,data FROM thread_items INDEXED BY timeline_disconnects WHERE kind='system' AND ref LIKE 'disconnect-%' ORDER BY thread_id,rowid")?;
    for row in q.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get(1)?, r.get(2)?, r.get::<_, Option<String>>(3)?)))? {
        let (thread, id, at, data) = row?;
        let Some(d) = data.and_then(|d| serde_json::from_str::<serde_json::Value>(&d).ok()).and_then(|v| serde_json::from_value(v["disconnect"].clone()).ok()) else { continue };
        if kept.get(&thread).is_none_or(|first| at < *first) {
            losses.entry(thread).or_default().push((id, at, d));
        }
    }
    let mut q = c.prepare(
        "SELECT t.id,t.project_id,t.number FROM threads t
         WHERE t.kind='worker' AND t.backend='codex' AND t.cloud=1 AND t.session_id IS NOT NULL")?;
    let old = q.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
    let mut later = c.prepare("SELECT EXISTS(SELECT 1 FROM thread_items WHERE thread_id=?1 AND rowid>?2 AND kind='assistant')")?;
    let mut before = c.prepare("SELECT EXISTS(SELECT 1 FROM thread_items WHERE thread_id=?1 AND kind='assistant' AND created_at<?2)")?;
    for (id, project_id, number) in old {
        if let Some(first) = kept.get(&id).filter(|_| !losses.contains_key(&id)) {
            if !before.query_row(params![id, first], |r| r.get::<_, bool>(0))? { continue; }
        }
        let role = role(&c, &id)?;
        let g = groups.entry((None, None, role.into(), true)).or_insert_with(|| Group { role: role.into(), cloud: true, ..Default::default() });
        g.sessions += 1;
        let Some(lost) = losses.get(&id) else { continue };
        g.lost += 1;
        let mut all = true;
        for (row, _, d) in lost {
            let answered: bool = later.query_row(params![id, row], |r| r.get(0)).optional()?.unwrap_or(false);
            all &= answered;
            recent.push(Loss {
                project_id: project_id.clone(), thread_id: id.clone(), number, role: role.into(), at: d.at, why: why(&label(d.cause), d.exit_code),
                ran_ms: None, silent_ms: d.last_progress.map(|p| (d.at - p).max(0)), answered,
            });
        }
        g.answered += usize::from(all);
    }
    recent.sort_by_key(|l| std::cmp::Reverse(l.at));
    recent.truncate(RECENT);
    let mut groups: Vec<Group> = groups.into_values().collect();
    let order = |v: &Option<String>| v.as_deref().map(|v| v.split(['.', '-']).map(|n| n.parse::<u64>().unwrap_or(0)).collect::<Vec<_>>());
    groups.sort_by(|a, b| (order(&b.version), order(&b.codex)).cmp(&(order(&a.version), order(&a.codex))).then_with(|| a.role.cmp(&b.role)));
    Ok(Health { groups, recent })
}

#[cfg(test)]
#[path = "codex_health_tests.rs"]
mod tests;
