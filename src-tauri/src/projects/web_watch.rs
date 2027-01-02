//! Staying in touch with a Claude web session, and replacing one that went silent.
//!
//! The CLI only queues a message for a web session. It can't read the session, say whether it is
//! alive, or stop it, so "accepted" proves nothing. Two things make up for that:
//!
//! * Check-ins. Every message asks the session to say on a small branch of its own
//!   (`council-status-…`, empty commits, no files) that it read the message, what it is doing and
//!   what it waits for. Council reads that branch with the worker's branch (`listen`).
//! * Turn reports. Where the repository has Council's hook (`.claude/hooks/turn_report.py`), it says
//!   on a second branch when a turn ended and which message that answered. A session that stopped
//!   without a finish line is then asked within minutes (`stopped`). A report never proves that work
//!   is finished, and without the hook everything here works as it did.
//! * Replacement. A session that owes work and shows nothing (no push, no check-in) for `SILENT_MS`
//!   is asked once. When that brings nothing for `SILENT_MS` either (both are shorter where check-ins
//!   are known to arrive, see `patience`), Council starts a fresh session
//!   on the same thread and branch, from the last pushed commit and with everything the old one
//!   never answered (`mind`, `restart`). Nobody has to look for the old session.
//!
//! The new session keeps the branch, so its pull request, reviews and dependents stay valid. An old
//! session that wakes can't end the new one's work: finish lines and check-ins carry the number of
//! the message they answer, and the new session starts with a new number. Nor can it overwrite
//! anything: nobody force-pushes, so the later push is refused until it has merged the earlier one.
use super::{autopilot, claude_cloud, cloud, coordinator, note, web_turns, Sink};
use crate::{backends::{Account, BackendKind}, github, orchestration::web_refusal, state::AppState, store::{now_ms, Store, Thread, WebSession}};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::sync::Arc;

/// A session that owes an answer is silent after this long without a push or a check-in. Council asks
/// it then, and replaces it after the same time again.
pub(crate) const SILENT_MS: i64 = 45 * 60_000;
/// Where check-ins are known to arrive, so that silence means more: a session that never gave a sign,
/// though checking in is the first thing it is asked for, is asked after the first time and replaced
/// after the second. Together that is longer than the slowest of 168 measured sessions took (63 minutes;
/// 95% took under 28).
const NEVER_HEARD_MS: (i64, i64) = (30 * 60_000, 35 * 60_000);
/// One that gave signs before keeps `SILENT_MS` until it is asked, and then has this long. The longest
/// silence measured in a session that finished was 48 minutes.
const UNANSWERED_MS: i64 = 30 * 60_000;
/// The same two times for a reviewer where reviewers' check-ins aren't known to arrive. Of 300 measured
/// ones, none gave a verdict later than 74 minutes after its launch without being asked, and 18 of the 19
/// that Council asked gave it within 76.
const REVIEWER_MS: (i64, i64) = (75 * 60_000, 80 * 60_000);
/// A check-in of any session in the project this recent shows that they arrive.
const CHECKS_IN_MS: i64 = 7 * 24 * 60 * 60_000;
/// A stopped session is asked this long after its report was read: by then its branch and check-ins
/// were read again, with everything it pushed before it stopped.
const STOPPED_MS: i64 = 60_000;
/// What a session pushed just before its turn ended can be read one look (2 minutes) after that end.
const LATE_SIGN_MS: i64 = 3 * 60_000;
/// When Council looks once more for the status branches of finished work.
#[cfg(not(test))]
const CLEAN_AGAIN: std::time::Duration = std::time::Duration::from_secs(5 * 60);
#[cfg(test)]
const CLEAN_AGAIN: std::time::Duration = std::time::Duration::from_secs(1);
/// Fresh sessions for one pushed commit before the coordinator decides.
const RESTARTS: usize = 2;
/// Launches that never left this computer, tried again this often and this many times.
const RETRY_MS: i64 = 10 * 60_000;
const RETRIES: usize = 4;
/// Work nobody has heard of for this long may be overtaken: the coordinator decides about it.
const STALE_MS: i64 = 24 * 60 * 60_000;
/// Another session that went silent this recently makes its account a poor place for the next one.
const TROUBLED_MS: i64 = 6 * 60 * 60_000;
/// What a fresh session gets of the messages its predecessor never answered.
const BACKLOG: usize = 16_000;

const REPORT: &str = "Council-Report";
const TURN: &str = "Council-Turn";
/// Ways a turn fails that no message to the same session can fix.
const BLOCKED: [&str; 6] = ["authentication_failed", "oauth_org_not_allowed", "account_on_hold", "billing_error", "cloud_credential_error", "model_not_found"];
const STOPPED: &str = "Your turn ended without Council's finish line for its last message, so Council takes the work as unfinished. If everything you were asked is done, push the finish line now. If you need an answer, check in with `waiting:` and your question. Otherwise go on with the work.";
const NUDGE: &str = "Council has seen no push and no check-in from you since its last message. Check in now with the command below, even if you are in the middle of something, and then carry on. If Council hears nothing, it hands this work to a new session.";

fn init(c: &rusqlite::Connection) -> Result<()> {
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS web_restarts(
            thread_id TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE, turn INTEGER NOT NULL,
            sha TEXT NOT NULL, session TEXT NOT NULL, account_id TEXT NOT NULL,
            at INTEGER NOT NULL, outcome TEXT NOT NULL DEFAULT 'starting',
            PRIMARY KEY(thread_id, turn))",
    )?;
    Ok(())
}

// ---- check-ins ----

/// The branch this worker's sessions check in on. It never holds files.
pub(crate) fn status_branch(t: &Thread) -> String {
    format!("council-status-{}", named(t).chars().filter(char::is_ascii_alphanumeric).take(12).collect::<String>())
}

/// The thread as its check-ins name it. A reviewer signs its verdict with its thread's id, so that
/// one never goes where others can read it before the verdict.
fn named(t: &Thread) -> String {
    if t.profile == "read_only" { public_id(t) } else { t.id.clone() }
}

/// How the session tells Council that it is alive and what it is doing.
pub(super) fn check_in_rule(t: &Thread, turn: i64) -> String {
    let b = status_branch(t);
    format!(
        "Council can't read this session: only what you push reaches it. So check in with this one command, which changes no files and leaves your work alone (`{b}` is the only other branch you may push): \
         `p=; git fetch -q origin {b} 2>/dev/null && p=\"-p FETCH_HEAD\"; git push -q origin \"$(git commit-tree $(git mktree </dev/null) $p -m \"{REPORT}: {} {turn} working: WHAT YOU ARE DOING\")\":refs/heads/{b}`. \
         Do it right after you read this, before anything that takes longer than 20 minutes, and at least every 30 minutes while you work. If you need an answer, check in with `waiting:` and your question instead of `working:`, then end your turn: Council passes it on and sends you the answer. Everyone who can see the repository can read a check-in, so put no secrets in it. If the command fails, carry on without it. \
         Run builds and tests in the foreground, and never end your turn while something still runs in the background: nothing wakes you when it ends.",
        named(t),
    )
}

#[derive(Debug, Clone, PartialEq)]
struct Report {
    turn: i64,
    waiting: bool,
    text: String,
}

fn parse(message: &str, t: &Thread) -> Option<Report> {
    let line = message.lines().next()?.strip_prefix(REPORT)?.strip_prefix(": ")?.strip_prefix(named(t).as_str())?;
    let (turn, rest) = line.strip_prefix(' ')?.split_once(' ')?;
    let (state, first) = rest.split_once(':').unwrap_or((rest, ""));
    let waiting = match state.trim() {
        "waiting" => true,
        "working" => false,
        _ => return None,
    };
    let more: String = message.lines().skip(1).map(|l| format!("\n{l}")).collect();
    let text: String = format!("{first}{more}").trim().chars().take(600).collect();
    Some(Report { turn: turn.parse().ok()?, waiting, text })
}

// ---- turn reports ----

/// The branch on which the repository's hook reports the end of each turn.
fn turns_branch(t: &Thread) -> String {
    format!("council-status-{}-turns", &public_id(t)[..12])
}

/// The thread in a turn report. Anyone may read those, and a reviewer signs its verdict with its
/// thread's id (`autopilot::read_web_report`), so the id itself is never in one.
pub(super) fn public_id(t: &Thread) -> String {
    format!("{:x}", Sha256::digest(t.id.as_bytes()))
}

/// How the turn that answered message `turn` ended: "finished", "background" (something still runs
/// and wakes the session), or "failed" and why.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct TurnEnd {
    turn: i64,
    state: String,
    uncommitted: bool,
}

fn parse_end(message: &str, t: &Thread) -> Option<TurnEnd> {
    let line = message.lines().next()?.strip_prefix(TURN)?.strip_prefix(": ")?.strip_prefix(public_id(t).as_str())?;
    let (turn, state) = line.strip_prefix(' ')?.split_once(' ')?;
    let kind = |k: &str| (1..=40).contains(&k.len()) && k.bytes().all(|b| b.is_ascii_lowercase() || b == b'_');
    let known = matches!(state, "finished" | "background") || state.strip_prefix("failed ").is_some_and(kind);
    known.then_some(())?;
    Some(TurnEnd { turn: turn.parse().ok()?, state: state.into(), uncommitted: message.lines().any(|l| l == "Uncommitted: yes") })
}

/// The newest end of a turn, and when Council first saw it.
pub(super) fn newest_end(store: &Store, thread: &str) -> Result<Option<(i64, TurnEnd)>> {
    let c = store.conn();
    autopilot::init(&c)?;
    let row: Option<(i64, String)> = c.query_row(
        "SELECT created_at,detail FROM autopilot_actions WHERE thread_id=?1 AND action='turn-end' AND completed=1 ORDER BY created_at DESC,rowid DESC LIMIT 1",
        [thread], |r| Ok((r.get(0)?, r.get(1)?)),
    ).optional()?;
    Ok(row.and_then(|(at, d)| {
        let v: Value = serde_json::from_str(&d).ok()?;
        Some((at, TurnEnd { turn: v["turn"].as_i64()?, state: v["state"].as_str()?.into(), uncommitted: v["uncommitted"].as_bool()? }))
    }))
}

/// The end of the newest message's turn, and when Council first saw it. None while that turn runs,
/// or when nothing reports it. An end from before the message says nothing.
fn turn_end(store: &Store, thread: &str) -> Result<Option<(i64, TurnEnd)>> {
    // A message that never arrived doesn't count.
    let (_, newest) = web_turns::latest(store, thread)?;
    Ok(newest_end(store, thread)?.filter(|(_, e)| e.turn >= newest))
}

/// Whether the session ended its turn for the newest message and only another message makes it go
/// on. A usage limit or an account problem isn't that: asking there changes nothing.
pub(super) fn stopped(store: &Store, thread: &str) -> Result<bool> {
    Ok(turn_end(store, thread)?.is_some_and(|(at, e)| {
        let kind = e.state.strip_prefix("failed ").unwrap_or_default();
        now_ms() - at >= STOPPED_MS && e.state != "background" && kind != "rate_limit" && !BLOCKED.contains(&kind)
    }))
}

/// Read a new turn report from GitHub, if there is one.
pub(super) async fn hear_turn(st: &Arc<AppState>, sink: &Sink, t: &Thread) -> Result<()> {
    let project = st.store.project(&t.project_id)?;
    let repo = project.github_repo.as_deref().context("Missing cloud repository")?;
    let Some(sha) = github::branch_head(st, repo, &turns_branch(t)).await? else { return Ok(()) };
    let read = {
        let c = st.store.conn();
        autopilot::init(&c)?;
        c.query_row("SELECT EXISTS(SELECT 1 FROM autopilot_actions WHERE thread_id=?1 AND sha=?2 AND action IN ('turn-end','no-turn-end'))", params![t.id, sha], |r| r.get::<_, bool>(0))?
    };
    if read {
        return Ok(());
    }
    let message = claude_cloud::commit_message(st, repo, &sha).await?;
    let (given, newest) = web_turns::latest(&st.store, &t.id)?;
    let first = first_turn(&st.store, &t.id)?;
    let end = parse_end(&message, t).filter(|e| (first..=given).contains(&e.turn));
    let (action, detail) = match &end {
        Some(e) => ("turn-end", json!({"turn": e.turn, "state": e.state, "uncommitted": e.uncommitted}).to_string()),
        None => ("no-turn-end", String::new()),
    };
    let new = st.store.conn().execute(
        "INSERT OR IGNORE INTO autopilot_actions(thread_id,sha,action,detail,created_at,completed) VALUES(?1,?2,?3,?4,?5,1)",
        params![t.id, sha, action, detail, now_ms()],
    )? == 1;
    let Some(kind) = end.filter(|e| new && e.turn >= newest).and_then(|e| e.state.strip_prefix("failed ").map(str::to_owned)) else { return Ok(()) };
    let text = format!("Claude ended the session's turn with an error ({kind}).");
    note(st, sink, &t.id, &text);
    if BLOCKED.contains(&kind.as_str()) {
        let text = format!("Thread {} \"{}\" can't go on: {text}", t.number, t.title);
        tell(st, sink, t, &text, "Its Claude account or model has to be put right first, and only the user can do that. If this can't wait, give it to another account: a new review, or a worker whose title says that it continues this thread.").await?;
    }
    Ok(())
}

/// The newest check-in of the session that has the work now, and when Council first saw it.
fn last_report(store: &Store, thread: &str) -> Result<Option<(i64, Report)>> {
    let row: Option<(i64, String)> = {
        let c = store.conn();
        autopilot::init(&c)?;
        c.query_row(
            "SELECT created_at,detail FROM autopilot_actions WHERE thread_id=?1 AND action='report' AND completed=1 ORDER BY created_at DESC,rowid DESC LIMIT 1",
            [thread], |r| Ok((r.get(0)?, r.get(1)?)),
        ).optional()?
    };
    Ok(row.and_then(|(at, d)| {
        let v: Value = serde_json::from_str(&d).ok()?;
        Some((at, Report { turn: v["turn"].as_i64()?, waiting: v["waiting"].as_bool()?, text: v["text"].as_str()?.into() }))
    }))
}

/// The words of the newest check-in, and when Council first saw it.
pub(crate) fn last_words(store: &Store, thread: &str) -> Result<Option<(i64, String)>> {
    Ok(last_report(store, thread)?.map(|(at, r)| (at, r.text)))
}

/// When the session that has the work now last checked in.
pub(super) fn checked_in(store: &Store, thread: &str) -> Result<Option<i64>> {
    Ok(last_report(store, thread)?.map(|(at, _)| at))
}

/// The first message number that belongs to the session that has the work now.
fn first_turn(store: &Store, thread: &str) -> Result<i64> {
    let c = store.conn();
    init(&c)?;
    Ok(c.query_row("SELECT coalesce(max(turn),0) FROM web_restarts WHERE thread_id=?1 AND outcome<>'unsent'", [thread], |r| r.get(0))?)
}

/// Read a new check-in from GitHub, if there is one, and pass on a question.
async fn listen(st: &Arc<AppState>, sink: &Sink, t: &Thread) -> Result<()> {
    let project = st.store.project(&t.project_id)?;
    let repo = project.github_repo.as_deref().context("Missing cloud repository")?;
    let Some(sha) = github::branch_head(st, repo, &status_branch(t)).await? else { return Ok(()) };
    let read = {
        let c = st.store.conn();
        c.query_row("SELECT EXISTS(SELECT 1 FROM autopilot_actions WHERE thread_id=?1 AND sha=?2 AND action IN ('report','no-report'))", params![t.id, sha], |r| r.get::<_, bool>(0))?
    };
    if read {
        return Ok(());
    }
    let message = claude_cloud::commit_message(st, repo, &sha).await?;
    let (given, _) = web_turns::latest(&st.store, &t.id)?;
    // A session that was replaced may wake and check in too. It says nothing about the new one.
    let report = parse(&message, t).filter(|r| r.turn <= given && first_turn(&st.store, &t.id).is_ok_and(|n| r.turn >= n));
    let (action, detail) = match &report {
        Some(r) => ("report", json!({"turn": r.turn, "waiting": r.waiting, "text": r.text}).to_string()),
        None => ("no-report", String::new()),
    };
    st.store.conn().execute(
        "INSERT OR IGNORE INTO autopilot_actions(thread_id,sha,action,detail,created_at,completed) VALUES(?1,?2,?3,?4,?5,1)",
        params![t.id, sha, action, detail, now_ms()],
    )?;
    let Some(r) = report else { return Ok(()) };
    note(st, sink, &t.id, &format!("{}: {}", if r.waiting { "The worker is waiting for an answer" } else { "The worker checked in" }, r.text));
    if r.waiting {
        let text = format!("Thread {} \"{}\" stopped and waits for an answer: {}", t.number, t.title, r.text);
        // An answer to the coordinator or the user is theirs, not the lead's.
        let others = super::leads::others_turn(&st.store.conn(), &t.id)?;
        if !others && super::leads::question(st, sink, t, &text).await {
            return Ok(());
        }
        tell(st, sink, t, &text, "Answer it with message_worker. Ask the user only when the decision is really theirs.").await?;
    }
    Ok(())
}

/// What Council knows about the session, for the coordinator and other tools.
pub(crate) fn summary(store: &Store, t: &Thread) -> Result<Value> {
    let ago = |at: Option<i64>| at.map(|at| (now_ms() - at).max(0) / 60_000);
    let (_, turn) = web_turns::latest(store, &t.id)?;
    let report = last_report(store, &t.id)?;
    let marked = autopilot::head_marked(store, &t.id)?.unwrap_or(-1);
    let read = report.as_ref().is_some_and(|(_, r)| r.turn >= turn) || marked >= turn;
    Ok(json!({
        "last_message_minutes_ago": ago(autopilot::last_message(store, &t.id)?),
        "last_message_read": if read { json!(true) } else { json!("not confirmed") },
        "last_push_seen_minutes_ago": ago(pushed_at(store, &t.id)?),
        "last_check_in": report.map(|(at, r)| json!({"minutes_ago": ago(Some(at)), "state": if r.waiting { "waiting for an answer" } else { "working" }, "text": r.text})),
        "last_turn_ended": turn_end(store, &t.id)?.map(|(at, e)| json!({"minutes_ago": ago(Some(at)), "how": e.state, "uncommitted_changes": e.uncommitted})),
        "finished": web_turns::finished(store, t)?,
        "sessions_replaced": replaced(store, &t.id)?,
        "given_up": given_up(store, t)?,
    }))
}

/// Add what Council knows about its web session to a thread that a client reads.
pub(crate) fn describe(store: &Store, t: &mut Thread) {
    if claude_cloud::applies(t) && t.status == "cloud_pending" {
        t.web_session = web_session(store, t, now_ms())
            .map_err(|e| eprintln!("council: couldn't read the web session of thread {}: {e:#}", t.number)).ok();
    }
}

pub(crate) fn web_session(store: &Store, t: &Thread, now: i64) -> Result<WebSession> {
    let launched = session_since(store, t)?;
    // What a replaced session showed says nothing about the one that has the work now.
    let report = last_report(store, &t.id)?.filter(|(at, _)| *at > launched);
    let pushed = pushed_at(store, &t.id)?.filter(|at| *at > launched);
    let sign = pushed.max(report.as_ref().map(|(at, _)| *at));
    let messaged = autopilot::last_message(store, &t.id)?.unwrap_or(0);
    let recent = |at: i64| now - at < SILENT_MS;
    let waiting = report.as_ref().is_some_and(|(at, r)| r.waiting && sign == Some(*at));
    // A turn that ended stays ended until someone writes to the session, whoever that is. One that left
    // something running goes on by itself.
    let (_, newest) = web_turns::latest(store, &t.id)?;
    let ended = newest_end(store, &t.id)?
        .filter(|(at, e)| *at > launched && e.state != "background" && sign.is_none_or(|s| s <= at + LATE_SIGN_MS))
        // A later message was already there when that turn ended, so the session went on with it.
        .filter(|(at, e)| *at < messaged || e.turn >= newest)
        // A check-in for a later message came after that end, however soon.
        .filter(|(_, e)| report.as_ref().is_none_or(|(_, r)| r.turn <= e.turn));
    // Its finish line can still be on its way.
    let stopped = ended.as_ref().filter(|(at, e)| *at >= messaged && (e.state != "finished" || now - at >= STOPPED_MS));
    // Its turn was over when it was last sent something. Until its next sign nothing shows that it went on.
    // One that gets a message in the middle of its work just works on.
    let resting = ended.as_ref().is_some_and(|(at, _)| *at < messaged)
        || sign.is_some_and(|at| at < messaged) && (waiting || autopilot::head_marked(store, &t.id)?.is_some());
    // Council's own question to a silent session doesn't make it less silent.
    let nudged = event_at(store, &t.id, "nudged")?.is_some_and(|at| at >= messaged);
    let state = if web_turns::finished(store, t)? {
        "finished"
    } else if waiting && sign >= Some(messaged) {
        "asked"
    } else if stopped.is_some() {
        "stopped"
    } else if given_up(store, t)? {
        "quiet"
    } else if resting && recent(messaged) && (!nudged || ended.is_some() || sign.is_some_and(recent)) {
        "messaged"
    } else if sign.is_some_and(recent) && !resting {
        "working"
    } else if sign.is_none() && recent(launched) {
        "starting"
    } else if sign.is_some() && recent(messaged) && !nudged {
        "messaged"
    } else {
        // Council was closed, couldn't reach GitHub, or never followed this session: that is no silence.
        let looked = event_at(store, &t.id, "read")?.max(event_at(store, &t.id, "heard")?);
        if looked.is_some_and(|at| recent(at) || at - sign.unwrap_or(launched) >= SILENT_MS) { "quiet" } else { "unread" }
    };
    Ok(WebSession {
        state,
        sign_at: sign,
        check_in_at: report.as_ref().map(|(at, _)| *at),
        check_in: report.map(|(_, r)| r.text),
        pushed_at: pushed,
        ended: stopped.filter(|_| state == "stopped").map(|(_, e)| e.state.clone()),
    })
}

fn replaced(store: &Store, thread: &str) -> Result<i64> {
    let c = store.conn();
    init(&c)?;
    Ok(c.query_row("SELECT count(*) FROM web_restarts WHERE thread_id=?1 AND outcome='started'", [thread], |r| r.get(0))?)
}

pub(crate) fn pushed_at(store: &Store, thread: &str) -> Result<Option<i64>> {
    let c = store.conn();
    autopilot::init(&c)?;
    Ok(c.query_row("SELECT max(created_at) FROM autopilot_actions WHERE thread_id=?1 AND action='seen' AND completed=1", [thread], |r| r.get(0))?)
}

/// When Claude was last asked for a fresh session and didn't confirm one.
pub(super) fn unconfirmed(store: &Store, thread: &str) -> Result<Option<i64>> {
    let c = store.conn();
    init(&c)?;
    Ok(c.query_row("SELECT at, outcome FROM web_restarts WHERE thread_id=?1 ORDER BY at DESC, turn DESC LIMIT 1", [thread], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
        .optional()?.filter(|(_, outcome)| outcome == "unsure").map(|(at, _)| at))
}

fn event_at(store: &Store, thread: &str, action: &str) -> Result<Option<i64>> {
    let c = store.conn();
    autopilot::init(&c)?;
    Ok(c.query_row("SELECT created_at FROM autopilot_actions WHERE thread_id=?1 AND sha='' AND action=?2 AND completed=1", params![thread, action], |r| r.get(0)).optional()?)
}

/// The last time the session did something, or was sent something.
fn last_event(store: &Store, t: &Thread) -> Result<i64> {
    Ok([t.started_at, pushed_at(store, &t.id)?, autopilot::last_message(store, &t.id)?, last_report(store, &t.id)?.map(|(at, _)| at)]
        .into_iter().flatten().max().unwrap_or(0))
}

/// How long the session has shown nothing and was sent nothing, as far as Council knows.
pub(crate) fn silence(store: &Store, t: &Thread) -> Result<i64> {
    Ok(now_ms() - last_event(store, t)?)
}

/// Its branch shows hours of silence, but its check-ins weren't read since. It may well be at work,
/// for example when Council was closed for a while. Council reads the check-ins only of workers it
/// hands off by itself (`mind`), so for one whose check-ins it never read the branch alone decides.
pub(crate) fn unheard(store: &Store, t: &Thread) -> Result<bool> {
    let last = last_event(store, t)?;
    let silent = |at: i64| at - last >= autopilot::CLAUDE_SILENT_MS;
    let Some(heard) = event_at(store, &t.id, "heard")? else { return Ok(false) };
    Ok(!silent(heard) && event_at(store, &t.id, "read")?.is_some_and(silent))
}

/// Council stopped waiting for this session, and nothing has happened with it since. It takes no
/// slot and no files: all it could still write is its own branch.
pub(crate) fn given_up(store: &Store, t: &Thread) -> Result<bool> {
    Ok(match event_at(store, &t.id, "gave-up")? {
        Some(at) => at >= last_event(store, t)?,
        None => false,
    })
}

// ---- silence ----

/// Whether the session owes work that no other step takes care of: it never pushed, or its push
/// failed review and it was sent something since. A push without a verdict is reviewed instead.
fn owes(st: &AppState, t: &Thread, head: Option<&str>) -> Result<bool> {
    if web_turns::finished(&st.store, t)? {
        return Ok(false);
    }
    let Some(head) = head else { return Ok(true) };
    if autopilot::completed_at(st, &t.id, head, "correct").is_some() {
        return Ok(true);
    }
    let failed = st.store.items_of(&t.id, "review")?.iter().rev()
        .find(|i| i.kind == "review" && autopilot::failed_at(i, head)).map(|i| i.created_at);
    Ok(failed.is_some_and(|at| autopilot::last_message(&st.store, &t.id).ok().flatten().is_some_and(|m| m > at)))
}

fn escalated(st: &AppState, t: &Thread, head: Option<&str>) -> bool {
    head.is_some_and(|h| autopilot::completed_at(st, &t.id, h, "escalate").is_some())
}

const VERBS: [&str; 2] = ["continues", "replaces"];

/// Whether `text` says that it continues or replaces thread `n` or its branch, as in "(replaces T12
/// and T14)". Only what directly follows the verb counts: anything else may just mention it.
fn continues(text: &str, n: i64, branch: Option<&str>) -> bool {
    const LINKS: [&str; 13] = ["and", "the", "thread", "threads", "worker", "workers", "work", "branch", "of", "on", "from", "silent", "stalled"];
    let text = text.to_lowercase();
    let branch = branch.map(str::to_lowercase);
    VERBS.iter().any(|verb| text.match_indices(verb).any(|(i, _)| {
        if text[..i].chars().next_back().is_some_and(char::is_alphanumeric) {
            return false;
        }
        let mut before = "";
        for raw in text[i + verb.len()..].split([' ', '\n', ',', '&', '+']).filter(|w| !w.is_empty()) {
            let word = raw.trim_matches(|c: char| !c.is_alphanumeric());
            let word = word.strip_suffix("'s").unwrap_or(word);
            let number = word.strip_prefix('t').or(Some(word).filter(|_| before.starts_with("thread") || before.starts_with("worker") || before == "and"))
                .and_then(|w| w.parse::<i64>().ok());
            // The colon of "replaces: T12".
            if word.is_empty() && before.is_empty() && raw == ":" {
                continue;
            }
            if number == Some(n) || branch.as_deref() == Some(word) {
                return true;
            }
            if (number.is_none() && !LINKS.contains(&word)) || raw.ends_with(['.', ';', ':', ')']) {
                return false;
            }
            before = word;
        }
        false
    }))
}

/// Whether `new` says in its title or task that it continues or replaces `old`. A player's words in
/// its task say nothing about that.
pub(super) fn takes_over(new: &Thread, old: &Thread) -> bool {
    continues(&format!("{}\n{}", new.title, super::player_reports::without_report(&new.task)), old.number, old.branch.as_deref())
}

/// Whether `new` can be such a worker at all.
pub(super) fn takes_over_any(new: &Thread) -> bool {
    let text = format!("{}\n{}", new.title, new.task).to_lowercase();
    VERBS.iter().any(|v| text.contains(v))
}

/// Newer work that already continues this thread, started by the coordinator or the user. Starting
/// another session here too would do it twice.
pub(crate) fn successor(store: &Store, t: &Thread) -> Result<Option<Thread>> {
    for w in store.threads(Some(&t.project_id))? {
        if w.kind != "worker" || w.number <= t.number || w.profile == "read_only" || w.status == "failed" {
            continue;
        }
        // Taken off the queue before it ever started: nobody did the work there.
        if w.status == "done" && w.started_at.is_none() {
            continue;
        }
        // Work that waits for this thread isn't work that replaces it.
        if crate::orchestration::dispatch::facts(store, &w.id)?["dependencies"].as_array().is_some_and(|d| d.iter().any(|d| d == &t.id)) {
            continue;
        }
        if takes_over(&w, t) {
            return Ok(Some(w));
        }
    }
    Ok(None)
}

/// Whether check-ins of sessions like this one (reviewers, or workers that edit) arrive at all. Where a
/// repository refuses the push, or nobody has checked in lately, silence says less.
fn check_ins_arrive(store: &Store, t: &Thread) -> Result<bool> {
    let c = store.conn();
    autopilot::init(&c)?;
    Ok(c.query_row(
        "SELECT EXISTS(SELECT 1 FROM autopilot_actions a JOIN threads t ON t.id=a.thread_id
            WHERE t.project_id=?1 AND (t.profile='read_only')=?3 AND a.action='report' AND a.completed=1 AND a.created_at>?2)",
        params![t.project_id, now_ms() - CHECKS_IN_MS, t.profile == "read_only"], |r| r.get(0))?)
}

/// When the session that has the work now was launched.
fn session_since(store: &Store, t: &Thread) -> Result<i64> {
    let c = store.conn();
    init(&c)?;
    let restarted: Option<i64> = c.query_row("SELECT max(at) FROM web_restarts WHERE thread_id=?1 AND outcome<>'unsent'", [&t.id], |r| r.get(0))?;
    Ok(restarted.or(t.started_at).unwrap_or(0))
}

/// Whether the session that has the work now ever pushed or checked in.
fn ever_heard(store: &Store, t: &Thread) -> Result<bool> {
    let since = session_since(store, t)?;
    Ok(pushed_at(store, &t.id)?.max(last_report(store, &t.id)?.map(|(at, _)| at)).is_some_and(|at| at > since))
}

/// How long the session may stay silent now: until Council asks it, or, once `asked`, until Council
/// gives it up.
fn patience(store: &Store, t: &Thread, asked: bool) -> Result<i64> {
    let reviewer = t.profile == "read_only";
    if !check_ins_arrive(store, t)? || (reviewer && event_at(store, &t.id, CHECKS_IN)?.is_none()) {
        return Ok(match (reviewer, asked) {
            (false, _) => SILENT_MS,
            (true, false) => REVIEWER_MS.0,
            (true, true) => REVIEWER_MS.1,
        });
    }
    Ok(match (ever_heard(store, t)?, asked) {
        (false, false) => NEVER_HEARD_MS.0,
        (false, true) => NEVER_HEARD_MS.1,
        (true, false) => SILENT_MS,
        (true, true) => UNANSWERED_MS,
    })
}

/// What a reviewer's check-ins say about its session.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Signs {
    /// It asked something, and nobody has answered.
    Waiting,
    /// It has shown nothing for too long.
    Silent,
    /// Neither.
    Fine,
}

/// Read a reviewer's check-ins. It is `reminded` only once. If it showed something after that, or was sent
/// something, it has both waits again: the one before a reminder and the one after.
pub(super) async fn reviewer_signs(st: &Arc<AppState>, sink: &Sink, r: &Thread, reminded: bool) -> Result<Signs> {
    listen(st, sink, r).await?;
    let last = last_event(&st.store, r)?;
    if last_report(&st.store, &r.id)?.is_some_and(|(at, w)| w.waiting && at >= last) {
        return Ok(Signs::Waiting);
    }
    let unanswered = reminded && event_at(&st.store, &r.id, "nudged")?.is_some_and(|at| at >= last);
    let mut wait = patience(&st.store, r, unanswered)?;
    if reminded && !unanswered {
        wait += patience(&st.store, r, true)?;
    }
    let silent = now_ms() - last >= wait;
    Ok(if silent { Signs::Silent } else { Signs::Fine })
}

/// The step that says that a reviewer's brief asked for check-ins. Those from before that weren't asked.
pub(super) const CHECKS_IN: &str = "checks-in";

/// Look after a session whose branch was just read: `head` is its pushed commit, if any. True when
/// the session owes work, so that nothing else has to happen with this commit now.
pub(super) async fn mind(st: &Arc<AppState>, sink: &Sink, t: &Thread, head: Option<&str>) -> Result<bool> {
    // Nothing is expected of it: don't ask GitHub.
    if web_turns::finished(&st.store, t)? {
        return Ok(false);
    }
    // Without its check-ins nothing says that the session is silent.
    if let Err(e) = listen(st, sink, t).await {
        eprintln!("council: couldn't read the check-ins of thread {}: {e:#}", t.number);
        return owes(st, t, head);
    }
    // Only makes Council faster: without it the check-ins decide.
    if let Err(e) = hear_turn(st, sink, t).await {
        eprintln!("council: couldn't read the turn reports of thread {}: {e:#}", t.number);
    }
    autopilot::web_session_event(&st.store, &t.id, "heard")?;
    let last = last_event(&st.store, t)?;
    // Its question waits for the coordinator, not for the session. What it pushed so far is no
    // finished work either, so nobody reviews it meanwhile.
    if last_report(&st.store, &t.id)?.is_some_and(|(at, r)| r.waiting && at >= last) {
        return Ok(true);
    }
    let owed = owes(st, t, head)?;
    if !owed && !escalated(st, t, head) {
        return Ok(false);
    }
    if given_up(&st.store, t)? {
        return Ok(true);
    }
    let now = now_ms();
    let spent = t.account_id.as_deref().is_none_or(|a| crate::chats::exhausted(st, a));
    // Asked already, and nothing has happened since (the question itself is the last message).
    let asked = event_at(&st.store, &t.id, "nudged")?.is_some_and(|at| at >= last);
    if now - last < patience(&st.store, t, asked)? {
        // A branch that had work and is gone was most likely merged.
        let gone = head.is_none() && pushed_at(&st.store, &t.id)?.is_some();
        if owed && !gone && !spent && stopped(&st.store, &t.id)? && successor(&st.store, t)?.is_none() {
            // Once per pushed commit. After that its silence counts, as without a report.
            ask(st, t, autopilot::ask_once(st, sink, t, head.unwrap_or_default(), "ask-stopped", STOPPED).await)?;
        }
        return Ok(owed);
    }
    let next = successor(&st.store, t)?;
    if !owed && next.is_none() {
        return Ok(false);
    }
    // Its branch had work and is gone, most likely merged. Starting over would do it all again.
    if head.is_none() && pushed_at(&st.store, &t.id)?.is_some() {
        give_up(st, sink, t, "The work it had pushed is no longer on its branch, most likely because it was merged, so Council starts nothing over").await?;
        return Ok(true);
    }
    let stale = !asked && now - last >= STALE_MS;
    if let Some(w) = next.filter(|_| asked || spent || stale) {
        give_up(st, sink, t, &format!("Thread {} \"{}\" continues its work, so Council starts no new session here", w.number, w.title)).await?;
        dismiss(st, t).await;
        return Ok(true);
    }
    if stale {
        give_up(st, sink, t, "That was over a day ago, so Council didn't start a new session by itself").await?;
        return Ok(true);
    }
    if !asked && !spent {
        ask(st, t, autopilot::send_step(st, sink, &t.id, NUDGE, || {}).await.map(|_| true))?;
        return Ok(true);
    }
    let sha = head.unwrap_or_default();
    let (started, unsent, tried) = tries(&st.store, &t.id, sha)?;
    if started >= RESTARTS {
        give_up(st, sink, t, &format!("Council already replaced its session {started} times at this point")).await?;
        return Ok(true);
    }
    if unsent >= RETRIES {
        give_up(st, sink, t, "Council couldn't start a new session for it (its timeline says why)").await?;
        return Ok(true);
    }
    if tried.is_some_and(|at| now - at < RETRY_MS) {
        return Ok(true);
    }
    // With its account's usage gone and nowhere else to go, it waits for the reset.
    let Some(account) = next_account(st, t)? else { return Ok(true) };
    let why = format!("The session has shown nothing for {} minutes", (now - last_sign(&st.store, t)?) / 60_000);
    if let Err(e) = Box::pin(restart(st, sink, t, &account, sha, &why)).await {
        eprintln!("council: no new session for thread {} yet: {e:#}", t.number);
    }
    Ok(true)
}

/// Note that the session was asked for a sign, if `sent` says so. Held for a slot or files, the
/// question goes out later. Any other failure is no answer either.
fn ask(st: &AppState, t: &Thread, sent: Result<bool>) -> Result<()> {
    if matches!(sent, Ok(false)) || sent.as_ref().is_err_and(autopilot::waits) {
        return Ok(());
    }
    autopilot::web_session_event(&st.store, &t.id, "nudged")?;
    if let Err(e) = sent {
        eprintln!("council: couldn't ask thread {} for a sign: {e:#}", t.number);
    }
    Ok(())
}

/// The last time the session itself did something.
fn last_sign(store: &Store, t: &Thread) -> Result<i64> {
    Ok([t.started_at, pushed_at(store, &t.id)?, last_report(store, &t.id)?.map(|(at, _)| at)].into_iter().flatten().max().unwrap_or(0))
}

/// At this pushed commit: sessions started, launches that never left this computer since the last
/// of them, and when the newest of those was tried.
fn tries(store: &Store, thread: &str, sha: &str) -> Result<(usize, usize, Option<i64>)> {
    let c = store.conn();
    init(&c)?;
    Ok(c.query_row(
        "WITH s AS (SELECT coalesce(max(turn),0) AS turn, count(*) AS n FROM web_restarts WHERE thread_id=?1 AND sha=?2 AND outcome<>'unsent')
         SELECT (SELECT n FROM s), count(*), max(at) FROM web_restarts WHERE thread_id=?1 AND sha=?2 AND outcome='unsent' AND turn>(SELECT turn FROM s)",
        params![thread, sha],
        |r| Ok((r.get::<_, i64>(0)? as usize, r.get::<_, i64>(1)? as usize, r.get(2)?)),
    )?)
}

/// Something the coordinator has to settle, and how. Without a coordinator only the user can.
async fn tell(st: &Arc<AppState>, sink: &Sink, t: &Thread, text: &str, how: &str) -> Result<()> {
    if st.store.seat_thread(&t.project_id, "coordinator")?.is_some() {
        coordinator::note(st, sink, &t.project_id, format!("[Council] {text}\n{how}")).await;
    } else {
        coordinator::notify_desktop(st, "A worker needs attention", text);
    }
    Ok(())
}

/// Stop waiting: its slot and files go to other work, and the coordinator hears it once.
async fn give_up(st: &Arc<AppState>, sink: &Sink, t: &Thread, why: &str) -> Result<()> {
    let silent = (now_ms() - last_sign(&st.store, t)?) / 60_000;
    autopilot::web_session_event(&st.store, &t.id, "gave-up")?;
    super::rounds::wanted(st, &t.project_id);
    let text = format!("Thread {} \"{}\" has shown nothing for {silent} minutes. {why}. It holds no slot and no files any more. Council never deletes its branch `{}`.", t.number, t.title, t.branch.as_deref().unwrap_or_default());
    note(st, sink, &t.id, &text);
    tell(st, sink, t, &text, "Settle it yourself: mark_worker_done with not_needed=true when it was merged, other work covers it or it isn't needed any more, restart_worker for a fresh session that goes on from its last push. The user has nothing to check or stop.").await?;
    super::queue::recheck_after(st.clone(), sink.clone(), 0);
    Ok(())
}

/// Where a fresh session goes. The same account, unless it is out of usage, Claude refuses it or other
/// sessions went silent there too: the cause isn't visible, and it may be the account.
fn next_account(st: &AppState, t: &Thread) -> Result<Option<Account>> {
    let own = t.account_id.as_deref().context("Missing Claude account")?;
    let troubled: bool = {
        let c = st.store.conn();
        init(&c)?;
        c.query_row("SELECT EXISTS(SELECT 1 FROM web_restarts WHERE account_id=?1 AND at>?2 AND outcome<>'unsent')", params![own, now_ms() - TROUBLED_MS], |r| r.get(0))?
    };
    let refused = web_refusal::held(&st.store, own);
    let spent = refused || crate::chats::exhausted(st, own);
    if troubled || refused || crate::chats::nearly_out(st, own) {
        // Critical work keeps the route it was given.
        if !crate::orchestration::dispatch::critical(&st.store, t)? {
            let (project, all) = (st.store.project(&t.project_id)?, st.store.accounts()?);
            let other = all.iter().filter(|a| a.id != own && a.kind == BackendKind::Claude
                && !crate::chats::nearly_out(st, &a.id) && allowed(st, t, a).is_ok())
                .min_by_key(|a| coordinator::set_aside(&project, &all, a)).cloned();
            if other.is_some() {
                return Ok(other);
            }
        }
    }
    if spent { Ok(None) } else { Ok(Some(st.store.account(own)?)) }
}

fn allowed(st: &AppState, t: &Thread, a: &Account) -> Result<()> {
    crate::orchestration::launch(&st.store, &st.settings(), a, Some(&t.project_id), Some(&t.id), t.model.as_deref(), None).map(|_| ())
}

// ---- replacement ----

/// For the coordinator: replace the session now, whatever Council has tried.
pub(crate) async fn restart_now(st: &Arc<AppState>, sink: &Sink, t: &Thread) -> Result<()> {
    ensure!(claude_cloud::applies(t) && t.profile != "read_only", "Only a Claude web worker that edits can get a fresh session. Use message_worker for thread {}", t.number);
    ensure!(t.status == "cloud_pending", "Thread {} is {}. Only one whose session is still open can get a fresh one", t.number, t.status);
    let project = st.store.project(&t.project_id)?;
    // A branch still at its base has nothing to continue from.
    let read = now_ms();
    let head = match claude_cloud::delivery(st, &project, t).await {
        Ok(head) => head,
        Err(_) if at_base(&st.store, &t.id, read)? => None,
        Err(e) => return Err(e),
    };
    ensure!(head.is_some() || pushed_at(&st.store, &t.id)?.is_none(),
        "The work thread {} had pushed is no longer on its branch, most likely because it was merged. A fresh session would start over. Use mark_worker_done if it was merged, or spawn_worker for what is left", t.number);
    let account = next_account(st, t)?.context("Every Claude account that could take it is out of usage or refused by Claude. Try again after the reset")?;
    Box::pin(restart(st, sink, t, &account, head.as_deref().unwrap_or_default(), "The coordinator asked for a fresh session")).await
}

/// The branch was read since `began`, and has nothing beyond its base.
pub(super) fn at_base(store: &Store, thread: &str, began: i64) -> Result<bool> {
    Ok(event_at(store, thread, "read")?.is_some_and(|at| at >= began) && autopilot::head_read(store, thread)?.is_none())
}

/// Start a fresh session for this thread from `head`, its last pushed commit ("" for none), on
/// `account`. Until Claude is asked for one, any failure puts the old session back. After that the
/// launch counts as made: it is never repeated blindly, and if it went through unnoticed, its
/// check-ins and pushes still count.
///
/// An account that Claude refuses started nothing, so the next one gets its turn at once.
async fn restart(st: &Arc<AppState>, sink: &Sink, t: &Thread, account: &Account, head: &str, why: &str) -> Result<()> {
    let mut account = account.clone();
    loop {
        let Err(e) = restart_on(st, sink, t, &account, head, why).await else { return Ok(()) };
        if !claude_cloud::note_refusal(st, sink, t, &account, &e).await {
            return Err(e);
        }
        match next_account(st, t)? {
            // Each refusal takes one out, so this ends.
            Some(next) if next.id != account.id => account = next,
            _ => return Err(e),
        }
    }
}

async fn restart_on(st: &Arc<AppState>, sink: &Sink, t: &Thread, account: &Account, head: &str, why: &str) -> Result<()> {
    github::enabled(st)?;
    let project = st.store.project(&t.project_id)?;
    // One new cloud session launches at a time (see `start_cloud_thread`).
    let _one = st.cloud_start.clone().try_lock_owned().ok().context("another cloud worker is being launched")?;
    let _sends = claude_cloud::hold_sends(st, &t.id).await;
    let missed = unanswered(st, t, head)?;
    let old = t.session_id.clone().context("No Claude session to replace")?;
    let own = t.account_id.clone().context("Missing Claude account")?;
    let turn;
    let fresh = {
        let _queue = st.queue_lock.lock().await;
        let mut next = t.clone();
        next.session_id = None;
        next.account_id = Some(account.id.clone());
        crate::orchestration::dispatch::require_ready(st, &next)?;
        allowed(st, t, account)?;
        turn = web_turns::begin(&st.store, &t.id)?;
        if let Err(e) = begin(&st.store, t, turn, head, &account.id) {
            web_turns::fail(&st.store, &t.id, turn)?;
            return Err(e);
        }
        st.store.thread(&t.id)?
    };
    let show = |t: &Thread| super::emit(sink, &t.id, "status", json!({"status": t.status, "generation": t.generation, "project_id": t.project_id, "account_id": t.account_id, "session_id": t.session_id}));
    show(&fresh);
    let launched = async {
        let rules = super::worker_rules(st, &fresh);
        let brief = cloud::brief_from(&project, &fresh, &rules, Some(head))?;
        claude_cloud::launch(st, &project, &fresh, account, &format!("{brief}{missed}"), Some(turn)).await
    }.await;
    if launched.as_ref().is_err_and(|e| e.is::<web_refusal::Refused>()) {
        // Asked, and answered with a plain no: as good as never sent.
        st.store.conn().execute("UPDATE threads SET cloud_phase='configured' WHERE id=?1 AND status='starting' AND session_id IS NULL", [&t.id])?;
    }
    let outcome = settle(&st.store, &t.id, turn)?;
    let now = st.store.thread(&t.id)?;
    show(&now);
    let from = if head.is_empty() { "from the start: nothing had been pushed".into() } else { format!("from commit {}", &head[..8]) };
    match (outcome, launched) {
        ("started", _) => {
            autopilot::web_session_messaged(&st.store, &t.id)?;
            super::delivery::log(&st.store, &t.id, "restart", (!head.is_empty()).then_some(head), json!({"why": why}));
            let text = format!("{why}, so Council gave the work to a fresh session on {} ({from}, on the same branch). It has the task and everything the old session never answered.", account.name);
            note(st, sink, &t.id, &text);
            coordinator::note(st, sink, &t.project_id, format!("[Council] Thread {} \"{}\": {text} No action needed.", t.number, t.title)).await;
            dismiss_session(st, &old, &own).await;
            Ok(())
        }
        ("unsure", e) => {
            autopilot::web_session_messaged(&st.store, &t.id)?;
            note(st, sink, &t.id, &format!("{why}. Council asked Claude for a fresh session but got no confirmation: {}. If it did start, its check-ins and pushes count as usual. If not, Council tries again when nothing arrives.", e.err().map(|e| format!("{e:#}")).unwrap_or_default()));
            Ok(())
        }
        (_, e) => {
            web_turns::fail(&st.store, &t.id, turn)?;
            let e = e.err().unwrap_or_else(|| anyhow::anyhow!("the launch ended without a session"));
            note(st, sink, &t.id, &format!("Council couldn't start a fresh session for this work: {e:#}"));
            Err(e)
        }
    }
}

/// Take the old session off the thread and make it launchable once more. The old one is kept in
/// `web_restarts` until the launch has settled.
pub(super) fn begin(store: &Store, t: &Thread, turn: i64, sha: &str, account: &str) -> Result<()> {
    let mut c = store.conn();
    init(&c)?;
    let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let n = tx.execute(
        "UPDATE threads SET status='starting',session_id=NULL,cloud_phase='configured',account_id=?5,error=NULL,updated_at=?6
         WHERE id=?1 AND generation=?2 AND session_id=?3 AND account_id=?4 AND status='cloud_pending'
           AND cloud=1 AND backend='claude' AND kind='worker' AND profile<>'read_only' AND cloud_phase='sent' AND cloud_env IS NOT NULL",
        params![t.id, t.generation, t.session_id, t.account_id, account, now_ms()],
    )?;
    ensure!(n == 1, "The thread changed before its session could be replaced");
    tx.execute(
        "INSERT INTO web_restarts(thread_id,turn,sha,session,account_id,at) VALUES(?1,?2,?3,?4,?5,?6)",
        params![t.id, turn, sha, t.session_id, t.account_id, now_ms()],
    )?;
    tx.commit()?;
    Ok(())
}

/// The launch is over: keep the new session, or put the old one back. "unsent" when Claude was
/// never asked, "unsure" when it was and nothing came back.
fn settle(store: &Store, thread: &str, turn: i64) -> Result<&'static str> {
    let mut c = store.conn();
    let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let (session, phase): (Option<String>, String) = tx.query_row("SELECT session_id,cloud_phase FROM threads WHERE id=?1", [thread], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let outcome = match (&session, phase.as_str()) {
        (Some(_), _) => "started",
        (None, "sent") => "unsure",
        _ => "unsent",
    };
    if session.is_none() {
        tx.execute(
            "UPDATE threads SET (session_id,account_id)=(SELECT session,account_id FROM web_restarts WHERE thread_id=?1 AND turn=?2) WHERE id=?1",
            params![thread, turn],
        )?;
    }
    tx.execute("UPDATE threads SET status='cloud_pending',cloud_phase='sent',error=NULL,updated_at=?2 WHERE id=?1", params![thread, now_ms()])?;
    tx.execute("UPDATE web_restarts SET outcome=?3 WHERE thread_id=?1 AND turn=?2", params![thread, turn, outcome])?;
    tx.commit()?;
    Ok(outcome)
}

/// Settle replacements that Council's exit cut off, before anything else judges those threads.
pub(crate) fn recover(store: &Store) -> Result<()> {
    let open: Vec<(String, i64)> = {
        let c = store.conn();
        init(&c)?;
        let mut q = c.prepare("SELECT r.thread_id,r.turn FROM web_restarts r JOIN threads t ON t.id=r.thread_id WHERE r.outcome='starting' AND t.status='starting'")?;
        let rows = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        rows
    };
    for (thread, turn) in open {
        match settle(store, &thread, turn)? {
            "unsent" => web_turns::fail(store, &thread, turn)?,
            _ => autopilot::web_session_messaged(store, &thread)?,
        }
    }
    Ok(())
}

/// Everything the old session was asked and never reported finished, and findings nobody has sent yet.
fn unanswered(st: &AppState, t: &Thread, head: &str) -> Result<String> {
    let mut parts: Vec<String> = vec![];
    if !head.is_empty() && autopilot::completed_at(st, &t.id, head, "correct").is_none() {
        parts.extend(st.store.items_of(&t.id, "review")?.iter().filter(|i| i.kind == "review" && autopilot::failed_at(i, head)).map(|i| format!("An independent review of commit {} failed:\n{}", &head[..8], i.text)));
    }
    parts.extend(web_turns::unanswered(&st.store, t)?.into_iter().filter(|m| ![NUDGE, STOPPED, autopilot::ASK_FINISH].contains(&m.as_str())));
    if parts.is_empty() {
        return Ok(String::new());
    }
    // The newest matter most.
    let mut left = BACKLOG;
    let mut kept: Vec<String> = vec![];
    for p in parts.into_iter().rev() {
        let p: String = p.chars().take(left).collect();
        left -= p.chars().count();
        kept.push(p);
        if left == 0 {
            break;
        }
    }
    kept.reverse();
    Ok(format!("\n\nThe earlier session was also sent the following and never answered. Do all of it, unless the pushed work already covers it:\n\n{}", kept.join("\n\n---\n\n")))
}

/// Tell a session that its work is over, in case it ever wakes. It can't be stopped from here, and
/// nothing depends on whether this arrives.
async fn dismiss_session(st: &AppState, session: &str, account: &str) {
    let told = async {
        let account = st.store.account(account)?;
        if crate::chats::exhausted(st, &account.id) {
            return Ok(());
        }
        // Not worth waiting for: by then the thread may have been resumed in this session.
        let Some(_use) = st.gate.try_enter(&account.id) else { return Ok(()) };
        let program = crate::setup::find_cli(BackendKind::Claude, &st.settings(), &st.paths.home)?;
        let dir = tempfile::tempdir_in(&st.paths.runtime)?;
        crate::backends::claude::cloud::Client { program: &program, account: &account, cwd: dir.path(), before_dispatch: &|| Ok(()) }
            .send(session, "Council has handed this work to another session. Stop now: ignore every earlier message you haven't handled, push nothing more, start nothing, and end your turn.").await
    }.await;
    if let Err(e) = told {
        eprintln!("council: couldn't tell a replaced session to stop: {e:#}");
    }
}

/// [`dismiss_session`] for the session a thread has now, unless it finished by itself.
pub(crate) async fn dismiss(st: &AppState, t: &Thread) {
    if let (true, Some(session), Some(account)) = (claude_cloud::applies(t) && !web_turns::finished(&st.store, t).unwrap_or(true), &t.session_id, &t.account_id) {
        dismiss_session(st, session, account).await;
    }
}

/// The worker is done: remove the branches of its check-ins and turn reports, which only Council
/// and its sessions write. A session can still report after its last push was read, so look again.
pub(super) fn clean_up(st: &Arc<AppState>, t: &Thread) {
    if !claude_cloud::applies(t) {
        return;
    }
    let (st, t) = (st.clone(), t.clone());
    tokio::spawn(async move {
        for again in [false, true] {
            if again {
                tokio::time::sleep(CLEAN_AGAIN).await;
                // Someone may have sent it on since.
                if !st.store.thread(&t.id).is_ok_and(|t| t.status == "done") {
                    return;
                }
            }
            for b in [status_branch(&t), turns_branch(&t)] {
                if let Err(e) = remove_branch(&st, &t, &b).await {
                    eprintln!("council: couldn't remove branch {b} of thread {}: {e:#}", t.number);
                }
            }
        }
    });
}

async fn remove_branch(st: &AppState, t: &Thread, branch: &str) -> Result<()> {
    github::enabled(st)?;
    let repo = st.store.project(&t.project_id)?.github_repo.context("Missing cloud repository")?;
    github::check_repo(&repo)?;
    if github::branch_head(st, &repo, branch).await?.is_some() {
        let path = format!("repos/{repo}/git/refs/heads/{branch}");
        github::gh(st, &["api", &path, "--method", "DELETE"].map(String::from)).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::projects::git;

    fn worker(store: &Store) -> Thread {
        store.add_account(BackendKind::Claude, "a", None).unwrap();
        let p = store.create_project(&crate::store::ProjectInput { name: "One".into(), short: "one".into(), ..Default::default() }).unwrap();
        store.create_thread(&p.id, "Web", "task", "claude", "a", None, "edit_in_worktree", "user").unwrap()
    }

    #[test]
    fn a_check_in_names_its_worker_and_message() {
        let t = worker(&Store::in_memory().unwrap());
        let line = |rest: &str| format!("{REPORT}: {} {rest}", t.id);
        assert_eq!(parse(&line("3 working: building: step 2"), &t), Some(Report { turn: 3, waiting: false, text: "building: step 2".into() }));
        assert_eq!(parse(&line("0 waiting: Which one?\nA or B"), &t), Some(Report { turn: 0, waiting: true, text: "Which one?\nA or B".into() }));
        for bad in [line("x working: a"), line("1 done: a"), line("working: a"), format!("{REPORT}: other 1 working: a"), format!("a\n{}", line("1 working: a"))] {
            assert_eq!(parse(&bad, &t), None, "{bad}");
        }
    }

    /// The command from the brief, run as a session would run it.
    #[test]
    fn the_check_in_command_works_in_a_real_repository() {
        let t = worker(&Store::in_memory().unwrap());
        let d = tempfile::tempdir().unwrap();
        let (origin, work) = (d.path().join("origin"), d.path().join("work"));
        git::git(d.path(), &["init", "-q", "--bare", origin.to_str().unwrap()]).unwrap();
        git::git(d.path(), &["init", "-q", work.to_str().unwrap()]).unwrap();
        for a in [["config", "user.name", "x"], ["config", "user.email", "x@example.com"], ["remote", "add", "origin"]] {
            let mut a = a.to_vec();
            if a[0] == "remote" { a.push(origin.to_str().unwrap()); }
            git::git(&work, &a).unwrap();
        }
        std::fs::write(work.join("wip"), "unfinished").unwrap();
        let rule = check_in_rule(&t, 4);
        let command = rule.split('`').find(|p| p.starts_with("p=;")).unwrap();
        for what in ["reading", "it's building"] {
            let out = std::process::Command::new("bash").arg("-c").arg(command.replace("WHAT YOU ARE DOING", what)).current_dir(&work).output().unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        }
        let b = status_branch(&t);
        assert_eq!(git::git(&origin, &["rev-list", "--count", &b]).unwrap().trim(), "2", "the second one adds to the first");
        assert!(git::git(&origin, &["ls-tree", "-r", &b]).unwrap().is_empty());
        let message = git::git(&origin, &["log", "-1", "--format=%B", &b]).unwrap();
        assert_eq!(parse(&message, &t), Some(Report { turn: 4, waiting: false, text: "it's building".into() }));
        assert_eq!(git::git(&work, &["status", "--porcelain"]).unwrap().trim(), "?? wip");
    }

    #[test]
    fn a_turn_report_names_its_message_and_how_it_ended() {
        let t = worker(&Store::in_memory().unwrap());
        let line = |rest: &str| format!("{TURN}: {} {rest}", public_id(&t));
        let end = |turn, state: &str, uncommitted| Some(TurnEnd { turn, state: state.into(), uncommitted });
        assert_eq!(parse_end(&line("0 finished\n\nUncommitted: yes"), &t), end(0, "finished", true));
        assert_eq!(parse_end(&line("3 failed rate_limit"), &t), end(3, "failed rate_limit", false));
        for bad in [line("x finished"), line("1 done"), line("1 failed "), line("1 failed <b>"), format!("{TURN}: {} 1 finished", t.id), format!("a\n{}", line("1 finished"))] {
            assert_eq!(parse_end(&bad, &t), None, "{bad}");
        }
    }

    /// The repository's own hook, run as Claude Code runs it, with the messages Council sends.
    #[test]
    fn the_hook_reports_which_message_a_turn_answered() {
        let t = worker(&Store::in_memory().unwrap());
        let d = tempfile::tempdir().unwrap();
        let (origin, work) = (d.path().join("origin"), d.path().join("work"));
        git::git(d.path(), &["init", "-q", "--bare", origin.to_str().unwrap()]).unwrap();
        git::git(d.path(), &["init", "-q", work.to_str().unwrap()]).unwrap();
        git::git(&work, &["remote", "add", "origin", origin.to_str().unwrap()]).unwrap();
        let hook = d.path().join("turn_report.py");
        std::fs::write(&hook, include_str!("../../../.claude/hooks/turn_report.py")).unwrap();
        let run_in = |remote: &str, event: Value| {
            use std::io::Write;
            let mut c = std::process::Command::new("python3").arg("-B").arg(&hook).current_dir(&work)
                .env("CLAUDE_PROJECT_DIR", &work).env("CLAUDE_CODE_REMOTE", remote)
                .stdin(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap();
            c.stdin.take().unwrap().write_all(event.to_string().as_bytes()).unwrap();
            let out = c.wait_with_output().unwrap();
            assert!(out.status.success() && out.stderr.is_empty(), "{}", String::from_utf8_lossy(&out.stderr));
        };
        let run = |event| run_in("true", event);
        let asked = |prompt: String| json!({"hook_event_name": "UserPromptSubmit", "prompt": prompt});
        let stop = json!({"hook_event_name": "Stop", "last_assistant_message": "SECRET", "background_tasks": []});
        let b = turns_branch(&t);
        let newest = || git::git(&origin, &["log", "-1", "--format=%B", &b]).ok().and_then(|m| parse_end(&m, &t)).map(|e| (e.turn, e.state, e.uncommitted));

        let brief = format!("Council requires org/demo at main. {}", claude_cloud::done_rule(&t, 0));

        // Not a session of Council's, or not one in the cloud.
        run(asked("Hello".into()));
        run(stop.clone());
        run_in("false", asked(brief.clone()));
        run(stop.clone());
        run(asked(format!("Why did nobody see `{}`?", claude_cloud::done_line(&t, 0))));
        run(stop.clone());
        assert!(git::git(&origin, &["for-each-ref"]).unwrap().is_empty());

        // A launch says its own line first. The brief may quote another worker's.
        run(asked(format!("{brief}\nFix what wrote `Council-Done: 00000000-aaaa 9`.")));
        run(stop.clone());
        assert_eq!(newest(), Some((0, "finished".into(), false)));
        std::fs::write(work.join("wip"), "unfinished").unwrap();
        run(asked(format!("Look at `Council-Done: 00000000-aaaa 9`.\n\n{}", claude_cloud::done_rule(&t, 1))));
        // Claude's cloud sends it back to work because of that file, and only once.
        run(stop.clone());
        assert_eq!(newest(), Some((0, "finished".into(), false)));
        run(json!({"hook_event_name": "Stop", "background_tasks": [{"id": "x"}]}));
        assert_eq!(newest(), Some((1, "background".into(), true)));
        run(json!({"hook_event_name": "StopFailure", "error": "rate_limit"}));
        assert_eq!(newest(), Some((1, "failed rate_limit".into(), true)));

        // A fresh session in its own checkout adds to the same branch.
        std::fs::remove_file(work.join(".git/council-turn")).unwrap();
        run(asked(format!("Council requires org/demo at main. {}", claude_cloud::done_rule(&t, 2))));
        run(json!({"hook_event_name": "Stop", "stop_hook_active": true}));
        assert_eq!(newest(), Some((2, "finished".into(), true)));
        assert_eq!(git::git(&origin, &["rev-list", "--count", &b]).unwrap().trim(), "4");
        assert!(git::git(&origin, &["ls-tree", "-r", &b]).unwrap().is_empty());
        let public = git::git(&origin, &["log", "--format=%D %B", &b]).unwrap();
        assert!(!public.contains("SECRET") && !public.contains(&t.id[..8]), "{public}");
        assert_eq!(git::git(&work, &["status", "--porcelain"]).unwrap().trim(), "?? wip");
    }

    #[test]
    fn only_work_that_says_so_continues_a_thread() {
        for (text, yes) in [
            ("CI (continues T32)", true), ("CI (replaces T9 and T32)", true), ("CI (replaces T9, T32)", true),
            ("Replaces threads 9 and 32.", true), ("Continues the work of the stalled worker T32: go on.", true),
            ("This continues `council/t32-ci`.", true), ("Continues T32's branch", true), ("CI (replaces: T32)", true),
            ("Continues the parser. T32 stays.", false), ("Replaces the parser, T32 keeps the lexer", false),
            ("Continues T9. T32 is busy", false), ("(continues T9) T32", false), ("after T32", false), ("replaces T323", false),
            ("Don't touch `council/t32-ci`", false), ("discontinues T32", false), ("replaces 32 icons", false),
        ] {
            assert_eq!(continues(text, 32, Some("council/t32-ci")), yes, "{text}");
        }
    }
}
