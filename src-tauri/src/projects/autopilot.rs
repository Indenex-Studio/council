//! Autonomous handoffs (Settings → Workers → "Hand off finished work by itself").
//!
//! With the setting on, Council drives the ordinary lifecycle of a local worker without the user
//! or the coordinator model:
//!
//! 1. A worker's turn ends with committed work ahead of its base: Council starts an independent
//!    local read-only reviewer bound to that exact commit.
//! 2. The reviewer records its verdict with `record_review` and is marked done once its turn ends.
//! 3. A failed verdict goes back to the worker as a correction request. Its next commit is reviewed
//!    again by a fresh reviewer.
//! 4. A pass on the current head marks the worker done through the normal owner path
//!    (`projects::mark_done`), with every existing review, sign-off and queue gate. That releases
//!    its dependents through the existing queue.
//! 5. After too many failed reviews, or when no reviewer can be found, Council stops and tells the
//!    coordinator and the user once.
//! 6. A worker whose process crashes (status `failed`) is resumed by itself after a short backoff,
//!    within the planner's retry budget (`max_retries`) and the local worker limit, and never more
//!    than `CRASH_RESUMES` times at the same commit (`CRASH_RESUMES_TOTAL` in all). After that
//!    Council stops and tells the coordinator and the user once.
//!    Partial work from a crashed turn is never reviewed: the resumed turn has to end first.
//!
//! With Codex reviews on this computer on, an ordinary review has two steps: tests in the cloud by
//! Claude, then Codex here with their results (see `split_review`).
//!
//! Every step is decided from durable facts (the thread, its Git head and the recorded review
//! items) and claimed once in `autopilot_actions` before it runs. The same decision is
//! reconciled on every heartbeat tick, so a restart, a lost status event or a concurrent caller
//! cannot skip or repeat a handoff.
//!
//! The setting changes nothing else: approval answers (`auto_approve`, including Everything),
//! permission profiles, publication gates and visual sign-offs are unchanged. Visual work and the
//! explicit single-use review handoff stay with the coordinator and the user.
//!
//! Codex cloud workers follow the same lifecycle once their remote turn has completed. Their
//! head is the branch on GitHub (the same evidence `record_review` and publication check). With
//! cloud first on, their reviewer is a read-only *Codex cloud* task too (`cloud_review`): it checks
//! out the pushed commit and runs builds and tests in its own cloud environment, so a review puts
//! no load on this computer. It ends its turn with a `COUNCIL_VERDICT: PASS|FAIL|BLOCKED <sha>` line,
//! which Council records through the same checks as `record_review` (the SHA must still be the
//! branch head on GitHub). Council never publishes anything from a reviewer, so its sandbox doesn't
//! have to be read-only. Only when no cloud reviewer can run (no Codex account, a policy that
//! requires another provider) does the review run on this computer, on the commit fetched from
//! GitHub, and Council says why. Corrections go back to the same cloud session.
//!
//! Claude Code cloud (web) sessions report no end of turn. Their brief asks them to end the commit
//! that finishes the assignment with a `Council-Done: <thread id>` trailer. Each later message asks for
//! the same trailer with its own number, so an old finish never stands for new work (`web_turns`).
//! Council polls the assigned branch on GitHub (`claude_facts`, at most every `CLAUDE_POLL_MS`):
//! a head carrying that trailer is finished at once. A head that stays unchanged for
//! `CLAUDE_QUIET_MS` (sessions launched before the trailer existed) or `CLAUDE_QUIET_MARKED_MS`
//! (sessions that were asked for it but never added it) counts as finished too. Council asks the
//! latter once, after `CLAUDE_ASK_FINISH_MS`, whether they are finished. From there the
//! lifecycle is the Codex cloud one: a cloud reviewer, corrections sent to the same web session as
//! a follow-up, and done on a pass. A later push moves the head, so a review never covers a commit
//! the session has since replaced.
//!
//! A cloud reviewer whose stream was lost has an unknown outcome: its remote turn may still run, and
//! Council can't look passively. While Council still monitors the task it asks for the verdict a few
//! times (`ask_lost_review`). When that brings nothing, Council starts one other review of that head
//! with another provider, or wherever one can run after `LOST_REVIEW_MS` without a sign
//! (`replace_lost`): a review only reads, so a second one can't do harm. When that one is lost too,
//! or a launch never returned a task ID, Council tells the coordinator and the user once
//! (`escalate_lost_reviews`). A verdict that arrives later counts.
use super::cloud::Outcome;
use super::{coordinator, corrections, delivery, git, parts, split_review, web_watch::Signs, Sink};
use crate::state::AppState;
use crate::backends::Account;
use crate::store::{now_ms, CloudMonitor, Item, Store, Thread};
use anyhow::{Context, Result};
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;

/// Who started a reviewer this module owns.
pub const ORIGIN: &str = "autopilot";
/// Times a worker gets reported findings back to correct. A round for something a reviewer missed
/// before, or whose commit only took in the base branch, doesn't use this up (`corrections::Cause`).
pub const DEFAULT_CORRECTIONS: u32 = 2;
/// Corrections of every kind, so that nothing goes round forever.
pub const TOTAL_CORRECTIONS: u32 = 6;
/// A claimed step still pending after this long was cut off (Council exited mid-step): the next
/// pass may take it over and run it again.
const STALE_CLAIM_MS: i64 = 5 * 60_000;
/// A reviewer still waiting on someone (a question, a usage limit) this long counts as silent.
const STUCK_REVIEWER_MS: i64 = 30 * 60_000;
/// A cloud reviewer without a live stream or a known outcome is reported this long after its last sign.
const LOST_REVIEW_MS: i64 = CloudMonitor::QUIET_MS;
/// How long after the last sign of a cloud review whose stream was lost Council asks for its verdict,
/// and how often. The Codex launcher gives up on a turn that says nothing for a few minutes (a long
/// build, say) while the turn goes on in the cloud. Codex refuses a message while a turn runs, so
/// asking can't disturb the review, and a refusal says that it is still at work.
const ASK_LOST_MS: i64 = 5 * 60_000;
const ASKS: usize = 8;
/// Answers to that question lost in a row before Council starts another review elsewhere.
const LOST_QUESTIONS: usize = 2;
/// How long after its turn a review that the coordinator started may still get its verdict recorded,
/// or be written to, before it counts as one without a verdict.
const NO_VERDICT_MS: i64 = 10 * 60_000;
/// Reviews of finished workers, and ones that ended without a verdict, are only replaced this long.
const ASKED_RECENTLY_MS: i64 = 2 * 24 * 60 * 60_000;
const ASK_VERDICT: &str = "Council lost the connection to this task before your review ended. If you have finished the review, don't repeat it: reply with your summary and end with the same COUNCIL_VERDICT line as before. If you haven't, finish it first and then reply that way.";
/// Times Council resumes a crashed worker by itself at one commit before it escalates. A new commit
/// is progress, so it starts a new budget, up to `CRASH_RESUMES_TOTAL` for the worker's lifetime.
pub const CRASH_RESUMES: u32 = 2;
pub const CRASH_RESUMES_TOTAL: u32 = 6;
/// Times a cloud patch is tried again after GitHub couldn't be reached.
const PATCH_TRIES: usize = 5;
/// A Claude cloud worker's branch is read from GitHub at most this often.
#[cfg(not(test))]
pub(crate) const CLAUDE_POLL_MS: i64 = 2 * 60_000;
#[cfg(test)]
pub(crate) const CLAUDE_POLL_MS: i64 = 0;
/// A pushed Claude cloud head unchanged this long counts as finished, for sessions launched before
/// Council asked for the finish trailer.
const CLAUDE_QUIET_MS: i64 = 45 * 60_000;
/// The same for sessions that were asked for the trailer and pushed without it.
const CLAUDE_QUIET_MARKED_MS: i64 = 60 * 60_000;
/// Council asks such a session once per head whether it is finished, this long after its last push.
const CLAUDE_ASK_FINISH_MS: i64 = 20 * 60_000;
pub(super) const ASK_FINISH: &str = "Council sees no finish line on your last pushed commit, so its review hasn't started. If you have finished everything you were asked, push that line now. If you are still working, carry on and add it when you finish.";
/// A Claude cloud worker whose branch shows nothing new this long after its launch, last push or last
/// message no longer counts as working.
pub(super) const CLAUDE_SILENT_MS: i64 = 3 * 60 * 60_000;
/// Wait before the first resume after a crash; it doubles for each further one at the same commit.
#[cfg(not(test))]
const RESUME_BACKOFF_MS: i64 = 15_000;
#[cfg(test)]
const RESUME_BACKOFF_MS: i64 = 150;
/// Only a crash this recent (or a resume sequence still under way) is resumed by itself. A worker
/// that failed while Council was closed, or long before, stays with the coordinator and the user.
const RESUME_WINDOW_MS: i64 = 10 * 60_000;

pub fn enabled(st: &AppState) -> bool {
    st.settings().autonomous_handoffs
}

pub(crate) fn init(c: &rusqlite::Connection) -> Result<()> {
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS autopilot_actions(
            thread_id TEXT NOT NULL, sha TEXT NOT NULL, action TEXT NOT NULL,
            detail TEXT, created_at INTEGER NOT NULL, completed INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY(thread_id, sha, action))",
    )?;
    Ok(())
}

/// Claim a step once. Only the caller that inserts the row runs it, and marks it `complete` once
/// its side effect has happened. A claim left pending past `STALE_CLAIM_MS` was cut off by an
/// exit, so exactly one later caller takes it over.
pub(super) fn claim(st: &AppState, thread: &str, sha: &str, action: &str, detail: Option<&str>) -> Result<bool> {
    let c = st.store.conn();
    init(&c)?;
    let now = now_ms();
    if c.execute(
        "INSERT OR IGNORE INTO autopilot_actions(thread_id,sha,action,detail,created_at) VALUES(?1,?2,?3,?4,?5)",
        params![thread, sha, action, detail, now],
    )? == 1 {
        return Ok(true);
    }
    Ok(c.execute(
        "UPDATE autopilot_actions SET created_at=?4 WHERE thread_id=?1 AND sha=?2 AND action=?3 AND completed=0 AND created_at<?5",
        params![thread, sha, action, now, now - STALE_CLAIM_MS],
    )? == 1)
}

/// Write down what a step is about to send.
fn carry(st: &AppState, thread: &str, sha: &str, what: &str) -> Result<()> {
    st.store.conn().execute("UPDATE autopilot_actions SET detail=?3 WHERE thread_id=?1 AND sha=?2 AND action='correct'", params![thread, sha, what])?;
    Ok(())
}

pub(super) fn complete(st: &AppState, thread: &str, sha: &str, action: &str) {
    let _ = st.store.conn().execute(
        "UPDATE autopilot_actions SET completed=1 WHERE thread_id=?1 AND sha=?2 AND action=?3",
        params![thread, sha, action],
    );
}

/// Council took its own label off this commit again.
pub(super) fn unsettle(st: &AppState, thread: &str, sha: &str) {
    release(st, thread, sha, "clear");
}

const CLEAR_WAIT: &str = "clear-wait";

/// A commit that has passed everything and gets `cleared` once the repository's robot accepts it.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct ClearWait {
    /// When its evidence was about to be checked. What the worker is asked from then on may change it.
    pub at: i64,
    pub until: i64,
    /// Decided while Council could write to GitHub by itself, so it needs that still. Otherwise the
    /// user or the coordinator published exactly this commit.
    pub unattended: bool,
    /// The user's own click, which also counts in a paused project.
    pub by_user: bool,
    /// The newer thread that already replaced or continued this work when that was decided.
    pub successor: Option<String>,
}

/// Remember it, also across a restart: `clear_sweep` puts the label on.
pub(super) fn wait_to_clear(st: &AppState, thread: &str, sha: &str, wait: &ClearWait) -> Result<()> {
    let c = st.store.conn();
    init(&c)?;
    c.execute(
        "INSERT OR REPLACE INTO autopilot_actions(thread_id,sha,action,detail,created_at,completed) VALUES(?1,?2,?3,?4,?5,1)",
        params![thread, sha, CLEAR_WAIT, serde_json::to_string(wait)?, wait.at],
    )?;
    Ok(())
}

pub(super) fn clear_wait(st: &AppState, thread: &str, sha: &str) -> Option<ClearWait> {
    let detail: String = st.store.conn().query_row(
        "SELECT detail FROM autopilot_actions WHERE thread_id=?1 AND sha=?2 AND action=?3",
        params![thread, sha, CLEAR_WAIT],
        |r| r.get(0),
    ).ok()?;
    serde_json::from_str(&detail).ok()
}

/// This commit was cleared.
pub(super) fn settle(st: &AppState, thread: &str, sha: &str) {
    release(st, thread, sha, CLEAR_WAIT);
    let _ = claim(st, thread, sha, "clear", None);
    complete(st, thread, sha, "clear");
}

/// Council put the label on for this commit, and nothing has turned the commit down since.
pub(super) fn cleared(st: &AppState, thread: &str, sha: &str) -> bool {
    completed_at(st, thread, sha, "clear").is_some()
}

pub(super) fn settled(st: &AppState, thread: &str, sha: &str) -> bool {
    cleared(st, thread, sha) || turned_down(st, thread, sha)
}

/// The worker's newest timeline entry of this kind.
pub(super) fn newest(st: &AppState, thread: &str, kind: &'static str) -> Result<Option<String>> {
    Ok(st.store.newest_of(thread, kind)?.map(|i| i.id))
}

/// What a commit is judged by: its reviews and the user's decisions on its visuals.
const EVIDENCE: [&str; 2] = ["review", "signoff"];

/// This commit lost its evidence of `kind`, until there is a newer entry of that kind: the verdict
/// that turned it down may not have been recorded. Kept apart from `settle`: a commit cleared by
/// somebody else in the meantime is no reason to take its label off.
pub(super) fn turn_down(st: &AppState, thread: &str, sha: &str, kind: &'static str) {
    let entry = newest(st, thread, kind).ok().flatten();
    let c = st.store.conn();
    let _ = init(&c);
    let _ = c.execute(
        "INSERT INTO autopilot_actions(thread_id,sha,action,detail,created_at,completed) VALUES(?1,?2,?3,?4,?5,1)
         ON CONFLICT(thread_id,sha,action) DO UPDATE SET detail=excluded.detail, created_at=excluded.created_at, completed=1",
        params![thread, sha, format!("clear-refused:{kind}"), entry, now_ms()],
    );
    // Council takes its own label off, so once the commit has passed again it can go back on.
    let _ = c.execute("DELETE FROM autopilot_actions WHERE thread_id=?1 AND sha=?2 AND action IN ('clear',?3)", params![thread, sha, CLEAR_WAIT]);
}

pub(super) fn turned_down(st: &AppState, thread: &str, sha: &str) -> bool {
    EVIDENCE.iter().any(|kind| {
        let at: rusqlite::Result<Option<Option<String>>> = st.store.conn().query_row(
            "SELECT detail FROM autopilot_actions WHERE thread_id=?1 AND sha=?2 AND action=?3 AND completed=1",
            params![thread, sha, format!("clear-refused:{kind}")],
            |r| r.get(0),
        ).optional();
        match at {
            Ok(None) => false,
            Ok(Some(entry)) => newest(st, thread, kind).map_or(true, |now| now == entry),
            Err(_) => true,
        }
    })
}

/// The pull request was merged or closed, so the sweep needn't read it again until a new review.
pub(super) fn close(st: &AppState, thread: &str, reviewed: &str) {
    record(st, thread, reviewed, "pr-closed");
}

/// Record a step that has just been taken.
pub(super) fn record(st: &AppState, thread: &str, sha: &str, action: &str) {
    let _ = claim(st, thread, sha, action, None);
    complete(st, thread, sha, action);
}

pub(super) fn closed(st: &AppState, thread: &str, reviewed: &str) -> bool {
    completed_at(st, thread, reviewed, "pr-closed").is_some()
}

/// Whether handoffs review and correct this worker by themselves.
pub(super) fn drives(st: &AppState, t: &Thread) -> bool {
    enabled_since(st).is_ok_and(|since| eligible(t, since))
}

/// When a completed step was claimed, if it was.
pub(super) fn completed_at(st: &AppState, thread: &str, sha: &str, action: &str) -> Option<i64> {
    st.store.conn().query_row(
        "SELECT created_at FROM autopilot_actions WHERE thread_id=?1 AND sha=?2 AND action=?3 AND completed=1",
        params![thread, sha, action],
        |r| r.get(0),
    ).ok()
}

/// Give a claim back when its step could not start, so the next pass can try again.
pub(super) fn release(st: &AppState, thread: &str, sha: &str, action: &str) {
    let _ = st.store.conn().execute(
        "DELETE FROM autopilot_actions WHERE thread_id=?1 AND sha=?2 AND action=?3",
        params![thread, sha, action],
    );
}

fn set_detail(st: &AppState, thread: &str, sha: &str, action: &str, detail: &str) {
    let _ = st.store.conn().execute(
        "UPDATE autopilot_actions SET detail=?4 WHERE thread_id=?1 AND sha=?2 AND action=?3",
        params![thread, sha, action, detail],
    );
}

/// One claimed step.
#[derive(Debug, Clone)]
pub(crate) struct Claimed {
    pub sha: String,
    pub action: String,
    pub detail: Option<String>,
    pub created_at: i64,
    pub completed: bool,
}

impl Claimed {
    /// Done, or still plausibly running.
    pub(super) fn live(&self, now: i64) -> bool {
        self.completed || self.created_at >= now - STALE_CLAIM_MS
    }
}

/// Steps claimed for a worker, oldest first.
pub(crate) fn history(st: &AppState, thread: &str) -> Result<Vec<Claimed>> {
    let c = st.store.conn();
    init(&c)?;
    let mut q = c.prepare("SELECT sha,action,detail,created_at,completed FROM autopilot_actions WHERE thread_id=? ORDER BY rowid")?;
    let rows = q.query_map([thread], |r| Ok(Claimed { sha: r.get(0)?, action: r.get(1)?, detail: r.get(2)?, created_at: r.get(3)?, completed: r.get(4)? }))?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

/// The first moment handoffs were on, continuously, up to now. Workers started earlier stay
/// with the coordinator and the user, so turning the setting on never sweeps existing work.
fn enabled_since(st: &AppState) -> Result<i64> {
    let c = st.store.conn();
    init(&c)?;
    c.execute(
        "INSERT OR IGNORE INTO autopilot_actions(thread_id,sha,action,created_at,completed) VALUES('','','enabled_since',?1,1)",
        [now_ms()],
    )?;
    Ok(c.query_row("SELECT created_at FROM autopilot_actions WHERE thread_id='' AND action='enabled_since'", [], |r| r.get(0))?)
}

/// Record when handoffs were turned on, or forget it when they are off. Called at start-up and
/// when settings are saved; the heartbeat keeps it in step too.
pub fn sync_enabled(st: &AppState) {
    if enabled(st) {
        let _ = enabled_since(st);
    } else {
        disabled(st);
    }
}

fn disabled(st: &AppState) {
    let c = st.store.conn();
    if init(&c).is_ok() {
        let _ = c.execute("DELETE FROM autopilot_actions WHERE thread_id='' AND action='enabled_since'", []);
    }
}

/// One recorded verdict on a worker, as `record_review` saved it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Verdict {
    pub sha: String,
    pub passed: bool,
    pub by_thread: String,
    pub by_account: Option<String>,
    pub summary: String,
}

/// Whether an independent review passed what this worker has now: its newest commit, and nothing
/// asked of it since that the commit doesn't answer. A worker on another machine is read there.
pub(crate) async fn passed(st: &AppState, t: &Thread) -> Result<bool> {
    let web = super::claude_cloud::applies(t);
    let head = if web {
        // A branch that is gone was most likely merged: then its last commit counts.
        match super::claude_cloud::delivery(st, &st.store.project(&t.project_id)?, t).await? {
            Some(head) => head,
            None => match last_seen(&st.store, &t.id)? { Some(head) => head, None => return Ok(false) },
        }
    } else {
        super::current_head(st, t).await?
    };
    let items = st.store.items_of(&t.id, "review")?;
    let last = items.iter().rev().find_map(|i| verdicts(std::slice::from_ref(i)).pop().filter(|v| v.sha == head).map(|v| (i.created_at, v.passed)));
    let Some((at, true)) = last else { return Ok(false) };
    if split_review::due(st, t, &head).is_some() {
        return Ok(false);
    }
    Ok(!web || super::web_turns::finished(&st.store, t)? || last_message(&st.store, &t.id)?.is_none_or(|m| m <= at))
}

/// The newest commit Council ever saw on this worker's branch.
fn last_seen(store: &Store, thread: &str) -> Result<Option<String>> {
    let c = store.conn();
    init(&c)?;
    Ok(c.query_row("SELECT sha FROM autopilot_actions WHERE thread_id=?1 AND action='seen' AND completed=1 ORDER BY created_at DESC,rowid DESC LIMIT 1", [thread], |r| r.get(0)).optional()?)
}

/// Whether this review entry is a verdict that turned `head` down.
pub(super) fn failed_at(item: &Item, head: &str) -> bool {
    verdicts(std::slice::from_ref(item)).iter().any(|v| !v.passed && v.sha == head)
}

/// Every verdict on this worker that still stands, oldest first.
pub(super) fn verdicts_of(st: &AppState, t: &Thread) -> Result<Vec<Verdict>> {
    Ok(verdicts(&st.store.items_of(&t.id, "review")?))
}

/// Its reviews and its last message: all of a timeline that says how its work stands.
fn review_state(st: &AppState, t: &Thread) -> Result<Vec<Item>> {
    let mut items = st.store.items_of(&t.id, "review")?;
    items.extend(st.store.newest_of(&t.id, "assistant")?);
    Ok(items)
}

fn verdicts(items: &[Item]) -> Vec<Verdict> {
    items.iter().filter_map(verdict).collect()
}

/// The verdict in this timeline entry, if it is one that still stands.
pub(super) fn verdict(i: &Item) -> Option<Verdict> {
    if i.kind != "review" || i.status.as_deref() == Some("stale") {
        return None;
    }
    let d = i.data.as_ref().filter(|d| d["invalidated"] != true)?;
    Some(Verdict {
        sha: d["expected_sha"].as_str().or(d["commit"].as_str())?.to_string(),
        passed: d["passed"].as_bool()?,
        by_thread: d["by_thread"].as_str().unwrap_or_default().to_string(),
        by_account: d["by_account"].as_str().map(String::from),
        summary: i.text.clone(),
    })
}

/// What a worker's saved state calls for. Pure, so the rules are tested without processes.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Step {
    /// Nothing to do now (running, no commits, waiting for a reviewer, already handled).
    Wait,
    /// Uncommitted changes after a finished turn: ask the worker to commit once.
    Commit,
    /// Start `count` more reviewers for this head.
    Review { count: usize },
    /// Finished its turn with committed work, without saying that it is ready: ask once.
    AskReady,
    /// A finished part goes to the owner of the whole instead of a reviewer.
    HandOver,
    /// Send the failed verdicts at this head back to the worker.
    Correct { findings: Vec<String> },
    /// The worker's process crashed: resume it (the `attempt`th time at this head).
    Resume { attempt: u32 },
    /// Passed: mark done through the owner path.
    Done,
    /// Out of corrections or reviewers: tell the coordinator and the user once.
    Escalate { reason: String },
}

#[derive(Debug, Clone)]
pub(crate) struct Facts {
    pub idle: bool,
    /// The worker's process ended without finishing its turn (crash, failed turn).
    pub failed: bool,
    /// Crash resumes already claimed at this head, and for any head.
    pub resumes: u32,
    pub resumes_total: u32,
    pub head: String,
    pub ahead: bool,
    pub dirty: bool,
    pub verdicts: Vec<Verdict>,
    /// Reviewers already started for this head.
    pub reviewers: usize,
    /// Reviewers started for this head that ended without a verdict.
    pub silent_reviewers: usize,
    /// Cloud reviewers started for this head without a verdict whose outcome is unknown.
    pub unknown_reviewers: usize,
    /// Reviewers started for this head whose environment couldn't run the required checks, by what
    /// they said. Neither a verdict nor silence: another reviewer would miss the same tools.
    pub blocked_reviewers: Vec<String>,
    /// Corrections of reported findings already sent, for any head, and corrections of every kind.
    pub corrections: u32,
    pub corrections_total: u32,
    /// What a correction of this head would be for.
    pub cause: corrections::Cause,
    /// One of them was for this head: it may still be on its way or being answered.
    pub corrected: bool,
    /// Reviewers with a verdict on this head that hold none of the slots `reviewers` counts.
    pub answered_elsewhere: usize,
    /// Distinct passing accounts this worker needs (two for critical work).
    pub required: usize,
    /// How many of its two steps this head passed, when it is reviewed that way (see `split_review`).
    /// Who passed it matters there, so accounts aren't counted.
    pub steps: Option<usize>,
    /// It owns a deliverable, so only its own word sends a commit to review (see `delivery`).
    pub owned: bool,
    pub ready: bool,
    /// It does a part of somebody else's deliverable.
    pub part: bool,
    /// Reviews of this head that the coordinator started and that may still give a verdict.
    pub asked: usize,
}

impl Facts {
    /// The latest verdict per reviewer at this exact head. Earlier heads never count.
    fn latest(&self) -> Vec<&Verdict> {
        let mut latest: Vec<&Verdict> = vec![];
        for v in self.verdicts.iter().filter(|v| v.sha == self.head) {
            latest.retain(|l| l.by_thread != v.by_thread);
            latest.push(v);
        }
        latest
    }

    /// Reviews of this head that may still give a verdict.
    fn outstanding(&self) -> usize {
        let answered = self.latest().len().saturating_sub(self.answered_elsewhere);
        outstanding(self.reviewers, answered, self.silent_reviewers, self.blocked_reviewers.len(), self.unknown_reviewers) + self.asked
    }
}

/// How many of Council's own `started` reviewers may still give a verdict.
fn outstanding(started: usize, answered: usize, silent: usize, blocked: usize, unknown: usize) -> usize {
    started.saturating_sub(answered + silent + blocked).max(unknown)
}

pub(crate) fn decide(f: &Facts) -> Step {
    if f.failed {
        if f.resumes >= CRASH_RESUMES {
            return Step::Escalate {
                reason: format!("its process stopped unexpectedly {} times at this commit; Council resumed it {} times by itself", f.resumes + 1, f.resumes),
            };
        }
        if f.resumes_total >= CRASH_RESUMES_TOTAL {
            return Step::Escalate {
                reason: format!("its process keeps stopping unexpectedly; Council resumed it {} times by itself", f.resumes_total),
            };
        }
        return Step::Resume { attempt: f.resumes + 1 };
    }
    if !f.idle {
        return Step::Wait;
    }
    if f.dirty {
        return Step::Commit;
    }
    if !f.ahead {
        return Step::Wait;
    }
    if f.part {
        return if f.ready { Step::HandOver } else { Step::AskReady };
    }
    let latest = f.latest();
    let failed: Vec<String> = latest.iter().filter(|v| !v.passed).map(|v| v.summary.clone()).collect();
    // Someone else's verdict never stands in for a review that may still be running.
    let outstanding = f.outstanding();
    if !failed.is_empty() {
        // The owner gets everybody's findings in one handoff, not one correction per reviewer.
        if outstanding > 0 && !f.corrected {
            return Step::Wait;
        }
        // The last correction uses up the limit before its turn starts, while this head still stands.
        // `Correct` can't be claimed twice, and escalates once that turn ends without a new commit.
        if f.corrections >= DEFAULT_CORRECTIONS && f.cause == corrections::Cause::Finding && !f.corrected {
            return Step::Escalate {
                reason: format!("failed review {} times; the correction limit is {DEFAULT_CORRECTIONS}", f.corrections_total + 1),
            };
        }
        if f.corrections_total >= TOTAL_CORRECTIONS && !f.corrected {
            return Step::Escalate {
                reason: format!("failed review {} times; after {TOTAL_CORRECTIONS} corrections of any kind Council doesn't go on by itself", f.corrections_total + 1),
            };
        }
        return Step::Correct { findings: failed };
    }
    let mut accounts: Vec<&str> = latest.iter().filter(|v| v.passed).map(|v| v.by_account.as_deref().unwrap_or(v.by_thread.as_str())).collect();
    accounts.sort();
    accounts.dedup();
    let passes = f.steps.unwrap_or(accounts.len());
    if passes >= f.required {
        return Step::Done;
    }
    if outstanding > 0 {
        return Step::Wait;
    }
    // A checkpoint is nobody's business but its author's.
    if f.owned && !f.ready {
        return Step::AskReady;
    }
    if let Some(why) = f.blocked_reviewers.first() {
        return Step::Escalate {
            reason: format!("it has no finding against it, but the reviewer's cloud environment can't run the required checks. Fix that environment, then start another review of this commit. The worker has nothing to correct. The reviewer said: {why}"),
        };
    }
    if f.silent_reviewers > 0 && f.reviewers > f.required {
        return Step::Escalate { reason: "its reviewers ended without recording a verdict".into() };
    }
    Step::Review { count: f.required - passes }
}

/// Workers this module drives: edit workers with their own branch, started while the setting was
/// on, either local (with their worktree) or a Codex cloud task with a confirmed session.
fn eligible(t: &Thread, since: i64) -> bool {
    t.started_at.map_or(true, |at| at >= since)
        && t.kind == "worker"
        && !t.visual
        && t.created_by != ORIGIN
        && t.created_by != crate::orchestration::review_host::OWNER_REVIEW
        && matches!(t.profile.as_str(), "edit_in_worktree" | "edit_and_push")
        && t.branch.is_some()
        && if t.cloud { codex_cloud(t) || claude_cloud(t) } else { t.worktree_path.is_some() }
}

/// Why automatic handoffs will never review this finished worker, or None when they will.
/// `since` is when handoffs were turned on (None: off). Mirrors `eligible`, for the dashboard.
pub(crate) fn untracked(t: &Thread, since: Option<i64>) -> Option<&'static str> {
    let Some(since) = since else { return Some("automatic handoffs are off") };
    if t.created_by == ORIGIN || t.created_by == crate::orchestration::review_host::OWNER_REVIEW {
        return Some("it is a review");
    }
    if !matches!(t.profile.as_str(), "edit_in_worktree" | "edit_and_push") {
        return Some(if t.profile == "read_only" { "read-only tasks are not reviewed" } else { "this kind of task is not reviewed" });
    }
    if t.visual {
        return Some("visual work waits for your sign-off");
    }
    if t.branch.is_none() {
        return Some("it has no branch");
    }
    if t.started_at.is_some_and(|at| at < since) {
        return Some("it started before automatic handoffs were on");
    }
    if !(if t.cloud { codex_cloud(t) || claude_cloud(t) } else { t.worktree_path.is_some() }) {
        return Some(if t.cloud { "its cloud session was never confirmed" } else { "it has no worktree" });
    }
    debug_assert!(eligible(t, since));
    None
}

/// When handoffs were turned on, without recording it (for read-only callers).
pub(crate) fn handoffs_since(st: &AppState) -> Option<i64> {
    if !enabled(st) {
        return None;
    }
    let c = st.store.conn();
    // Not recorded yet: the first handoff records now, so everything started earlier is left alone.
    Some(
        c.query_row("SELECT created_at FROM autopilot_actions WHERE thread_id='' AND action='enabled_since'", [], |r| r.get(0))
            .unwrap_or_else(|_| now_ms()),
    )
}

/// A Claude Code web session with a verified launch receipt.
fn claude_cloud(t: &Thread) -> bool {
    super::claude_cloud::applies(t) && super::claude_cloud::session(t).is_ok() && t.status != "starting"
}

/// The Claude cloud launch asked this session for the finish trailer.
pub(crate) fn promise_finish_marker(st: &AppState, thread: &str) -> Result<()> {
    let c = st.store.conn();
    init(&c)?;
    c.execute(
        "INSERT OR IGNORE INTO autopilot_actions(thread_id,sha,action,created_at,completed) VALUES(?1,'','finish-marker',?2,1)",
        params![thread, now_ms()],
    )?;
    Ok(())
}

fn promised_finish_marker(st: &AppState, thread: &str) -> bool {
    completed_at(st, thread, "", "finish-marker").is_some()
}

/// What a verified push by a Claude cloud worker means, for its thread and the coordinator.
pub(crate) fn claude_push_note(st: &AppState) -> &'static str {
    if enabled(st) {
        "Council starts an independent review once the session marks its last commit finished, or when the branch stays unchanged for a while."
    } else {
        "This may be a checkpoint. Confirm completion in Claude before review."
    }
}

/// Whether this Claude cloud worker's branch is due another GitHub read. Each read is two or three
/// GitHub requests, and the heartbeat visits every pending session each 30 seconds.
fn claude_poll_due(st: &AppState, thread: &str) -> bool {
    let now = now_ms();
    let mut polls = st.claude_polls.lock().unwrap_or_else(|p| p.into_inner());
    if polls.get(thread).is_some_and(|at| now - at < st.claude_poll_ms.load(std::sync::atomic::Ordering::Relaxed)) {
        return false;
    }
    polls.insert(thread.to_string(), now);
    true
}

/// A message that waited for a slot or files must not wait for the next poll too: new work would
/// take them first. Once the planner lets it through, its branch is read right away. Until then it
/// keeps waiting without asking GitHub.
fn held_read_due(st: &AppState, t: &Thread) -> Result<bool> {
    let held = || st.autopilot_held.lock().unwrap_or_else(|p| p.into_inner());
    if !held().early_read.contains(&t.id) {
        return Ok(false);
    }
    if crate::orchestration::dispatch::hold(st, t)?.is_some() {
        held().waiting.insert(t.id.clone());
        return Ok(false);
    }
    held().early_read.remove(&t.id);
    Ok(true)
}

/// Record something that happened to a Claude web session now, replacing the last time it did.
pub(super) fn web_session_event(store: &Store, thread: &str, action: &str) -> Result<()> {
    let c = store.conn();
    init(&c)?;
    c.execute(
        "INSERT INTO autopilot_actions(thread_id,sha,action,created_at,completed) VALUES(?1,'',?2,?3,1)
         ON CONFLICT(thread_id,sha,action) DO UPDATE SET created_at=excluded.created_at",
        params![thread, action, now_ms()],
    )?;
    Ok(())
}

/// A message reached this Claude web session, or may have, now.
pub(crate) fn web_session_messaged(store: &Store, thread: &str) -> Result<()> {
    web_session_event(store, thread, "messaged")
}

/// Its branch was just read on GitHub, with this pushed head if any. A head is `seen` from the
/// first read that finds it, and `read` names the newest one.
pub(crate) fn web_session_read(store: &Store, thread: &str, head: Option<&str>) -> Result<()> {
    if let Some(head) = head {
        let c = store.conn();
        init(&c)?;
        c.execute(
            "INSERT OR IGNORE INTO autopilot_actions(thread_id,sha,action,created_at,completed) VALUES(?1,?2,'seen',?3,1)",
            params![thread, head, now_ms()],
        )?;
    }
    web_session_event(store, thread, "read")?;
    store.conn().execute("UPDATE autopilot_actions SET detail=?2 WHERE thread_id=?1 AND sha='' AND action='read'", params![thread, head])?;
    Ok(())
}

/// The branch head that was read last, if anything was pushed.
pub(super) fn head_read(store: &Store, thread: &str) -> Result<Option<String>> {
    let c = store.conn();
    init(&c)?;
    Ok(c.query_row("SELECT detail FROM autopilot_actions WHERE thread_id=?1 AND sha='' AND action='read'", [thread], |r| r.get(0))
        .optional()?.flatten())
}

/// The files a web worker's branch changed at `head`, once GitHub listed them.
pub(super) fn files_at(store: &Store, thread: &str, head: &str) -> Result<Option<Vec<String>>> {
    let c = store.conn();
    init(&c)?;
    let list: Option<String> = c.query_row(
        "SELECT detail FROM autopilot_actions WHERE thread_id=?1 AND sha=?2 AND action='files' AND completed=1",
        params![thread, head], |r| r.get(0)).optional()?;
    Ok(list.map(|l| serde_json::from_str(&l)).transpose()?)
}

pub(super) fn record_files(store: &Store, thread: &str, head: &str, files: &std::collections::BTreeSet<String>) -> Result<()> {
    store.conn().execute(
        "INSERT OR REPLACE INTO autopilot_actions(thread_id,sha,action,detail,created_at,completed) VALUES(?1,?2,'files',?3,?4,1)",
        params![thread, head, serde_json::to_string(files)?, now_ms()])?;
    Ok(())
}

/// [`files_at`] the head that was read last. None when nothing was pushed, or not known.
pub(crate) fn changed_files(store: &Store, thread: &str) -> Result<Option<Vec<String>>> {
    let Some(head) = head_read(store, thread)? else { return Ok(None) };
    files_at(store, thread, &head)
}

/// When Council last decided that this web session head is over: it went quiet, or its review began.
fn judged_at(store: &Store, thread: &str, head: &str) -> Result<Option<i64>> {
    Ok(store.conn().query_row(
        "SELECT max(created_at) FROM autopilot_actions WHERE thread_id=?1 AND sha=?2 AND completed=1 AND (action='quiet' OR action LIKE 'review:%')",
        params![thread, head],
        |r| r.get(0),
    )?)
}

/// Whether the web session's head read last still answers everything it was sent: it carries the
/// newest message's mark, or was judged over after that message.
pub(crate) fn web_session_settled(store: &Store, t: &Thread) -> Result<bool> {
    if super::web_turns::finished(store, t)? {
        return Ok(true);
    }
    let Some(head) = head_read(store, &t.id)? else { return Ok(false) };
    Ok(judged_at(store, &t.id, &head)? > last_message(store, &t.id)?)
}

/// The turn that the head read last marks as finished (see `web_turns`), if it is marked.
pub(crate) fn head_marked(store: &Store, thread: &str) -> Result<Option<i64>> {
    let c = store.conn();
    init(&c)?;
    let turn: Option<Option<String>> = c.query_row(
        "SELECT m.detail FROM autopilot_actions r JOIN autopilot_actions m ON m.thread_id=r.thread_id AND m.sha=r.detail
         WHERE r.thread_id=? AND r.sha='' AND r.action='read' AND m.action='marked' AND m.completed=1",
        [thread],
        |r| r.get(0),
    ).optional()?;
    // Marks from before messages were numbered have no detail.
    Ok(turn.map(|n| n.and_then(|n| n.parse().ok()).unwrap_or(0)))
}

/// When this worker was last sent a message. A failed one never arrived; a retry of it
/// keeps its first receipt, so `messaged` has the time it did.
pub(super) fn last_message(store: &Store, thread: &str) -> Result<Option<i64>> {
    let c = store.conn();
    init(&c)?;
    Ok(c.query_row(
        "SELECT max(at) FROM (
             SELECT created_at AS at FROM thread_items WHERE thread_id=?1 AND kind='user' AND coalesce(status,'')<>'failed'
             UNION ALL SELECT created_at FROM autopilot_actions WHERE thread_id=?1 AND action='messaged')",
        [thread],
        |r| r.get(0),
    )?)
}

/// Whether a Claude web session is likely still working, so that it keeps its planner slot.
/// It is `cloud_pending` from launch until it is marked done, which says nothing by itself. It
/// stops counting once it marked its latest message finished, once its latest push or check-in went quiet or
/// was handed to the user, or when a read of its branch finds nothing new `CLAUDE_SILENT_MS` after
/// its launch, last push or last message. Time while Council was closed or GitHub couldn't be read
/// is not silence. A new push or a message to it counts as work again.
///
/// Only the first of these proves an end. A session that merely went silent keeps the files it is
/// known to write for a day (`dispatch::Reservation::Quiet`).
pub(crate) fn web_session_active(store: &Store, t: &Thread) -> Result<bool> {
    if super::web_turns::finished(store, t)? {
        return Ok(false);
    }
    let messaged = last_message(store, &t.id)?;
    // A push that was already there when the last message went out can't end that message's work.
    let (pushed, over, read): (Option<i64>, Option<i64>, Option<i64>) = store.conn().query_row(
        "SELECT max(CASE WHEN a.action IN ('seen','report') THEN a.created_at END),
                max(CASE WHEN a.action='quiet' OR a.action='escalate' AND s.created_at>coalesce(?2,0) THEN a.created_at END),
                max(CASE WHEN a.action='read' THEN a.created_at END)
         FROM autopilot_actions a LEFT JOIN autopilot_actions s ON s.thread_id=a.thread_id AND s.sha=a.sha AND s.action='seen'
         WHERE a.thread_id=?1 AND a.completed=1",
        params![t.id, messaged],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let Some(last) = [t.started_at, pushed, messaged].into_iter().flatten().max() else {
        return Ok(true);
    };
    let silent = read.is_some_and(|at| at - last >= CLAUDE_SILENT_MS);
    Ok(!silent && over.is_none_or(|at| at < last))
}

/// A Claude cloud worker's facts, read from its branch on GitHub. Its session never reports an end
/// of turn: the head counts as finished when its commit carries the finish trailer, or once it has
/// stayed unchanged long enough (see the module docs). A correction sent at this head waits for
/// the next push.
async fn claude_facts(st: &Arc<AppState>, sink: &Sink, t: &Thread) -> Result<Facts> {
    let wait = || facts_at(st, t, false, String::new(), false, false);
    if t.status != "cloud_pending" || !(claude_poll_due(st, &t.id) || held_read_due(st, t)?) {
        return wait();
    }
    let project = st.store.project(&t.project_id)?;
    let began = now_ms();
    let head = match super::claude_cloud::delivery(st, &project, t).await {
        Ok(head) => head,
        // A branch still at its base, or not ahead of it, has nothing to review. Its session can be
        // as silent as any other.
        Err(e) => {
            if super::web_watch::at_base(&st.store, &t.id, began)? && super::web_watch::mind(st, sink, t, None).await? {
                return wait();
            }
            report_kept_files(st, sink, t, head_read(&st.store, &t.id)?.as_deref(), false)?;
            return Err(e);
        }
    };
    // It owes an answer: Council waits for it, asks, and replaces the session when nothing comes.
    if super::web_watch::mind(st, sink, t, head.as_deref()).await? {
        return wait();
    }
    report_kept_files(st, sink, t, head.as_deref(), true)?;
    let Some(head) = head else {
        return wait();
    };
    let now = now_ms();
    // Someone may have written to the session since: it gets the full time to answer that too.
    let messaged = last_message(&st.store, &t.id)?.unwrap_or(0);
    // A commit message never changes: read it until the head is marked, quiet or under review.
    // Being quiet or under review stands only until the next message.
    let handled = judged_at(&st.store, &t.id, &head)?.is_some_and(|at| at > messaged);
    if completed_at(st, &t.id, &head, "marked").is_none() && !handled {
        let repo = project.github_repo.as_deref().context("Missing cloud repository")?;
        let marked = super::claude_cloud::finished(st, repo, &head, t).await?;
        if let Some(turn) = marked {
            if claim(st, &t.id, &head, "marked", Some(&turn.to_string()))? {
                complete(st, &t.id, &head, "marked");
            }
        }
    }
    // A mark that answers an older message says nothing about the newest one. Without its own mark
    // the head has to stay quiet for the full time again.
    let marked = super::web_turns::finished(&st.store, t)?;
    // A check-in shows that it is still at work.
    let checked_in = super::web_watch::checked_in(&st.store, &t.id)?.unwrap_or(0);
    let seen = completed_at(st, &t.id, &head, "seen").unwrap_or(now).max(messaged).max(checked_in);
    let quiet = if promised_finish_marker(st, &t.id) { CLAUDE_QUIET_MARKED_MS } else { CLAUDE_QUIET_MS };
    if !marked && !handled && now - seen < quiet {
        // Its turn report says that it stopped, so there is nothing to wait for.
        if promised_finish_marker(st, &t.id) && (now - seen >= CLAUDE_ASK_FINISH_MS || super::web_watch::stopped(&st.store, &t.id)?)
            && !t.account_id.as_deref().is_none_or(|a| crate::chats::exhausted(st, a))
        {
            // The answer has the full quiet time again: the message counts as the last sign.
            ask_once(st, sink, t, &head, "ask-finish", ASK_FINISH).await?;
        }
        return wait();
    }
    if !marked && !handled {
        // Quiet before the newest message too: this is a new decision.
        release(st, &t.id, &head, "quiet");
        if !claim(st, &t.id, &head, "quiet", None)? {
            return wait();
        }
        complete(st, &t.id, &head, "quiet");
        super::note(st, sink, &t.id, &format!("No new push to this branch for {} minutes, so Council treats {} as finished and sends it for review.", quiet / 60_000, &head[..8]));
    }
    // A push since the read above replaces this head; the next poll sees it.
    facts_at(st, t, true, head, true, false)
}

/// Whether this message only waits for a slot or files, and is tried again.
pub(super) fn waits(e: &anyhow::Error) -> bool {
    e.chain().any(|c| c.is::<crate::orchestration::dispatch::Held>())
}

/// Send a web session `text` once per pushed commit. False when that was done before.
pub(super) async fn ask_once(st: &Arc<AppState>, sink: &Sink, t: &Thread, head: &str, action: &str, text: &str) -> Result<bool> {
    if !claim(st, &t.id, head, action, None)? {
        return Ok(false);
    }
    let sent = send_step(st, sink, &t.id, text, || release(st, &t.id, head, action)).await;
    // Only a message that waits is tried again. Any other may have arrived.
    if !sent.as_ref().is_err_and(waits) {
        claim(st, &t.id, head, action, None)?;
        complete(st, &t.id, head, action);
    }
    sent.map(|_| true)
}

/// A web session that went silent, or was handed to the user, without marking its finish no longer
/// takes a slot, but for a day nobody else gets its files. Say it once per message to the session and head. A quiet push under review clears it by itself;
/// one that can't be `reviewable` never gets there.
fn report_kept_files(st: &AppState, sink: &Sink, t: &Thread, head: Option<&str>, reviewable: bool) -> Result<()> {
    if t.profile == "read_only" || super::web_turns::finished(&st.store, t)? || web_session_active(&st.store, t)? {
        return Ok(());
    }
    if !crate::orchestration::dispatch::keeps_files(&st.store, t)? {
        return Ok(());
    }
    let sha = head.unwrap_or_default();
    let done = history(st, &t.id)?;
    let has = |a: &str| done.iter().any(|c| c.sha == sha && c.action.starts_with(a));
    if head.is_some() && !has("escalate") && !has("correct") && (reviewable || has("quiet")) {
        return Ok(());
    }
    let (_, turn) = super::web_turns::latest(&st.store, &t.id)?;
    let text = format!(
        "Thread {} \"{}\" has shown nothing new for a while and never confirmed that it finished. It no longer takes a worker slot, but Council keeps its files reserved for a day after its last sign, so work on the same files waits until then, or until its coordinator sends it on, gives it a fresh session (restart_worker) or marks it done (mark_worker_done).",
        t.number, t.title,
    );
    if report_once(st, sink, t, sha, &format!("files-kept:{turn}"), &text)? {
        coordinator::notify_desktop(st, "A web session keeps its files", &text);
    }
    Ok(())
}

fn codex_cloud(t: &Thread) -> bool {
    t.cloud && t.backend == "codex" && t.session_id.is_some()
}

/// A Codex cloud task's remote turn has finished. An idle thread whose stream merely ended (or
/// that was restored without a completed turn) may still be working remotely.
fn cloud_turn_completed(t: &Thread) -> bool {
    t.cloud_monitor.as_ref().is_some_and(|m| m.state == "completed" && m.recovery.is_none())
}

/// A confirmed cloud reviewer with no live stream and no recorded outcome. The remote turn may be
/// running, finished or gone; nothing here says which, and neither does its local status: `failed`
/// may only be its monitor. A connected stream is never lost, however long its turn takes.
fn outcome_unknown(r: &Thread) -> bool {
    codex_cloud(r)
        && !matches!(r.status.as_str(), "queued" | "starting" | "done")
        && r.cloud_monitor.as_ref().is_none_or(|m| m.disconnected && !matches!(m.state.as_str(), "completed" | "failed"))
}

/// [`outcome_unknown`], or its launch was cut off or failed after the request went out: a review may
/// be running in a task that Council never got the ID of.
fn review_unknown(st: &AppState, r: &Thread) -> bool {
    outcome_unknown(r) || st.store.cloud_launch_unconfirmed(r).unwrap_or(true)
}

/// The last thing Council saw of a cloud task or tried with it. Restoring its monitor after a
/// restart is neither, so that never moves this.
pub(super) fn last_sign(r: &Thread, now: i64) -> i64 {
    let Some(m) = &r.cloud_monitor else { return 0 };
    [Some(m.since), m.last_event, m.last_activity, m.last_check, m.last_busy, m.transport_error]
        .into_iter()
        .flatten()
        .filter(|at| *at <= now)
        .max()
        .unwrap_or(0)
}

/// Whether a review started at `started` has been without a stream or an outcome for too long.
fn lost_review(r: &Thread, started: i64, now: i64) -> bool {
    // Someone just stopped its local monitor, or a restored one still has its recovery window.
    // Council's own stops (a restart, the end of that window) are no sign from anyone.
    let retired = r.codex_interrupted() || r.cloud_monitor.as_ref().and_then(|m| m.recovery.as_ref()).is_some_and(|x| x.timed_out);
    let stopped = r.updated_at.filter(|at| r.status == "stopped" && !retired && *at <= now).unwrap_or(0);
    let recovering = r.cloud_monitor.as_ref().and_then(|m| m.deadline()).is_some_and(|at| now < at);
    outcome_unknown(r) && !recovering && now - last_sign(r, now).max(started).max(stopped) >= LOST_REVIEW_MS
}

/// The cloud task is still settled in the same completed turn as `seen`: idle, completed, the
/// same generation and turn, and no follow-up queued or in flight (a completed turn drains the
/// next queued message at once, which would start a new turn on top of the reviewed head).
fn cloud_settled(st: &AppState, seen: &Thread) -> Result<bool> {
    let now = st.store.thread(&seen.id)?;
    // A Claude web session has no turns to compare. Its head is pinned by every later step
    // (reviewer, completion gate), so check that nobody stopped, relaunched or messaged it.
    if super::claude_cloud::applies(seen) {
        return Ok(now.status == "cloud_pending" && now.generation == seen.generation && web_session_settled(&st.store, &now)?);
    }
    let turn = |t: &Thread| t.cloud_monitor.as_ref().map(|m| (m.since, m.last_event));
    Ok(now.status == "idle"
        && cloud_turn_completed(&now)
        && now.generation == seen.generation
        && turn(&now) == turn(seen)
        && st.store.cloud_head(&seen.id)?.is_none())
}

/// The worker a reviewer started by this module reviews: from its task facts, or from the step
/// that started it when routing evidence was unavailable and it launched on CLI defaults.
pub(crate) fn review_target(st: &AppState, t: &Thread) -> Option<String> {
    if t.created_by != ORIGIN || t.kind != "worker" {
        return None;
    }
    if let Some(id) = crate::orchestration::dispatch::facts(&st.store, &t.id).ok()?["review_of"].as_str() {
        return Some(id.to_string());
    }
    let c = st.store.conn();
    init(&c).ok()?;
    c.query_row(
        "SELECT thread_id FROM autopilot_actions WHERE detail=?1 AND action LIKE 'review:%' LIMIT 1",
        [&t.id],
        |r| r.get(0),
    )
    .ok()
}

/// A worker whose CLI ran (it has a session to resume) and then ended without finishing its turn,
/// recently. A launch or queue admission that never started has no session, so a "continue" would
/// reach a fresh CLI without its task: that stays with the queue, the coordinator and the user.
fn crashed(t: &Thread, last_resume: i64, now: i64) -> bool {
    t.status == "failed" && t.session_id.is_some() && t.updated_at.unwrap_or(0).max(last_resume) >= now - RESUME_WINDOW_MS
}

/// The step that records this failure of a worker as one Council resumes by itself.
fn crash_seen(t: &Thread) -> String {
    format!("crash:{}", t.updated_at.unwrap_or(0))
}

fn local_facts(st: &AppState, t: &Thread) -> Result<Facts> {
    let wt = Path::new(t.worktree_path.as_deref().context("Missing worktree")?);
    let base = t.base.as_deref().context("Missing base")?;
    let head = git::git(wt, &["rev-parse", "HEAD"])?.trim().to_string();
    let ahead = git::git(wt, &["rev-list", "--count", &format!("{base}..HEAD")])?.trim().parse::<u64>().unwrap_or(0) > 0;
    // Agent tooling files alone (AGENTS.md, .codex/, ...) are not work to commit.
    let dirty = git::has_uncommitted_work(wt)?;
    facts_at(st, t, t.status == "idle", head, ahead, dirty)
}

/// A Codex cloud worker's facts: its pushed branch on GitHub. It counts as idle only once its
/// remote turn has completed; uncommitted remote work is invisible, so it is never "dirty".
async fn cloud_facts(st: &AppState, t: &Thread) -> Result<Facts> {
    if !cloud_settled(st, t)? {
        return facts_at(st, t, false, String::new(), false, false);
    }
    let project = st.store.project(&t.project_id)?;
    let Some(head) = super::cloud::remote_head(st, &project, t).await? else {
        return facts_at(st, t, true, String::new(), false, false);
    };
    anyhow::ensure!(head.len() == 40 && head.bytes().all(|b| b.is_ascii_hexdigit()), "Invalid cloud branch head");
    let repo = project.github_repo.as_deref().context("Missing cloud repository")?;
    let base = t.base.as_deref().context("Missing cloud base")?;
    let path = format!("repos/{repo}/compare/{base}...{head}");
    let ahead_by = crate::github::gh(st, &["api", &path, "-q", ".ahead_by"].map(String::from)).await?;
    let ahead = ahead_by.trim().parse::<u64>().context("Unexpected GitHub comparison")? > 0;
    // A follow-up may have started a new turn during the GitHub requests.
    if !cloud_settled(st, t)? {
        return facts_at(st, t, false, String::new(), false, false);
    }
    facts_at(st, t, true, head, ahead, false)
}

fn facts_at(st: &AppState, t: &Thread, idle: bool, head: String, ahead: bool, dirty: bool) -> Result<Facts> {
    let items = review_state(st, t)?;
    let now = now_ms();
    let done = history(st, &t.id)?;
    // A reviewer launch cut off by an exit is neither started nor running: leave it out so the
    // next pass takes its claim over.
    let reviews: Vec<&Claimed> = done.iter().filter(|c| c.sha == head && c.action.starts_with("review:") && c.live(now)).collect();
    let verdicts = verdicts(&items);
    let blocked = blocked_reviews(&head, &done, &verdicts);
    let (silent_reviewers, unknown_reviewers) = without_verdict(st, &head, &done, &reviews, &verdicts, &blocked, now);
    let owned = delivery::enrolled(&st.store, &t.id)?;
    // A web session's head counts as finished only through its own finish line (`claude_facts`).
    let ready = owned && idle && !head.is_empty() && (super::claude_cloud::applies(t) || delivery::is_ready(&st.store, t, &items, &head)?);
    if ready {
        delivery::mark_ready(&st.store, t, &head, "its finish line")?;
    }
    let asked = if owned {
        asked_live(st, &t.id, &head, &verdicts, &reviews)?
    } else if verdicts.iter().any(|v| v.sha == head && !v.passed) {
        // Only a correction waits for these. Whether other work gets a review beside them is unchanged.
        asked_beside(st, t, &head, &verdicts)?
    } else {
        0
    };
    // Only finished resumes count. An attempt cut off by an exit keeps its number, so the next pass
    // waits for it (while it may still be running) and then takes over the same claim.
    let reopened = super::reopen::since(&done).unwrap_or(0);
    let sent = || done.iter().filter(|c| c.action == "correct" && c.created_at > reopened);
    let resumes = |at_head: bool| done.iter().filter(|c| c.action.starts_with("resume:") && (!at_head || c.sha == head) && c.completed).count() as u32;
    let last_resume = done.iter().filter(|c| c.action.starts_with("resume:")).map(|c| c.created_at).max().unwrap_or(0);
    let answered: std::collections::HashSet<&str> = verdicts.iter().filter(|v| v.sha == head).map(|v| v.by_thread.as_str()).collect();
    let answered_elsewhere = answered.into_iter().filter(|id| !reviews.iter().any(|c| c.detail.as_deref() == Some(id))).count();
    Ok(Facts {
        idle,
        // Cloud workers report their own failures; only a local CLI is resumed here.
        // A crash seen in time stays due until it is resumed, however long that waits for a slot.
        failed: !t.cloud && (crashed(t, last_resume, now) || (t.status == "failed" && t.session_id.is_some() && done.iter().any(|c| c.action == crash_seen(t)))),
        resumes: resumes(true),
        resumes_total: resumes(false),
        head: head.clone(),
        ahead,
        dirty,
        answered_elsewhere,
        steps: split_review::passed(st, &t.id, &head, &verdicts),
        verdicts,
        reviewers: reviews.len(),
        silent_reviewers,
        unknown_reviewers,
        // Only this module's own reviewers hold a slot that `reviewers` counts.
        blocked_reviewers: blocked.into_iter().filter(|(id, _)| reviews.iter().any(|c| c.detail.as_deref() == Some(id))).map(|(_, why)| why).collect(),
        // Work that was opened again gets its corrections anew.
        corrections: sent().filter(|c| corrections::Cause::of(c) == corrections::Cause::Finding).count() as u32,
        corrections_total: sent().count() as u32,
        cause: corrections::Cause::Finding,
        corrected: done.iter().any(|c| c.action == "correct" && c.sha == head),
        required: required(st, t, &head),
        owned,
        ready,
        part: owned && delivery::part(&st.store, &t.id)?.is_some(),
        asked,
    })
}

/// The reviewers of `head` whose environment couldn't run the required checks, with what they said.
fn blocked_reviews<'a>(head: &str, done: &'a [Claimed], verdicts: &[Verdict]) -> Vec<(&'a str, String)> {
    done
        .iter()
        .filter(|c| c.sha == head)
        .filter_map(|c| Some((c.action.strip_prefix(BLOCKED)?, c.detail.clone().unwrap_or_default())))
        .filter(|(id, _)| !verdicts.iter().any(|v| v.by_thread == *id && v.sha == head))
        .collect()
}

/// Of Council's own `reviews` of `head` without a verdict: how many are over, and of how many the
/// outcome is unknown.
fn without_verdict(st: &AppState, head: &str, done: &[Claimed], reviews: &[&Claimed], verdicts: &[Verdict], blocked: &[(&str, String)], now: i64) -> (usize, usize) {
    let unanswered: Vec<(Option<Thread>, i64)> = reviews
        .iter()
        .filter_map(|c| c.detail.as_deref().map(|id| (id, c.created_at)))
        .filter(|(id, _)| !verdicts.iter().any(|v| v.by_thread == *id && v.sha == *head))
        .filter(|(id, _)| !blocked.iter().any(|(b, _)| b == id))
        .map(|(id, at)| (st.store.thread(id).ok(), at))
        .collect();
    // One that Council gave up on is no longer waited for, unless its task answers again.
    let given_up = |r: &Thread| done.iter().any(|c| c.sha == *head && c.action == lost_step(&r.id));
    let unknown_reviewers = unanswered.iter().filter(|(r, _)| r.as_ref().is_some_and(|r| review_unknown(st, r) && !given_up(r))).count();
    let silent_reviewers = unanswered
        .iter()
        .filter(|(r, at)| match r {
            Some(r) if review_unknown(st, r) => given_up(r),
            // Council continues it once the connection is back (see `reconnect`).
            Some(r) if reconnects(st, r) => false,
            // It has just been told to go on, by Council or anyone else. Or nobody can say.
            Some(r) if !r.cloud && !matches!(super::net::last(st, r), Ok(last) if last != super::net::Last::Message) => false,
            // Cut off by its account's limit: another account takes the review now.
            Some(r) => matches!(r.status.as_str(), "done" | "failed" | "usage_limit")
                || (!matches!(r.status.as_str(), "working" | "starting" | "idle" | "queued" | "stopped" | "cloud_pending") && *at < now - STUCK_REVIEWER_MS),
            None => true,
        })
        .count();
    (silent_reviewers, unknown_reviewers)
}

/// Reviews of this head that Council didn't start itself, still queued or at work.
fn asked_live(st: &AppState, thread: &str, head: &str, verdicts: &[Verdict], own: &[&Claimed]) -> Result<usize> {
    let now = now_ms();
    Ok(delivery::reviewers_at(&st.store, thread, head)?.into_iter()
        .filter(|id| !own.iter().any(|c| c.detail.as_deref() == Some(id)) && !verdicts.iter().any(|v| v.by_thread == *id && v.sha == head))
        .filter_map(|id| st.store.thread(&id).ok())
        .filter(|r| r.created_by != ORIGIN && (under_way(r, now) || awaits_recording(st, r).unwrap_or(true)) && !is_blocked(st, thread, &r.id))
        .count())
}

/// The same for work that isn't enrolled, whose reviews have no rounds: cloud ones are pinned to the
/// commit, local ones look at whatever is there. One that waits for somebody, or for work that isn't
/// finished, could hold the correction forever, so it doesn't.
fn asked_beside(st: &AppState, t: &Thread, head: &str, verdicts: &[Verdict]) -> Result<usize> {
    let now = now_ms();
    let mut found = asked_reviews(st, t, head)?;
    found.extend(st.store.threads(Some(&t.project_id))?.into_iter().filter(|r| !r.cloud && r.kind == "worker" && r.profile == "read_only" && r.created_by != ORIGIN
        && under_way(r, now) && crate::orchestration::dispatch::facts(&st.store, &r.id).is_ok_and(|f| f["review_of"] == t.id.as_str())));
    Ok(found.into_iter()
        .filter(|r| r.created_by != ORIGIN && !verdicts.iter().any(|v| v.by_thread == r.id && v.sha == head) && !is_blocked(st, &t.id, &r.id))
        .filter(|r| under_way(r, now) || r.cloud && awaits_recording(st, r).unwrap_or(true))
        .filter(|r| r.status != "waiting_for_you" || r.updated_at.is_some_and(|at| at >= now - STUCK_REVIEWER_MS))
        .filter(|r| r.status != "queued" || crate::orchestration::dispatch::hold(st, r).is_ok_and(|why| why.as_deref() != Some("dependencies")))
        .count())
}

/// Send a handoff message (commit request, correction, reminder). Sending starts the thread's
/// next turn, so the planner refuses it while every worker slot is taken or another worker uses its
/// files. That is not a failure:
/// once the caller's claim is released (`undo`, so a retry can claim again), the thread is
/// remembered and advanced again on the next slot release (`take_held`), instead of waiting for
/// a heartbeat reconcile. Other refusals keep the old path (the heartbeat).
pub(super) async fn send_step(st: &Arc<AppState>, sink: &Sink, id: &str, text: &str, undo: impl FnOnce()) -> Result<()> {
    // Ask the planner first: a refused send still leaves a failed copy of the message in the
    // thread, and a parked step may be retried on several releases before a slot is free.
    let thread = st.store.thread(id)?;
    let reason = crate::orchestration::dispatch::hold(st, &thread)?;
    if let Some(reason @ ("parallel_limit" | "file_conflict")) = reason.as_deref() {
        undo();
        // Its files were free while its work was in review, so another worker may have them now.
        if reason == "file_conflict" && claim(st, id, "", "held-files", None)? {
            complete(st, id, "", "held-files");
            let text = format!("Council's next message to thread {} \"{}\" waits: another worker is using files it needs. It is sent once they are free.", thread.number, thread.title);
            super::note(st, sink, id, &text);
            coordinator::note(st, sink, &thread.project_id, format!("[Council] {text}")).await;
        }
        hold(st, sink, id);
        let blocked = json!([{"id": id, "reason": reason}]).to_string();
        return Err(crate::orchestration::dispatch::Held(blocked).into());
    }
    let sent = super::send(st.clone(), sink.clone(), id, text, "Council").await;
    if let Err(e) = &sent {
        undo();
        if slot_hold(e, id) {
            hold(st, sink, id);
        }
    } else {
        release(st, id, "", "held-files");
    }
    sent
}

/// The planner refused this thread only because every worker slot was taken.
fn slot_hold(e: &anyhow::Error, id: &str) -> bool {
    e.chain().filter_map(|c| c.downcast_ref::<crate::orchestration::dispatch::Held>()).any(|h| {
        serde_json::from_str::<Value>(&h.0).ok().and_then(|v| {
            v.as_array()?.iter().find(|b| b["id"] == id).map(|b| b["reason"] == "parallel_limit")
        }).unwrap_or(false)
    })
}

/// Remember a held thread for the next slot release. A slot that freed between the planner's
/// check and this call has already had its release, so if one is free now, retry once at once
/// rather than wait for a release that may never come (the rest of the graph may be waiting on
/// this very thread). One immediate retry per release keeps a planner that disagrees with the
/// slot count from spinning.
fn hold(st: &Arc<AppState>, sink: &Sink, id: &str) {
    let retry = {
        let mut held = st.autopilot_held.lock().unwrap_or_else(|p| p.into_inner());
        held.early_read.insert(id.to_string());
        let free = coordinator::running_workers(st, None) < st.settings().max_workers as usize;
        let retry = free && held.retried.insert(id.to_string());
        if !retry {
            held.waiting.insert(id.to_string());
        }
        retry
    };
    if retry {
        let (st, sink, id) = (st.clone(), sink.clone(), id.to_string());
        tokio::spawn(async move { advance(&st, &sink, &id).await });
    }
}

/// Handoffs waiting for a worker slot (see `send_step`).
#[derive(Default)]
pub(crate) struct Held {
    waiting: std::collections::HashSet<String>,
    retried: std::collections::HashSet<String>,
    /// May read its web session's branch once before the next poll is due (see `held_read_due`).
    early_read: std::collections::HashSet<String>,
}

/// Threads whose handoff message waited for a slot, to advance now that one is free.
pub(crate) fn take_held(st: &AppState) -> Vec<String> {
    let mut held = st.autopilot_held.lock().unwrap_or_else(|p| p.into_inner());
    held.retried.clear();
    std::mem::take(&mut held.waiting).into_iter().collect()
}

pub(crate) fn is_held(st: &AppState, id: &str) -> bool {
    st.autopilot_held.lock().unwrap_or_else(|p| p.into_inner()).waiting.contains(id)
}

/// Send handoff messages that waited, before a heartbeat's queue pass starts new work. A web
/// session that went silent frees its files without a release, so nothing else sends them first.
pub(crate) async fn run_held(st: &Arc<AppState>, sink: &Sink) {
    if enabled(st) {
        for id in take_held(st) {
            step(st, sink, &id).await;
        }
    }
}

/// How long the heartbeat waits for one thread's pass before it goes on with the next.
const STEP: std::time::Duration = std::time::Duration::from_secs(30);
const STUCK_STEP_MS: i64 = 60 * 60_000;

/// [`advance`] as the heartbeat's own step for this thread: one that hangs holds up no other.
pub(super) fn step<'a>(st: &'a Arc<AppState>, sink: &'a Sink, thread_id: &str) -> super::Boxed<'a, ()> {
    let id = thread_id.to_string();
    Box::pin(async move {
        let name = format!("handoff:{id}");
        if let Some(at) = super::steps::since(st, &name) {
            report_stuck(st, sink, &id, at);
            return;
        }
        super::steps::run(st, sink, name, STEP, |st, sink| Box::pin(async move { advance(&st, &sink, &id).await })).await;
    })
}

/// A pass for this thread has been under way since `at`. Longer than any launch takes, and nothing
/// more happens for the thread until Council restarts, so say it once.
fn report_stuck(st: &AppState, sink: &Sink, id: &str, at: i64) {
    if now_ms() - at < STUCK_STEP_MS {
        return;
    }
    let Ok(t) = st.store.thread(id) else { return };
    let text = format!(
        "Council's own check of thread {} \"{}\" hasn't come back for {} minutes, so reviews and corrections for it don't start by themselves until Council is restarted. Other threads go on. Start its review with spawn_worker if it is finished.",
        t.number, t.title, STUCK_STEP_MS / 60_000,
    );
    if let Err(e) = report_once(st, sink, &t, "", &format!("stuck-step:{at}"), &text) {
        eprintln!("council: couldn't report the stuck check of thread {}: {e:#}", t.number);
    }
}

/// Run one pass for a thread: a worker, or a reviewer this module started.
pub async fn advance(st: &Arc<AppState>, sink: &Sink, thread_id: &str) {
    // A cloud reviewer the coordinator started can't call record_review: record its verdict once
    // its turn is over, whether or not handoffs are on.
    if let Ok(t) = st.store.thread(thread_id) {
        if t.created_by != ORIGIN {
            if let Some(target) = cloud_reviewer_target(st, &t) {
                if super::claude_cloud::applies(&t) {
                    web_reviewer(st, sink, &t, &target).await;
                    return;
                }
                if let Err(e) = cloud_verdict(st, &t, &target).await {
                    eprintln!("council: cloud review by thread {} not recorded: {e:#}", t.number);
                }
                return;
            }
        }
    }
    if !enabled(st) {
        return;
    }
    let Ok(since) = enabled_since(st) else { return };
    let Ok(t) = st.store.thread(thread_id) else { return };
    if super::pause::is(st, &t.project_id) {
        // Nothing starts, but a verdict that arrives late is kept.
        if let Some(target) = review_target(st, &t).filter(|_| t.cloud) {
            if let Err(e) = cloud_verdict(st, &t, &target).await {
                eprintln!("council: cloud review by thread {} not recorded: {e:#}", t.number);
            }
        }
        return;
    }
    // Hidden from the board by the user: Council leaves it exactly as it is.
    if crate::orchestration::archive::is_archived(&st.store.conn(), &t.id) {
        return;
    }
    // Opened again, and its message isn't out yet: what is on its branch is from before.
    if super::reopen::waits(st, sink, &t).await {
        return;
    }
    // Read once, for both questions: a drop or a message, never neither (see `net::last`).
    let last = match super::net::last(st, &t) {
        Ok(last) => last,
        Err(e) => {
            eprintln!("council: couldn't read how thread {} ended: {e:#}", t.number);
            return;
        }
    };
    // On its way again: its status follows once the message has reached it.
    if !t.cloud && last == super::net::Last::Message {
        return;
    }
    let failed_at = if continues_after_drop(st, &t) { super::net::due_since(st, &t, last) } else { None };
    if let Some(failed_at) = failed_at {
        match Box::pin(reconnect(st, sink, &t, failed_at)).await {
            Ok(true) => return,
            Ok(false) => {}
            Err(e) => {
                eprintln!("council: couldn't continue thread {} after a lost connection: {e:#}", t.number);
                return;
            }
        }
    }
    if let Some(target) = review_target(st, &t) {
        reviewer_finished(st, sink, &t, &target).await;
        return;
    }
    if !eligible(&t, since) || t.status == "done" {
        return;
    }
    if let Err(e) = advance_worker(st, sink, &t).await {
        if slot_hold(&e, &t.id) {
            eprintln!("council: autonomous handoff for thread {} waits for a free worker slot", t.number);
        } else {
            eprintln!("council: autonomous handoff for thread {} skipped: {e:#}", t.number);
        }
    }
}

pub(super) fn advance_worker<'a>(st: &'a Arc<AppState>, sink: &'a Sink, t: &'a Thread) -> super::Boxed<'a, Result<()>> {
    Box::pin(advance_worker_now(st, sink, t))
}

async fn advance_worker_now(st: &Arc<AppState>, sink: &Sink, t: &Thread) -> Result<()> {
    if !codex_cloud(t) {
        return next_step(st, sink, t, &mut false).await;
    }
    // Before anything below sends the worker another message.
    super::leads::turns(st, sink, Some(&t.id), 0).await?;
    let turn = super::leads::latest_message(&st.store.conn(), &t.id)?;
    let mut looked = false;
    next_step(st, sink, t, &mut looked).await?;
    if let Some(turn) = turn.filter(|_| looked) {
        super::leads::turn_settled(&st.store, &turn)?;
    }
    Ok(())
}

/// `looked` is set once this pass saw a finished turn rather than work in progress.
async fn next_step(st: &Arc<AppState>, sink: &Sink, t: &Thread, looked: &mut bool) -> Result<()> {
    if !t.cloud && t.status == "usage_limit" {
        return continue_after_limit(st, sink, t).await;
    }
    let mut f = if super::claude_cloud::applies(t) {
        claude_facts(st, sink, t).await?
    } else if t.cloud {
        cloud_facts(st, t).await?
    } else {
        // Marked done (and its files moved) by a concurrent pass since this thread was read.
        if !t.worktree_path.as_deref().is_some_and(|w| Path::new(w).exists()) {
            return Ok(());
        }
        let f = tokio::task::block_in_place(|| local_facts(st, t))?;
        // Another pass may have started its next turn since this thread was read. The worktree then
        // shows work in progress, not a finished turn. The end of that turn comes back here.
        let now = st.store.thread(&t.id)?;
        if now.status != t.status || now.generation != t.generation || now.updated_at != t.updated_at {
            return Ok(());
        }
        f
    };
    *looked = f.idle;
    let head = f.head.clone();
    // A finished cloud turn whose branch never reached GitHub: its work is only in the cloud.
    if t.cloud && f.idle && head.is_empty() && !f.failed {
        return publish_cloud(st, sink, t).await;
    }
    if f.idle && !f.failed && codex_cloud(t) && late_patch(st, sink, t, &head).await? {
        return Ok(());
    }
    if f.idle && f.ahead && !f.failed && replied_to_lead(st, t, &head)? {
        tell_lead(st, sink, t, "answered you without a new commit").await?;
    }
    // A reviewer of the two steps that waits in the queue for an account that can't take it now.
    if f.idle && f.ahead && f.steps.is_some() && split_review::retire(st, sink, t, &head).await? {
        f = Facts { silent_reviewers: f.silent_reviewers + 1, required: required(st, t, &head), steps: split_review::passed(st, &t.id, &head, &f.verdicts), ..f };
    }
    // Codex can't do its part of a review: the one it was to follow, or the ordinary way, decides.
    if f.idle && f.ahead && f.reviewers > 0 && f.outstanding() == 0 && split_review::active(st, &t.id, &head) && !f.latest().iter().any(|v| !v.passed)
        && f.steps.is_some_and(|n| n < f.required)
    {
        if let Err(why) = split_review::second(st, &st.store.project(&t.project_id)?, t, &head) {
            split_review::drop(st, sink, t, &head, &why)?;
            f.required = required(st, t, &head);
            f.steps = None;
        }
    }
    // Somebody failed this commit and is asked to complete that. Nothing is decided about it before.
    if f.idle && f.ahead && !f.failed && !f.dirty && waits_for_failure(st, sink, t, &head).await? {
        return escalate_lost_reviews(st, sink, t, &f).await;
    }
    // Found after the correction went out: the owner hears of it before anything else is asked of it.
    if f.idle && f.ahead && !f.failed && !f.dirty && !f.part
        && corrections::send_late(st, sink, t, &head, f.outstanding() == 0 && f.latest().is_empty()).await?
    {
        return Ok(());
    }
    if f.idle && f.ahead && f.corrections_total > 0 && !f.corrected && f.latest().iter().any(|v| !v.passed) {
        f.cause = corrections::cause(st, t, &head).await?;
    }
    match decide(&f) {
        // Nothing to review, so nothing else would come of this turn.
        Step::Wait if f.idle && !f.ahead => {
            tell_lead(st, sink, t, "ended its turn without a commit").await?;
        }
        Step::Wait if f.idle && f.ahead => escalate_lost_reviews(st, sink, t, &f).await?,
        Step::Wait => {}
        Step::Commit => {
            if claim(st, &t.id, &head, "commit", None)? {
                let Some(_slot) = take_slot(st, sink, t).await else {
                    release(st, &t.id, &head, "commit");
                    return Ok(());
                };
                let text = "Your turn ended with uncommitted changes. Commit the finished work on this branch (or discard what doesn't belong) so Council can send it for independent review.";
                send_step(st, sink, &t.id, text, || release(st, &t.id, &head, "commit")).await?;
                complete(st, &t.id, &head, "commit");
            } else if answered_without_change(st, t, &head, "commit") {
                return escalate(st, sink, t, &head, "it still has uncommitted changes after being asked to commit them").await;
            }
        }
        // A part can be added, or hand in something newer, while its owner is under review.
        Step::Review { .. } | Step::Done if f.owned && parts::take_in(st, sink, t, &head).await? > 0 => parts::report_missing(st, sink, t, &head)?,
        Step::Review { count } => start_reviews(st, sink, t, &head, count, f.reviewers, false).await?,
        Step::HandOver => parts::hand_over(st, sink, t, &head).await?,
        Step::AskReady => {
            // One that commits more each time it is asked, and never says so, is the coordinator's to read.
            let asked = history(st, &t.id)?.iter().filter(|c| c.action == "ask-ready" && c.completed && c.sha != head).count();
            if asked < READY_ASKS && claim(st, &t.id, &head, "ask-ready", None)? {
                let Some(_slot) = take_slot(st, sink, t).await else {
                    release(st, &t.id, &head, "ask-ready");
                    return Ok(());
                };
                send_step(st, sink, &t.id, &ask_ready(t, &head), || release(st, &t.id, &head, "ask-ready")).await?;
                complete(st, &t.id, &head, "ask-ready");
            } else if asked >= READY_ASKS || answered_without_change(st, t, &head, "ask-ready") {
                let text = format!("Thread {} \"{}\" ended its turn at {} without saying that it is ready, so it isn't being reviewed. Read its last message: answer it with message_worker if it waits for something, or call ready_for_review with its id if the work is finished.", t.number, t.title, &head[..8]);
                if tell_lead(st, sink, t, "ended its turn without saying that its work is ready, so it isn't being reviewed").await? {
                    return Ok(());
                }
                // Its lead reads it first, once. The coordinator does when there is none to hear it.
                if super::leads::listening(st, t).is_some() {
                    if claim(st, &t.id, &head, "not-ready", None)? {
                        complete(st, &t.id, &head, "not-ready");
                        let ask = format!("Thread {} \"{}\" ended its turn at {} without saying that it is ready, so it isn't being reviewed. Read its last message with read_worker. If the work is finished, tell it to hand that commit in.", t.number, t.title, &head[..8]);
                        if !super::leads::question(st, sink, t, &ask).await {
                            coordinator::note(st, sink, &t.project_id, format!("[Council] {text}")).await;
                        }
                    }
                } else {
                    report_once(st, sink, t, &head, "not-ready", &text)?;
                }
            }
        }
        Step::Correct { findings } => {
            // What lets this correction go out is written down together with its claim, so neither an exit nor
            // GitHub going away can change it. One that was claimed before has its own (`corrections::cause`).
            let why = (!f.corrected).then(|| corrections::carries(f.cause, &[]));
            if claim(st, &t.id, &head, "correct", why.as_deref())? {
                // A correction resumes the worker on its route. When routing now blocks that route,
                // fall back as a reviewer launch does, rather than let the send fail the worker.
                if let Err(e) = correction_route(st, t) {
                    release(st, &t.id, &head, "correct");
                    return escalate(st, sink, t, &head, &format!("its correction can't be sent: {e:#}")).await;
                }
                let Some(_slot) = take_slot(st, sink, t).await else {
                    release(st, &t.id, &head, "correct");
                    return Ok(());
                };
                let mut text = if super::claude_cloud::applies(t) {
                    format!(
                        "An independent review of your commit {} failed. Fix the findings below, run the relevant checks, commit, and push to `{}`. Council will send the pushed commit for review again.\n",
                        &head[..8],
                        t.branch.as_deref().unwrap_or_default(),
                    )
                } else if t.cloud {
                    format!(
                        "An independent review of your commit {} failed. Fix the findings below, run the relevant checks, commit, and push to `{}`. Council will send the pushed commit for review again. {}\n",
                        &head[..8],
                        t.branch.as_deref().unwrap_or_default(),
                        super::cloud_rescue::patch_help("<your last commit before this request>..HEAD"),
                    )
                } else {
                    format!(
                        "An independent review of your commit {} failed. Fix the findings below, run the relevant checks, and commit. Council will send the new commit for review again.\n",
                        &head[..8]
                    )
                };
                // Read once, so that what goes out and what is written down as sent are the same.
                let told = corrections::open(st, t, &head)?;
                let cause = if f.corrected {
                    corrections::cause(st, t, &head).await.inspect_err(|_| release(st, &t.id, &head, "correct"))?
                } else {
                    f.cause
                };
                carry(st, &t.id, &head, &corrections::carries(cause, &told))?;
                let numbered: Vec<_> = told.iter().filter(|f| f.numbered()).collect();
                if numbered.is_empty() {
                    for finding in told.iter().map(|f| &f.text).chain(findings.iter().filter(|_| told.is_empty())) {
                        text.push_str(&format!("\n- {finding}"));
                    }
                } else {
                    text.push_str(&format!("This is everything the review found. The next one only checks these {} finding(s) and what your corrections touch, so fix the cause of each, show its acceptance test passing, and change nothing else. Hand the corrected commit in the same way as before.\n", numbered.len()));
                    for finding in &numbered {
                        text.push_str(&format!("\n- {}", finding.text));
                    }
                    let words: Vec<_> = findings.iter().filter(|w| !numbered.iter().any(|f| f.text.contains(w.trim()))).collect();
                    if !words.is_empty() {
                        text.push_str("\n\nThe reviewers' own words, in case they say more than the list:\n");
                        for w in words {
                            text.push_str(&format!("\n- {w}"));
                        }
                    }
                }
                send_step(st, sink, &t.id, &text, || release(st, &t.id, &head, "correct")).await?;
                complete(st, &t.id, &head, "correct");
                delivery::log(&st.store, &t.id, "correction", Some(&head), json!({"cause": cause.word()}));
                coordinator::note(st, sink, &t.project_id, format!("[Council] Thread {} \"{}\" failed review at {}. Council sent the findings back for correction.", t.number, t.title, &head[..8])).await;
            } else if corrections::told_at(st, &t.id, &head).is_some_and(|at| t.updated_at.is_some_and(|u| u > at)) {
                // A cloud task that can't push sends its fix as a patch instead.
                let asked = corrections::told_at(st, &t.id, &head).unwrap_or(0);
                if t.cloud && apply_cloud_patch(st, sink, t, Some(&head), asked).await? != Patch::None {
                    return Ok(());
                }
                return escalate(st, sink, t, &head, "it ended its turn without a new commit after the correction request").await;
            }
        }
        Step::Done => {
            if claim(st, &t.id, &head, "done", None)? {
                // Never stop a cloud task that started another turn after its head was read.
                if t.cloud && !cloud_settled(st, t)? {
                    release(st, &t.id, &head, "done");
                    return Ok(());
                }
                // The owner path skips the review gate for workers outside the queue. Check the
                // same evidence publication does (current head, invalidation, visual sign-off).
                let gate = super::publication::completion_gate(st, t).await.and_then(|commit| {
                    anyhow::ensure!(commit == head, "the reviewed commit is no longer the head");
                    Ok(())
                });
                if let Err(e) = gate {
                    release(st, &t.id, &head, "done");
                    // A Claude web session that pushed again since its review isn't stuck: its new
                    // head is read on the next poll and reviewed in turn.
                    if super::claude_cloud::applies(t) && matches!(super::cloud::remote_head(st, &st.store.project(&t.project_id)?, t).await, Ok(Some(h)) if h != head) {
                        return Ok(());
                    }
                    return escalate(st, sink, t, &head, &format!("it passed review but its completion gate failed: {e:#}")).await;
                }
                delivery::log(&st.store, &t.id, "accepted", Some(&head), json!({}));
                // Before it is done, while the evidence just checked still describes this thread.
                let merging = if super::reopen::unanswered(st, t, &head)? {
                    "It ended without a new commit since it was opened again, so Council doesn't clear that commit for merging again. Read its answer: if the commit should merge as it is, call open_pr.".into()
                } else {
                    match super::publication::clear_reviewed(st, sink, t).await {
                        Ok(text) => text,
                        Err(e) => format!("Council couldn't check its pull request ({e:#}): call open_pr."),
                    }
                };
                match super::mark_passed_if(st, sink, t, &head).await {
                    Ok(true) => {}
                    // Given more work during the gate: its next commit is reviewed in turn.
                    Ok(false) => {
                        release(st, &t.id, &head, "done");
                        return Ok(());
                    }
                    // A failure came in meanwhile, and the label may have gone on after it was taken off.
                    Err(e) if e.is::<super::publication::Failed>() => {
                        release(st, &t.id, &head, "done");
                        super::withdraw_clearance(st, sink, t, &head, super::Withdrawn::FailedReview).await;
                        spawn_advance(st.clone(), sink.clone(), t.id.clone());
                        return Ok(());
                    }
                    Err(e) => {
                        release(st, &t.id, &head, "done");
                        return escalate(st, sink, t, &head, &format!("it passed review but could not be marked done: {e:#}")).await;
                    }
                }
                complete(st, &t.id, &head, "done");
                let merging = if merging.is_empty() { super::auto_publish::outlook(st, t) } else { merging };
                coordinator::note(st, sink, &t.project_id, format!("[Council] Thread {} \"{}\" passed independent review at {} and is done. Work that depends on it can start. {merging}", t.number, t.title, &head[..8]).trim_end().to_string()).await;
            }
        }
        Step::Resume { attempt } => resume_crashed(st, sink, t, &head, attempt).await?,
        Step::Escalate { reason } => escalate(st, sink, t, &head, &reason).await?,
    }
    Ok(())
}

/// Start `count` reviewers of this head, while `live` review slots are taken there. `asked`: the
/// coordinator already sent this commit for review, so the worker's own finish isn't waited for.
pub(super) async fn start_reviews(st: &Arc<AppState>, sink: &Sink, t: &Thread, head: &str, count: usize, live: usize, asked: bool) -> Result<()> {
    let project = st.store.project(&t.project_id)?;
    let used: Vec<String> = history(st, &t.id)?
        .into_iter()
        .filter(|c| c.sha == head && c.action.starts_with("review:"))
        .filter_map(|c| c.detail)
        .filter_map(|id| st.store.thread(&id).ok().and_then(|r| r.account_id))
        .collect();
    // The coordinator's own review is replaced as it was asked for. Everything else gets its tests
    // from Claude in the cloud first, and then goes to Codex here (see `split_review`).
    let mut tester = None;
    let mut after_tests = None;
    if !asked {
        if live == 0 {
            tester = split_review::tester(st, &project, t, head)?;
            if tester.is_none() && split_review::active(st, &t.id, head) {
                split_review::drop(st, sink, t, head, "its tests can't run in the cloud first")?;
            }
        } else if split_review::active(st, &t.id, head) {
            match split_review::second(st, &project, t, head) {
                Ok(found) => after_tests = Some(found),
                Err(why) => return split_review::drop(st, sink, t, head, &why),
            }
        }
    }
    if let Some((account, report)) = after_tests {
        return start_each(st, sink, &project, t, head, vec![account], Place::AfterTests(report), live, asked).await;
    }
    // Whatever cut one review off from Codex may do it to the next one too.
    let elsewhere = match &tester {
        Some(account) => Some(vec![account.clone()]),
        None if lost_at(st, &t.id, head)? => other_provider(st, &project, t, count, &used),
        None => None,
    };
    let found = elsewhere.map_or_else(|| cloud_reviewer_accounts(st, &project, t, count, &used), Ok);
    // Local work is pushed to its branch on GitHub first, so a cloud reviewer can fetch it.
    let cloud_accounts = match found {
        Ok(a) if !t.cloud => match push_for_review(st, t, head).await {
            Ok(()) => Ok(a),
            Err(e) => Err(format!("Council couldn't push its branch to GitHub for a cloud review: {e:#}")),
        },
        other => other,
    };
    // No builds here when only usage or the user's choice of reviewers keeps the review out of the cloud.
    let limited = crate::orchestration::dispatch::review_providers(&st.store, Some(&t.project_id))?.is_some_and(|p| !p.iter().any(|p| p == "codex"));
    let light = matches!(&cloud_accounts, Err(why) if why == OUT_OF_CODEX || (limited && st.settings().cloud_first));
    let (accounts, place) = match cloud_accounts {
        Ok(a) if tester.is_some() => (a, Place::CloudBeforeCodex),
        Ok(a) => (a, Place::Cloud),
        Err(why) => {
            if claim(st, &t.id, head, "local-review", Some(&why)).unwrap_or(false) {
                eprintln!("council: review of thread {} runs on this computer: {why}", t.number);
                complete(st, &t.id, head, "local-review");
            }
            match reviewer_accounts(st, &project, t, count, &used) {
                Ok(a) => (a, if light { Place::ReadOnly } else { Place::Here }),
                Err(e) => return no_reviewer(st, sink, t, head, &format!("{e:#}"), asked).await,
            }
        }
    };
    start_each(st, sink, &project, t, head, accounts, place, live, asked).await
}

/// Where a reviewer runs, and what it has to know about that.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Place {
    /// It builds and tests in its own cloud environment.
    Cloud,
    /// The same, and Codex reads its results afterwards (see `split_review`).
    CloudBeforeCodex,
    /// On this computer, building and testing through `verify`.
    Here,
    /// On this computer only for lack of a cloud reviewer, so without building.
    ReadOnly,
    /// On this computer after the tests ran in the cloud, with their report.
    AfterTests(String),
}

/// Start one reviewer of `head` on each of these accounts, in the next free review slots.
#[allow(clippy::too_many_arguments)]
async fn start_each(st: &Arc<AppState>, sink: &Sink, project: &crate::store::Project, t: &Thread, head: &str, accounts: Vec<Account>, place: Place, live: usize, asked: bool) -> Result<()> {
    // Numbered slots: a slot whose launch was cut off is taken over under the same name.
    let taken: Vec<String> = history(st, &t.id)?
        .into_iter()
        .filter(|c| c.sha == head && c.action.starts_with("review:") && c.live(now_ms()))
        .map(|c| c.action)
        .collect();
    // Another pass (a status event, a heartbeat) claimed a reviewer slot since these facts
    // were read, so the live claim count changed. The next pass decides on current facts.
    if taken.len() != live {
        return Ok(());
    }
    let mut slots = (1..).map(|n| format!("review:{n}")).filter(|a| !taken.contains(a));
    let owned = delivery::enrolled(&st.store, &t.id)?;
    // Marks the commit right before its tester is recorded or started, so an exit in between can't leave
    // that one's pass to count alone. Never sooner: a mark without a tester discounts everybody's review.
    let mark = || if place == Place::CloudBeforeCodex { split_review::begin(st, &t.id, head) } else { Ok(()) };
    let need = if place == Place::CloudBeforeCodex { 2 } else { required(st, t, head) };
    let picked: Vec<&str> = accounts.iter().map(|a| a.id.as_str()).collect();
    let mut rounds = if owned { delivery::plan_rounds(&st.store, t, head, need, &picked)?.into_iter() } else { vec![].into_iter() };
    for account in accounts {
        let round = rounds.next();
        let action = slots.next().context("No review slot")?;
        if !claim(st, &t.id, head, &action, None)? {
            continue;
        }
        // Another pass is still launching a reviewer in a live slot. The thread it may have
        // created is not an orphan yet: adopting it here would count one reviewer twice.
        let launching = history(st, &t.id)?
            .into_iter()
            .any(|c| c.sha == head && c.action.starts_with("review:") && c.action != action && !c.completed && c.live(now_ms()));
        if launching {
            release(st, &t.id, head, &action);
            return Ok(());
        }
        // What this pass decided on may be old by now: another pass can have ended the two steps, a
        // verdict can have arrived, or the coordinator can have started its own review meanwhile.
        if !still_owed(st, t, head)? {
            release(st, &t.id, head, &action);
            return Ok(());
        }
        // A launch that got as far as creating its reviewer before an exit is adopted,
        // never started twice.
        if let Some(orphan) = orphan_reviewer(st, t, head)? {
            mark()?;
            record_reviewer(st, &t.id, head, &action, &orphan, &place);
            complete(st, &t.id, head, &action);
            continue;
        }
        if t.cloud && !asked && !cloud_settled(st, t)? {
            release(st, &t.id, head, &action);
            return Ok(());
        }
        mark()?;
        match start_reviewer(st, sink, project, t, head, &account, &place, round.as_ref()).await {
            Ok(reviewer) => {
                record_reviewer(st, &t.id, head, &action, &reviewer.id, &place);
                complete(st, &t.id, head, &action);
                let said = match place {
                    Place::CloudBeforeCodex => "in the cloud, with extra tests. Codex reviews it on this computer once they pass",
                    Place::AfterTests(_) => "on this computer, with the test results from the cloud",
                    _ if reviewer.cloud => "in the cloud",
                    _ => "on this computer",
                };
                super::note(st, sink, &t.id, &format!("Council started an independent review of {} by thread {} ({}, {said}).", &head[..8], reviewer.number, account.name));
            }
            Err(e) => {
                release(st, &t.id, head, &action);
                // Its tester didn't start, so nobody else's review may be discounted. A reviewer that got
                // on record after all is adopted by the next pass, which marks the commit again.
                if place == Place::CloudBeforeCodex {
                    release(st, &t.id, head, split_review::STEP);
                }
                if e.is::<NotOwed>() {
                    return Ok(());
                }
                if matches!(place, Place::CloudBeforeCodex | Place::AfterTests(_)) {
                    // A lost connection to GitHub: the next heartbeats try again for a while. After
                    // anything else, that one goes on without the second step.
                    return if may_pass(&e) && split_review::again(st, &t.id, head, &place)? { Err(e) } else { split_review::drop(st, sink, t, head, &format!("a reviewer couldn't start ({e:#})")) };
                }
                return no_reviewer(st, sink, t, head, &format!("Council could not start a reviewer: {e:#}"), asked).await;
            }
        }
    }
    Ok(())
}

/// Whether this commit still needs another review, by what is recorded now rather than what a pass read
/// earlier. A slot whose reviewer isn't recorded yet is the caller's own.
pub(super) fn still_owed(st: &AppState, t: &Thread, head: &str) -> Result<bool> {
    let now = now_ms();
    let given = verdicts(&st.store.items_of(&t.id, "review")?);
    let done = history(st, &t.id)?;
    let mut latest = std::collections::HashMap::new();
    for v in given.iter().filter(|v| v.sha == head) {
        latest.insert(v.by_thread.as_str(), v.passed);
    }
    let started: Vec<&Claimed> = done.iter().filter(|c| c.sha == head && c.action.starts_with("review:") && c.detail.is_some()).collect();
    let own = |id: &str| started.iter().any(|c| c.detail.as_deref() == Some(id));
    let blocked: Vec<(&str, String)> = blocked_reviews(head, &done, &given).into_iter().filter(|(id, _)| own(id)).collect();
    if latest.values().any(|passed| !passed) || !blocked.is_empty() {
        return Ok(false);
    }
    let (silent, unknown) = without_verdict(st, head, &done, &started, &given, &blocked, now);
    let answered = latest.keys().filter(|id| own(id)).count();
    let asked = if delivery::enrolled(&st.store, &t.id)? { asked_live(st, &t.id, head, &given, &started)? } else { 0 };
    let live = outstanding(started.len(), answered, silent, 0, unknown) + asked;
    // Of two steps only one runs at a time.
    let need = if split_review::active(st, &t.id, head) && live > 0 { 1 } else { required(st, t, head) };
    Ok(counted(st, t, head, &given) + live < need)
}

/// Held from the last look at what a commit still needs until its reviewer is on record, so that no two
/// starts, by Council or the coordinator, can both go by the same look.
static STARTING: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub(super) fn starting() -> std::sync::MutexGuard<'static, ()> {
    STARTING.lock().unwrap_or_else(|p| p.into_inner())
}

/// No reviewer was started, because the commit doesn't need one any more.
#[derive(Debug)]
pub(super) struct NotOwed(String);

impl std::fmt::Display for NotOwed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NotOwed {}

/// The last look before a reviewer is created, under [`starting`]. `round`: what it is started for.
pub(super) fn check_owed(st: &AppState, created_by: &str, round: &Value) -> Result<()> {
    let (Some(target), Some(head)) = (round["target"].as_str(), round["sha"].as_str()) else { return Ok(()) };
    let t = st.store.thread(target)?;
    let why = if created_by == ORIGIN {
        (!still_owed(st, &t, head)?).then(|| "the commit doesn't need another review any more".to_string())
    } else {
        needless_review(st, &t, head)?
    };
    match why {
        Some(why) => Err(NotOwed(format!("No review was started for thread {}: {why}", t.number)).into()),
        None => Ok(()),
    }
}

/// The slot's reviewer, and that it is the one who tests, in one write: an exit can't leave the first
/// without the second.
fn record_reviewer(st: &AppState, thread: &str, head: &str, action: &str, reviewer: &str, place: &Place) {
    let tester = if *place == Place::CloudBeforeCodex { split_review::STEP } else { action };
    let _ = st.store.conn().execute(
        "UPDATE autopilot_actions SET detail=?5 WHERE thread_id=?1 AND sha=?2 AND action IN (?3,?4)",
        params![thread, head, action, tester, reviewer],
    );
}

/// No reviewer could be started. An `asked` one replaces a lost review, which this commit may have
/// had after an earlier `escalate` step: that one says nothing about this failure.
async fn no_reviewer(st: &Arc<AppState>, sink: &Sink, t: &Thread, head: &str, reason: &str, asked: bool) -> Result<()> {
    // The user chose who may review. Until one of those accounts can, this waits: nobody else takes
    // the review and nothing passes without it. Every heartbeat tries again.
    if let Some(allowed) = crate::orchestration::dispatch::review_providers(&st.store, Some(&t.project_id))? {
        let text = format!("Thread {} \"{}\" waits for its review of {}: only {} may review this project, and no such account can take it now ({reason}). Council starts the review by itself once one can. Nothing else is needed, and the work isn't published before that.", t.number, t.title, &head[..8.min(head.len())], allowed.join(" or "));
        let step = format!("no-reviewer:{}", allowed.join(","));
        report_once(st, sink, t, head, &step, &text)?;
        set_detail(st, &t.id, head, &step, &format!("Waiting for a reviewer: only {} may review this project, and no such account can take it now", allowed.join(" or ")));
        return Ok(());
    }
    if asked {
        release(st, &t.id, head, "escalate");
    }
    escalate(st, sink, t, head, reason).await
}

/// Distinct passing accounts this work needs at `head`: two for critical work, and for a commit that
/// Codex reviews after its tests (see `split_review`).
pub(crate) fn required(st: &AppState, t: &Thread, head: &str) -> usize {
    if crate::orchestration::dispatch::critical(&st.store, t).unwrap_or(true) || split_review::active(st, &t.id, head) { 2 } else { 1 }
}

/// How often Council asks one owner whether it is finished.
const READY_ASKS: usize = 3;

fn ask_ready(t: &Thread, head: &str) -> String {
    let how = if t.cloud {
        format!("push it and end your message with the line `{} <full commit SHA>`", delivery::READY_PREFIX)
    } else {
        format!("commit it and call ready_for_review (or end your message with the line `{} <full commit SHA>`)", delivery::READY_PREFIX)
    };
    format!("Your turn ended at {} without handing the work in, so nobody reviews it yet. If everything you were asked is finished, {how}. If you are not finished, go on. If you asked something, just say so again in one line: the coordinator answers.", &head[..8.min(head.len())])
}

/// Why a review of this owner's work at `head` that the coordinator asks for would be one too many,
/// or None when it is owed.
pub(crate) fn needless_review(st: &AppState, t: &Thread, head: &str) -> Result<Option<String>> {
    if !delivery::enrolled(&st.store, &t.id)? {
        return Ok(None);
    }
    if delivery::part(&st.store, &t.id)?.is_some() {
        return Ok(Some("it is a part of another thread's deliverable, which is reviewed as a whole".into()));
    }
    let items = review_state(st, t)?;
    // A finished worker (an older pull request, say) can't hand anything in any more.
    if t.status != "done" && !super::claude_cloud::applies(t) && !delivery::is_ready(&st.store, t, &items, head)? {
        return Ok(Some("its author hasn't handed this commit in. Call ready_for_review with its id if the work is finished".into()));
    }
    let given = verdicts(&items);
    let need = required(st, t, head);
    let passed = counted(st, t, head, &given);
    if settled_by(&given, head, passed, need) {
        return Ok(Some("the reviews this commit needs are already in".into()));
    }
    let now = now_ms();
    let done = history(st, &t.id)?;
    let live = delivery::reviewers_at(&st.store, &t.id, head)?.into_iter()
        .filter(|id| !given.iter().any(|v| v.by_thread == *id && v.sha == head) && !done.iter().any(|c| c.action == lost_step(id)) && !is_blocked(st, &t.id, id))
        .filter_map(|id| st.store.thread(&id).ok()).filter(|r| under_way(r, now) || review_unknown(st, r) && r.status != "done").count();
    // Of two steps only one runs at a time, and Council starts the other.
    let need = if split_review::active(st, &t.id, head) && live > 0 { 1 } else { need };
    Ok((live + passed >= need).then(|| "a review of this commit is already under way".to_string()))
}

/// Distinct accounts whose latest verdict on this commit is a pass.
fn passes(verdicts: &[Verdict], head: &str) -> usize {
    let mut latest: std::collections::HashMap<&str, &Verdict> = Default::default();
    for v in verdicts.iter().filter(|v| v.sha == head) {
        latest.insert(&v.by_thread, v);
    }
    latest.values().filter(|v| v.passed).map(|v| v.by_account.as_deref().unwrap_or(&v.by_thread)).collect::<std::collections::HashSet<_>>().len()
}

/// How many of the reviews it needs this commit passed: see [`required`].
fn counted(st: &AppState, t: &Thread, head: &str, verdicts: &[Verdict]) -> usize {
    split_review::passed(st, &t.id, head, verdicts).unwrap_or_else(|| passes(verdicts, head))
}

/// Every review this commit needs is in and passed, and no reviewer's latest word on it is a failure.
pub(crate) fn fully_passed(st: &AppState, t: &Thread, head: &str) -> Result<bool> {
    let given = verdicts(&st.store.items_of(&t.id, "review")?);
    let failed = given.iter().enumerate().any(|(i, v)| v.sha == head && !v.passed && !given[i + 1..].iter().any(|n| n.sha == head && n.by_thread == v.by_thread));
    Ok(!failed && counted(st, t, head, &given) >= required(st, t, head))
}

/// This commit has its verdict: enough passes, or a failure that sends it back.
fn settled_by(verdicts: &[Verdict], head: &str, passed: usize, need: usize) -> bool {
    let failed = verdicts.iter().rfind(|v| v.sha == head).is_some_and(|v| !v.passed);
    failed || passed >= need
}

/// The worker and commit this review was started for. Reviews from before rounds were recorded, and
/// ones of work without a deliverable, have none: the step that started them names both. That step
/// gets the reviewer's id only once its launch returns, so until then the brief says it.
fn asked_to_review(st: &AppState, r: &Thread) -> Result<Option<(String, String)>> {
    if let Some(round) = delivery::round(&st.store, &r.id)? {
        return Ok(Some((round.target, round.sha)));
    }
    if r.created_by != ORIGIN {
        return Ok(None);
    }
    let step = {
        let c = st.store.conn();
        init(&c)?;
        c.query_row("SELECT thread_id,sha FROM autopilot_actions WHERE detail=?1 AND action LIKE 'review:%' LIMIT 1",
            [&r.id], |row| Ok((row.get(0)?, row.get(1)?))).optional()?
    };
    Ok(step.or_else(|| in_brief(&r.task)))
}

/// The worker and commit named in the first line of a review's brief (see `start_reviewer`).
fn in_brief(task: &str) -> Option<(String, String)> {
    let line = task.lines().next()?.strip_prefix("Independently review worker ")?;
    // The worker's title comes before it and may say anything.
    let (id, rest) = line.rsplit_once("\" (id ")?.1.split_once(") at commit ")?;
    let sha = rest.split(' ').next()?;
    (uuid::Uuid::parse_str(id).is_ok() && sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| (id.to_string(), sha.to_string()))
}

/// Why this queued review has nothing left to review, if so. From saved evidence only, so the queue
/// can ask about every waiting review.
pub(crate) fn stale_review(st: &AppState, r: &Thread) -> Result<Option<&'static str>> {
    if r.status != "queued" {
        return Ok(None);
    }
    let Some((target, sha)) = asked_to_review(st, r)? else { return Ok(None) };
    if !st.store.thread_exists(&target)? {
        return Ok(Some("the work it was to review was removed"));
    }
    let t = st.store.thread(&target)?;
    let given = verdicts(&st.store.items_of(&t.id, "review")?);
    // Critical work gets every verdict it needs, also after the first one failed it: its owner then has
    // all the findings at once, and both accounts have read all of it.
    let answered: std::collections::HashSet<&str> = given.iter().filter(|v| v.sha == sha).map(|v| v.by_account.as_deref().unwrap_or(&v.by_thread)).collect();
    // In two steps it matters who answered, not how many.
    if split_review::passed(st, &t.id, &sha, &given).unwrap_or(answered.len()) >= required(st, &t, &sha) {
        return Ok(Some("the commit it was to review already has its verdict"));
    }
    // Council's replacement for a lost review that the coordinator asked for is still owed.
    if t.status == "done" && r.created_by == ORIGIN && over(st, &t, &sha)? {
        return Ok(Some("the work it was to review is finished"));
    }
    if !t.cloud && t.worktree_path.as_deref().is_some_and(|w| Path::new(w).exists()) {
        let wt = t.worktree_path.as_deref().unwrap_or_default();
        if git::git(Path::new(wt), &["rev-parse", "HEAD"])?.trim() != sha {
            return Ok(Some("its author has moved on to another commit"));
        }
    } else if super::claude_cloud::applies(&t) && head_read(&st.store, &t.id)?.is_some_and(|h| h != sha) {
        return Ok(Some("its author has moved on to another commit"));
    }
    Ok(None)
}

/// Take back queued reviews that have nothing left to do. The queue never starts one of them.
pub(crate) async fn retire_stale_reviews(st: &Arc<AppState>, sink: &Sink, project: Option<&str>) {
    for r in st.store.threads(project).unwrap_or_default().into_iter().filter(|r| r.kind == "worker" && r.status == "queued") {
        let (state, seen) = (st.clone(), r.clone());
        let Ok(Ok(Some(why))) = tokio::task::spawn_blocking(move || stale_review(&state, &seen)).await else { continue };
        super::note(st, sink, &r.id, &format!("Not started: {why}."));
        if let Err(e) = super::mark_done(st, sink, &r.id).await {
            eprintln!("council: couldn't take back the review by thread {}: {e:#}", r.number);
        }
    }
}

/// The step on the reviewed worker that says Council stopped waiting for this lost reviewer.
fn lost_step(reviewer: &str) -> String {
    format!("lost:{reviewer}")
}

/// Whether Council gave up on a lost review of this head. That happens once per head.
fn lost_at(st: &AppState, thread: &str, head: &str) -> Result<bool> {
    Ok(history(st, thread)?.iter().any(|c| c.sha == head && c.action.starts_with("lost:")))
}

/// Accounts of a provider other than Codex for a review in the cloud, if any can take it. Never the
/// author's own account.
fn other_provider(st: &AppState, project: &crate::store::Project, t: &Thread, count: usize, used: &[String]) -> Option<Vec<Account>> {
    if !st.settings().cloud_first {
        return None;
    }
    web_reviewer_accounts(st, project, t, count, used).ok().filter(|picked| !picked.iter().any(|a| Some(a.id.as_str()) == t.account_id.as_deref()))
}

/// Codex isn't going to deliver this review: nothing was heard for [`LOST_REVIEW_MS`], or Council
/// asked for the verdict and lost the answer as well, [`LOST_QUESTIONS`] times. A refused question is
/// a sign that the review still runs.
fn given_up(st: &AppState, r: &Thread, started: i64, now: i64) -> Result<bool> {
    let lost = |m: &crate::store::Item| m.label == "Council" && m.text == ASK_VERDICT && m.status.as_deref() == Some("cloud_uncertain");
    let asked = st.store.items(&r.id, None)?.iter().filter(|m| lost(m)).count()
        + history(st, &r.id)?.iter().filter(|c| c.action.starts_with("lost-answer:")).count();
    Ok(lost_review(r, started, now) || (outcome_unknown(r) && asked >= LOST_QUESTIONS))
}

/// Give up on a lost review, so that one other takes its place: with another provider, or wherever
/// a review can run once the lost one had its full [`LOST_REVIEW_MS`]. It only reads, so the worst a
/// second one costs is usage, and the lost one's verdict still counts if it arrives. False when it
/// is too early for that, or a review of this head was replaced before.
async fn replace_lost(st: &Arc<AppState>, sink: &Sink, t: &Thread, head: &str, r: &Thread, started: i64) -> Result<bool> {
    let over = ended(r, now_ms());
    let project = st.store.project(&t.project_id)?;
    if !enabled(st) || lost_at(st, &t.id, head)?
        || (!over && other_provider(st, &project, t, 1, &[]).is_none() && !lost_review(r, started, now_ms()))
    {
        return Ok(false);
    }
    let text = if over { format!(
        "The cloud review of thread {} \"{}\" at {} by thread {} ended without a `COUNCIL_VERDICT` line, so that commit is still unreviewed, whatever the review says. Council starts another review by itself, with Claude if it can take it. No action needed.",
        t.number, t.title, &head[..8.min(head.len())], r.number,
    ) } else { format!(
        "Council lost the connection to the cloud review of thread {} \"{}\" at {} by thread {}, and Codex didn't return its verdict. Council starts another review by itself, with Claude if it can take it. No action needed. If the first verdict still arrives, it counts too.",
        t.number, t.title, &head[..8.min(head.len())], r.number,
    ) };
    report_once(st, sink, t, head, &lost_step(&r.id), &text)
}

/// A finished worker needs no review any more, unless the coordinator asked for one of this commit
/// and it has no verdict yet. Finished doesn't mean reviewed: the coordinator can mark a worker done
/// by itself, and the older pull requests that `clear_sweep` has it send to review are all of
/// finished workers.
fn over(st: &AppState, t: &Thread, sha: &str) -> Result<bool> {
    if t.status != "done" {
        return Ok(false);
    }
    Ok(super::auto_publish::held(st, &t.id).is_some() || !asked_reviews(st, t, sha)?.iter().any(|r| r.created_by != ORIGIN)
        || verdicts(&st.store.items_of(&t.id, "review")?).iter().any(|v| v.sha == sha))
}

/// The cloud reviews that the coordinator started of this commit.
fn asked_reviews(st: &AppState, t: &Thread, sha: &str) -> Result<Vec<Thread>> {
    let ids: Vec<String> = {
        let c = st.store.conn();
        init(&c)?;
        let mut q = c.prepare("SELECT thread_id FROM autopilot_actions WHERE sha=?1 AND action='review-head'")?;
        let rows = q.query_map([sha], |r| r.get(0))?;
        rows.collect::<std::result::Result<_, _>>()?
    };
    Ok(ids.iter().filter_map(|id| st.store.thread(id).ok()).filter(|r| cloud_reviewer_target(st, r).as_deref() == Some(t.id.as_str())).collect())
}

/// This review's turn is over, and there was time to read a verdict from it.
fn ended(r: &Thread, now: i64) -> bool {
    codex_cloud(r) && matches!(r.status.as_str(), "idle" | "stopped" | "failed")
        && r.cloud_monitor.as_ref().is_some_and(|m| m.recovery.is_none() && matches!(m.state.as_str(), "completed" | "failed"))
        && now - last_sign(r, now).max(r.updated_at.filter(|at| *at <= now).unwrap_or(0)) >= NO_VERDICT_MS
}

/// Whether nothing looks after this worker's own reviews once they are started: `advance_worker`
/// never gets to a finished worker, or to visual work.
fn unattended(st: &AppState, t: &Thread) -> bool {
    t.status == "done" || !drives(st, t)
}

/// A review that Council started itself for such a worker ended without a verdict, and Council starts
/// no other one. Said once for each reviewer.
fn report_unreviewed(st: &AppState, sink: &Sink, r: &Thread, target: &str) -> Result<()> {
    let t = st.store.thread(target)?;
    let started = history(st, target)?.into_iter().find(|c| c.action.starts_with("review:") && c.detail.as_deref() == Some(r.id.as_str()));
    let Some(started) = started else { return Ok(()) };
    if !unattended(st, &t) || over(st, &t, &started.sha)? {
        return Ok(());
    }
    say_unreviewed(st, sink, r, &t, &started.sha)
}

fn say_unreviewed(st: &AppState, sink: &Sink, r: &Thread, t: &Thread, sha: &str) -> Result<()> {
    let text = format!(
        "The review of thread {} \"{}\" at {} by thread {} ended without a verdict, and Council already replaced a review of that commit once, so it is still unreviewed. Start another review of it with spawn_worker and review_of. Don't ask the user to approve or label unreviewed work.",
        t.number, t.title, &sha[..8.min(sha.len())], r.number,
    );
    report_once(st, sink, t, sha, &format!("unreviewed:{}", r.id), &text).map(|_| ())
}

/// Whether this review may still give a verdict.
fn under_way(r: &Thread, now: i64) -> bool {
    if codex_cloud(r) {
        return r.status != "done" && !outcome_unknown(r) && !ended(r, now);
    }
    r.status == "queued" || super::status::RUNNING.contains(&r.status.as_str()) || r.cloud && r.status == "cloud_pending"
}

/// The replacement was lost as well (see [`given_up`]). For other workers `escalate_lost_reviews`
/// says so.
fn report_lost_again(st: &AppState, sink: &Sink, r: &Thread) -> Result<()> {
    if r.status == "done" || !outcome_unknown(r) || crate::orchestration::archive::is_archived(&st.store.conn(), &r.id) {
        return Ok(());
    }
    let Some(target) = review_target(st, r) else { return Ok(()) };
    let started = history(st, &target)?.into_iter().find(|c| c.action.starts_with("review:") && c.detail.as_deref() == Some(r.id.as_str()));
    if !started.is_some_and(|c| lost_review(r, c.created_at, now_ms())) {
        return Ok(());
    }
    report_unreviewed(st, sink, r, &target)
}

/// A review the coordinator started was lost (see [`given_up`]): start another one of that commit.
/// Council's own lost reviews are replaced when their worker is looked at (`escalate_lost_reviews`).
async fn replace_asked_review(st: &Arc<AppState>, sink: &Sink, r: &Thread) -> Result<()> {
    let now = now_ms();
    let over_now = ended(r, now);
    if r.status == "done" || !(outcome_unknown(r) || over_now) || crate::orchestration::archive::is_archived(&st.store.conn(), &r.id) {
        return Ok(());
    }
    if awaits_recording(st, r)? {
        return Ok(());
    }
    let Some(target) = cloud_reviewer_target(st, r) else { return Ok(()) };
    let Some(pinned) = history(st, &r.id)?.into_iter().find(|c| c.action == "review-head") else { return Ok(()) };
    if !(over_now && st.store.cloud_open(&r.id)?.is_empty() || given_up(st, r, pinned.created_at, now)?) {
        return Ok(());
    }
    if keep_failure(st, r, &target).await? || !enabled(st) {
        return Ok(());
    }
    let (t, head) = (st.store.thread(&target)?, pinned.sha);
    // Whoever still wanted an old one has got it some other way since.
    if (over_now || t.status == "done") && now - pinned.created_at > ASKED_RECENTLY_MS {
        return Ok(());
    }
    // The coordinator may have started another one itself.
    if asked_reviews(st, &t, &head)?.iter().any(|o| o.id != r.id && (under_way(o, now) || awaits_recording(st, o).unwrap_or(true))) {
        return Ok(());
    }
    let done: Vec<_> = history(st, &t.id)?.into_iter().filter(|c| c.sha == head).collect();
    let gave_up = done.iter().find(|c| c.action == lost_step(&r.id)).map(|c| c.created_at);
    // Council then said that it can't start another one. Not over and over.
    let refused = gave_up.is_some_and(|at| done.iter().any(|c| c.action == "escalate" && c.created_at >= at));
    if refused || verdicts(&st.store.items_of(&t.id, "review")?).iter().any(|v| v.sha == head) || is_blocked(st, &t.id, &r.id)
        || over(st, &t, &head)? || crate::orchestration::archive::is_archived(&st.store.conn(), &t.id)
        || super::current_head(st, &t).await? != head
    {
        return Ok(());
    }
    // Council's own reviews of this commit: the replacement, or one from before the coordinator's.
    let own: Vec<_> = done.iter().filter(|c| c.action.starts_with("review:")).collect();
    if !own.is_empty() || gave_up.is_none() && lost_at(st, &t.id, &head)? {
        let live = own.iter().any(|c| match c.detail.as_deref().and_then(|id| st.store.thread(id).ok()) {
            Some(o) => under_way(&o, now),
            None => c.live(now),
        });
        // What became of a replacement is told about on its own (`report_unreviewed`).
        if gave_up.is_none() && !live && (over_now || lost_review(r, pinned.created_at, now)) {
            say_unreviewed(st, sink, r, &t, &head)?;
        }
        return Ok(());
    }
    // An earlier pass may have ended between giving up and starting the next review.
    if gave_up.is_none() && !replace_lost(st, sink, &t, &head, r, pinned.created_at).await? {
        return Ok(());
    }
    start_reviews(st, sink, &t, &head, 1, 0, true).await
}

/// Resume a crashed worker once its backoff has passed and a local slot is free. Each attempt is
/// claimed once, so the status event, heartbeat passes and a restart never resume it twice. If
/// someone else (the coordinator, the user, a redelivered instruction) restarts it first, this
/// step finds it running and does nothing.
async fn resume_crashed(st: &Arc<AppState>, sink: &Sink, t: &Thread, head: &str, attempt: u32) -> Result<()> {
    let action = format!("resume:{attempt}");
    if claim(st, &t.id, "", &crash_seen(t), None)? {
        complete(st, &t.id, "", &crash_seen(t));
    }
    let last = history(st, &t.id)?.into_iter().filter(|c| c.action.starts_with("resume:")).map(|c| c.created_at).max().unwrap_or(0);
    let due = t.updated_at.unwrap_or(0).max(last) + (RESUME_BACKOFF_MS << (attempt - 1).min(6));
    let now = now_ms();
    if now < due {
        schedule(st, sink, &t.id, (due - now) as u64);
        return Ok(());
    }
    // The planner's retry budget (`max_retries`, counted in `orchestration_tasks.attempts`) is the
    // same one a manual restart meets. Out of it, escalate instead of trying a start it would refuse.
    match crate::orchestration::dispatch::hold(st, t) {
        Ok(Some(reason)) if reason == "retries_exhausted" => {
            return escalate(st, sink, t, head, "its process stopped unexpectedly again and its retry budget (max_retries) is used up").await;
        }
        // Held for now (a dependency, a file reservation, the parallel limit): a later pass retries.
        Ok(Some(reason)) => {
            let text = format!("Thread {} \"{}\" stopped unexpectedly. Council resumes it as soon as it can: it waits for {}.", t.number, t.title, hold_words(&reason));
            report_once(st, sink, t, "", &format!("crash-held:{}", t.updated_at.unwrap_or(0)), &text)?;
            return Ok(());
        }
        _ => {}
    }
    if !claim(st, &t.id, head, &action, t.error.as_deref())? {
        return Ok(());
    }
    // Within the local worker limit, ahead of new work. The next slot release retries. Claimed
    // first, as every other step is, so only one pass ever holds this worker's slot.
    let Some(_slot) = take_slot(st, sink, t).await else {
        release(st, &t.id, head, &action);
        return Ok(());
    };
    // Restarted, stopped or replaced since this pass read it.
    let current = st.store.thread(&t.id)?;
    if current.status != "failed" || current.generation != t.generation || current.updated_at != t.updated_at || super::net::message_under_way(st, &current) {
        release(st, &t.id, head, &action);
        return Ok(());
    }
    let why = t.error.as_deref().map(|e| format!(" ({})", e.lines().next().unwrap_or(e))).unwrap_or_default();
    let text = format!(
        "Your previous run stopped unexpectedly before the turn finished{why}. Continue the task where you left off. Check `git status` first: partial changes from the interrupted turn may be uncommitted. Commit the finished work when you are done."
    );
    match super::send(st.clone(), sink.clone(), &t.id, &text, "Council").await {
        Ok(()) => {
            complete(st, &t.id, head, &action);
            let msg = format!("Thread {} \"{}\" stopped unexpectedly. Council resumed it by itself (attempt {attempt} at {}).", t.number, t.title, &head[..8.min(head.len())]);
            super::note(st, sink, &t.id, &msg);
            coordinator::note(st, sink, &t.project_id, format!("[Council] {msg} No action needed unless it stops again.")).await;
        }
        Err(_) if super::is_running(st, &t.id).await => release(st, &t.id, head, &action),
        Err(e) => {
            // A failed restart still counts, so a worker that can't start escalates in bounded time.
            complete(st, &t.id, head, &action);
            super::note(st, sink, &t.id, &format!("Council could not resume this worker (attempt {attempt}): {e:#}"));
            schedule(st, sink, &t.id, (RESUME_BACKOFF_MS << attempt.min(6)) as u64);
        }
    }
    Ok(())
}

fn hold_words(reason: &str) -> &'static str {
    match reason {
        "parallel_limit" | "provider_limit" => "a free worker slot",
        "file_conflict" => "files another worker is using",
        _ => "work it depends on",
    }
}

/// A usage limit that resets this soon is waited out: a move to another account starts a new
/// session, which has only a summary of the work so far.
const LIMIT_WAIT_MS: i64 = 30 * 60_000;
/// Times one hit limit's turn is tried again before the coordinator and the user decide.
const LIMIT_TRIES: usize = 3;

/// The account a worker cut off by its usage limit can go on with, or None to wait for the reset.
/// An account that is nearly out too is no help. Critical work, work on another computer (its own
/// sign-in) and a model the other provider doesn't have stay where they are.
fn limit_fallback(st: &AppState, t: &Thread, account: &str) -> Result<Option<Account>> {
    let elsewhere = t.worktree_path.as_deref().is_some_and(|w| crate::devices::split(w).is_some());
    if elsewhere || crate::orchestration::dispatch::critical(&st.store, t)? {
        return Ok(None);
    }
    let now = now_ms();
    let reset = crate::chats::limits(st).into_iter().find(|l| l.account_id == account && l.limited).and_then(|l| l.resets_at).map(|r| r.saturating_mul(1000));
    if reset.is_some_and(|r| r > now && r - now <= LIMIT_WAIT_MS) {
        return Ok(None);
    }
    let mut others: Vec<Account> = st.store.accounts()?.into_iter()
        .filter(|a| a.id != account && !crate::chats::nearly_out(st, &a.id))
        .filter(|a| t.model.is_none() || a.kind.as_str() == t.backend)
        // A route the policies, a pinned account or routing refuse for this work is no way out.
        .filter(|a| crate::orchestration::launch(&st.store, &st.settings(), a, Some(&t.project_id), Some(&t.id), t.model.as_deref(), None).is_ok())
        .collect();
    others.sort_by_key(|a| a.kind.as_str() != t.backend);
    Ok(others.into_iter().next())
}

/// A local worker whose turn was cut off by its account's usage limit: move it to an account with
/// usage left, or else go on in the same session once the limit is over. Nobody has to notice.
async fn continue_after_limit(st: &Arc<AppState>, sink: &Sink, t: &Thread) -> Result<()> {
    let account = t.account_id.as_deref().context("Missing account")?;
    let hit = t.updated_at.unwrap_or(0);
    let remote = t.worktree_path.as_deref().is_some_and(|w| crate::devices::split(w).is_some());
    let held = crate::chats::exhausted(st, account)
        // Another computer's own sign-in has a limit that isn't recorded here.
        || (remote && now_ms() < hit + crate::orchestration::UNDATED_HOLD_MS);
    let prefix = format!("limit:{hit}:");
    let tries = history(st, &t.id)?.iter().filter(|c| c.action.starts_with(&prefix) && c.completed).count();
    let other = if held { limit_fallback(st, t, account)? } else { None };
    if held && (other.is_none() || tries > 0) {
        return Ok(());
    }
    if tries >= LIMIT_TRIES {
        return escalate(st, sink, t, "", "it hit its account's usage limit and Council couldn't continue it").await;
    }
    match crate::orchestration::dispatch::hold(st, t) {
        Ok(Some(reason)) if reason == "retries_exhausted" => {
            return escalate(st, sink, t, "", "it hit its account's usage limit and its retry budget (max_retries) is used up").await;
        }
        Ok(None) => {}
        // Held for now, or unreadable: a later pass tries again.
        _ => return Ok(()),
    }
    let action = format!("{prefix}{}", tries + 1);
    if !claim(st, &t.id, "", &action, None)? {
        return Ok(());
    }
    let Some(_slot) = take_slot(st, sink, t).await else {
        release(st, &t.id, "", &action);
        return Ok(());
    };
    // Resumed, switched or stopped since this pass read it.
    let current = st.store.thread(&t.id)?;
    if current.status != "usage_limit" || current.generation != t.generation || current.updated_at != t.updated_at {
        release(st, &t.id, "", &action);
        return Ok(());
    }
    let (sent, how) = match &other {
        Some(a) => {
            let moved: super::Boxed<'_, Result<()>> = Box::pin(super::switch(st.clone(), sink.clone(), &t.id, &a.id, t.model.clone()));
            (moved.await, format!("moved it to {}", a.name))
        }
        None => {
            let text = "Your previous turn was cut off by the account's usage limit, which is over now. Continue the task where you left off. Check `git status` first: partial changes may be uncommitted. Commit the finished work when you are done.";
            (super::send(st.clone(), sink.clone(), &t.id, text, "Council").await, "continued it now that the limit is over".into())
        }
    };
    complete(st, &t.id, "", &action);
    match sent {
        Ok(()) => {
            let msg = format!("Thread {} \"{}\" was cut off by its account's usage limit. Council {how}.", t.number, t.title);
            super::note(st, sink, &t.id, &msg);
            coordinator::note(st, sink, &t.project_id, format!("[Council] {msg} No action needed.")).await;
        }
        Err(e) => {
            let why = format!("Council could not continue this worker after its usage limit: {e:#}");
            super::note(st, sink, &t.id, &why);
            coordinator::note(st, sink, &t.project_id, format!("[Council] Thread {} \"{}\": {why}", t.number, t.title)).await;
        }
    }
    Ok(())
}

/// Tries in a row before the coordinator hears that a worker's connection doesn't come back.
const RECONNECT_TELL: usize = 8;
/// Tries further apart than this aren't in a row.
const RECONNECT_ROW_MS: i64 = 2 * 60 * 60_000;
/// Times one cut-off turn's "go on" may fail to reach its worker.
const RECONNECT_SENDS: usize = 3;

/// Whether Council continues this local worker or reviewer by itself when a lost connection cuts
/// its turn off. Without a session there is nothing to go on with.
pub(crate) fn continues_after_drop(st: &AppState, t: &Thread) -> bool {
    enabled(st) && !t.cloud && t.kind == "worker" && t.status == "failed" && t.session_id.is_some()
        && !crate::orchestration::review_host::assigned(t)
        && (t.worktree_path.as_deref().is_none_or(|w| crate::devices::split(w).is_some() || Path::new(w).exists())
            // Its next start makes the folder again.
            || matches!(super::worktree_cleanup::removed(st, t), Ok(Some(_))))
        && enabled_since(st).is_ok_and(|since| t.started_at.is_none_or(|at| at >= since))
        && !crate::orchestration::archive::is_archived(&st.store.conn(), &t.id)
}

/// A local worker or reviewer whose turn a lost connection cut off at `failed_at`: go on in the
/// same session once the connection is back (see `net`), however often that takes. It is neither a
/// crash nor a failed attempt, so it uses up neither budget. False when the usual steps for a
/// failed thread apply instead.
async fn reconnect(st: &Arc<AppState>, sink: &Sink, t: &Thread, failed_at: i64) -> Result<bool> {
    if let Some(target) = review_target(st, t) {
        let answered = verdicts(&st.store.items_of(&target, "review")?).iter().any(|v| v.by_thread == t.id) || is_blocked(st, &target, &t.id);
        if answered || superseded(st, t, &target).await? {
            return Ok(false);
        }
    }
    if let Some((error, _)) = super::net::lost(st, t) {
        let seen = super::net::taken_on(&error);
        if claim(st, &t.id, "", &seen, None)? {
            complete(st, &t.id, "", &seen);
        }
    }
    // Someone else has its job by now.
    if super::web_watch::successor(&st.store, t)?.is_some() {
        return Ok(true);
    }
    let now = now_ms();
    let past = history(st, &t.id)?;
    let tried: Vec<&Claimed> = past.iter().filter(|c| c.action.starts_with("reconnect:") && now - c.created_at < RECONNECT_ROW_MS).collect();
    if !super::net::due(&super::net::link(st), failed_at, tried.iter().map(|c| c.created_at).max(), tried.len() as u32, now) {
        return Ok(true);
    }
    if tried.len() >= RECONNECT_TELL && !past.iter().any(|c| c.action.starts_with("no-connection:") && now - c.created_at < 24 * 60 * 60_000) {
        let text = format!(
            "Thread {} \"{}\" keeps losing its connection. Council goes on trying, and it continues by itself once that works. If the rest of the internet works, the service itself may be down.",
            t.number, t.title,
        );
        report_once(st, sink, t, "", &format!("no-connection:{failed_at}"), &text)?;
    }
    let prefix = format!("reconnect:{failed_at}:");
    let sends = past.iter().filter(|c| c.action.starts_with(&prefix) && c.completed).count();
    if sends >= RECONNECT_SENDS {
        return give_up_reconnect(st, sink, t, failed_at, "it lost its connection and Council couldn't continue it").await;
    }
    // The planner counted the failure as an attempt.
    let counted = format!("not-an-attempt:{failed_at}");
    if claim(st, &t.id, "", &counted, None)? {
        st.store.conn().execute("UPDATE orchestration_tasks SET attempts=max(attempts-1,0) WHERE id=?", [&t.id])?;
        complete(st, &t.id, "", &counted);
    }
    match crate::orchestration::dispatch::hold(st, t) {
        Ok(Some(reason)) if reason == "retries_exhausted" => {
            return give_up_reconnect(st, sink, t, failed_at, "it lost its connection and its retry budget (max_retries) is used up").await;
        }
        Ok(None) => {}
        Ok(Some(reason)) if reason == "parallel_limit" => {
            hold(st, sink, &t.id);
            return Ok(true);
        }
        // Held for now, or unreadable: a later pass tries again.
        _ => return Ok(true),
    }
    let action = format!("{prefix}{}", sends + 1);
    if !claim(st, &t.id, "", &action, None)? {
        return Ok(true);
    }
    let Some(_slot) = take_slot(st, sink, t).await else {
        release(st, &t.id, "", &action);
        return Ok(true);
    };
    // Resumed, stopped or replaced since this pass read it.
    let current = st.store.thread(&t.id)?;
    if current.status != "failed" || current.generation != t.generation || super::net::cut_off(st, &current) != Some(failed_at) {
        release(st, &t.id, "", &action);
        return Ok(true);
    }
    match super::send(st.clone(), sink.clone(), &t.id, super::net::GO_ON, "Council").await {
        Ok(()) => super::note(st, sink, &t.id, "A lost connection cut this turn off. Council continued it."),
        // Others that came back at the same moment took the free places first: its turn comes.
        Err(e) if crate::orchestration::dispatch::held(&e) => {
            release(st, &t.id, "", &action);
            if slot_hold(&e, &t.id) {
                hold(st, sink, &t.id);
            }
            return Ok(true);
        }
        Err(e) => super::note(st, sink, &t.id, &format!("Council could not continue this worker after a lost connection: {e:#}")),
    }
    complete(st, &t.id, "", &action);
    Ok(true)
}

fn reconnect_over(failed_at: i64) -> String {
    format!("reconnect-over:{failed_at}")
}

/// Another reviewer takes a review over. A worker is for the coordinator and the user to decide on.
async fn give_up_reconnect(st: &Arc<AppState>, sink: &Sink, t: &Thread, failed_at: i64, why: &str) -> Result<bool> {
    let action = reconnect_over(failed_at);
    if claim(st, &t.id, "", &action, None)? {
        complete(st, &t.id, "", &action);
    }
    if is_reviewer(t) {
        return Ok(false);
    }
    escalate(st, sink, t, "", why).await?;
    Ok(true)
}

/// Whether this worker was cut off by a lost connection and goes on when that is back.
pub(super) fn reconnects(st: &AppState, r: &Thread) -> bool {
    continues_after_drop(st, r)
        && super::net::cut_off(st, r).is_some_and(|at| completed_at(st, &r.id, "", &reconnect_over(at)).is_none())
}

/// Whether Council continues this worker by itself after a usage limit.
pub(crate) fn continues_after_limit(st: &AppState, t: &Thread) -> bool {
    enabled(st) && !t.cloud && t.status == "usage_limit" && enabled_since(st).is_ok_and(|since| eligible(t, since))
}

/// Run one pass for a worker in the background. Type-erased, so a step that records a verdict
/// (which hands it on through here) doesn't make `advance` a recursive future type.
pub fn spawn_advance(st: Arc<AppState>, sink: Sink, id: String) {
    let pass: std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> = Box::pin(async move { advance(&st, &sink, &id).await });
    tokio::spawn(pass);
}

/// Run one pass for a worker after `ms`. At most one is pending per worker.
fn schedule(st: &Arc<AppState>, sink: &Sink, thread_id: &str, ms: u64) {
    static PENDING: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    {
        let mut pending = PENDING.lock().unwrap_or_else(|p| p.into_inner());
        if pending.iter().any(|id| id == thread_id) {
            return;
        }
        pending.push(thread_id.to_string());
    }
    let (st, sink, id) = (st.clone(), sink.clone(), thread_id.to_string());
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(ms + 10)).await;
        PENDING.lock().unwrap_or_else(|p| p.into_inner()).retain(|x| x != &id);
        advance(&st, &sink, &id).await;
    });
}

pub(super) async fn escalate(st: &Arc<AppState>, sink: &Sink, t: &Thread, head: &str, reason: &str) -> Result<()> {
    if claim(st, &t.id, head, "escalate", Some(reason))? {
        let text = format!("Council stopped handing off thread {} \"{}\" at {}: {reason}. It needs a decision.", t.number, t.title, &head[..8.min(head.len())]);
        super::note(st, sink, &t.id, &text);
        coordinator::note(st, sink, &t.project_id, format!("[Council] {text}")).await;
        coordinator::notify_desktop(st, "Work needs a decision", &text);
        complete(st, &t.id, head, "escalate");
    }
    Ok(())
}

/// The current head waits for a cloud reviewer whose stream was lost: tell the coordinator and the
/// user, once per head, reviewer and monitor generation. Only a report. The reviewer stays
/// outstanding and untouched, and the worker keeps its slot, files and branch: this is not an
/// `escalate` step, which `web_session_active` reads as the end of a web session's work.
async fn escalate_lost_reviews(st: &Arc<AppState>, sink: &Sink, t: &Thread, f: &Facts) -> Result<()> {
    let done = history(st, &t.id)?;
    for review in done.iter().filter(|c| c.sha == f.head && c.action.starts_with("review:") && c.completed) {
        let Some(r) = review.detail.as_deref().and_then(|id| st.store.thread(id).ok()) else { continue };
        let now = now_ms();
        // Nothing more can ever arrive from a launch without a task ID, so there's no point waiting.
        let unlaunched = st.store.cloud_launch_unconfirmed(&r)?;
        if !(unlaunched || given_up(st, &r, review.created_at, now)?) || f.verdicts.iter().any(|v| v.by_thread == r.id && v.sha == f.head) && open_failure(st, &r, &t.id)?.is_none() {
            continue;
        }
        // Hidden from the board by the user: Council leaves it exactly as it is.
        if crate::orchestration::archive::is_archived(&st.store.conn(), &r.id) || awaits_recording(st, &r)? {
            continue;
        }
        // A restored monitor has a new generation but follows the same lost turn: that was already
        // reported unless something happened with the task since.
        let reviewer = format!("lost-review:{}:", r.id);
        if done.iter().any(|c| c.sha == f.head && c.action.starts_with(&reviewer) && c.created_at >= last_sign(&r, now)) {
            continue;
        }
        // It failed the commit in a report that isn't complete, and won't complete it any more.
        if keep_failure(st, &r, &t.id).await? {
            continue;
        }
        // The head may have moved on since it was read.
        if super::current_head(st, t).await? != f.head || (t.cloud && !cloud_settled(st, t)?) || !super::same_turn(st, t)? {
            return Ok(());
        }
        // Not for a launch without a task ID: what that one still holds is the user's to settle.
        if !unlaunched && replace_lost(st, sink, t, &f.head, &r, review.created_at).await? {
            return advance_worker(st, sink, t).await;
        }
        // Replaced, maybe by another pass just now: nobody has to decide anything about this one.
        if history(st, &t.id)?.iter().any(|c| c.sha == f.head && c.action == lost_step(&r.id)) {
            continue;
        }
        // Asking goes on until then.
        if !(unlaunched || lost_review(&r, review.created_at, now)) {
            continue;
        }
        let action = format!("{reviewer}{}", r.generation);
        let text = if unlaunched { format!(
            "Council started a cloud review of thread {} \"{}\" at {} (thread {}), but never got a task it can trust back from Codex. A review may be running there without Council seeing it, so its outcome is unknown: this is neither a pass nor a fail, and Council has not started another one. A review changes nothing, so a second one does no harm: mark thread {} done (the coordinator can do it with mark_worker_done) and Council starts a new one.",
            t.number, t.title, &f.head[..8.min(f.head.len())], r.number, r.number,
        ) } else { format!(
            "The cloud review of thread {} \"{}\" at {} by thread {} (Codex task {}) has had no live stream or verdict for {} minutes. Its outcome is unknown: it may still be running, so this is neither a pass nor a fail. Council keeps waiting and has not stopped or replaced it. A review changes nothing, so a second one does no harm: the coordinator can mark thread {} done with mark_worker_done and start another review of this commit.",
            t.number, t.title, &f.head[..8.min(f.head.len())], r.number, r.session_id.as_deref().unwrap_or_default(), LOST_REVIEW_MS / 60_000, r.number,
        ) };
        if !report_once(st, sink, t, &f.head, &action, &text)? {
            continue;
        }
        coordinator::notify_desktop(st, "A cloud review needs a decision", &text);
    }
    Ok(())
}

/// Council's question to a lost review, if it is the oldest open message.
fn own_question(open: &[crate::store::Item]) -> Option<&crate::store::Item> {
    open.first().filter(|m| m.label == "Council" && m.text == ASK_VERDICT)
}

/// Refused, held or uncertain: nothing sends it unless someone acts on it.
fn resting(m: &crate::store::Item) -> bool {
    matches!(m.status.as_deref(), Some("cloud_rejected" | "cloud_pending" | "cloud_uncertain"))
}

/// This process watches the task. A monitor restored after a restart, or by Resume without a
/// message, only looks on.
fn active(r: &Thread) -> bool {
    r.cloud_monitor.as_ref().is_some_and(|m| !m.passive && m.recovery.is_none())
}

/// Take back Council's own question while it rests, so that it never stands in the way of someone
/// else's message. What was held behind it goes out in order, unless the monitor only looks on:
/// that one sends nothing by itself. An active monitor does it itself (`Cmd::CloudRelease`): it
/// holds the queue in a separate step after a refusal, which would hold the released messages again.
pub(crate) async fn withdraw_question(st: &AppState, sink: &Sink, r: &Thread) -> Result<()> {
    let workers = st.workers.lock().await;
    if !own_question(&st.store.cloud_open(&r.id)?).is_some_and(resting) {
        return Ok(());
    }
    if let Some(entry) = workers.get(&r.id).filter(|_| active(r)) {
        // A monitor that is ending can't take it. The question then stays until the next heartbeat.
        let _ = entry.send_for_generation(r.generation, super::worker::Cmd::CloudRelease);
        return Ok(());
    }
    take_back(st, sink, &r.id, r.generation, false)
}

/// See [`withdraw_question`]. `release` sends what was held behind the question.
pub(crate) fn take_back(st: &AppState, sink: &Sink, id: &str, generation: i64, release: bool) -> Result<()> {
    let open = st.store.cloud_open(id)?;
    let Some(m) = own_question(&open).filter(|m| resting(m)) else { return Ok(()) };
    for item in st.store.cloud_withdraw(id, generation, m, release)? {
        super::worker::emit(sink, id, "item_updated", json!({"item": item}));
    }
    Ok(())
}

/// Ask a cloud reviewer whose stream was lost for its verdict (see [`ASK_LOST_MS`]). Only while this
/// process monitors the task and nobody else has a message waiting for it. At most [`ASKS`] times;
/// then the question is withdrawn and [`escalate_lost_reviews`] reports the review.
async fn ask_lost_review(st: &Arc<AppState>, sink: &Sink, r: &Thread) -> Result<()> {
    if r.status == "done" {
        return Ok(());
    }
    let open = st.store.cloud_open(&r.id)?;
    let own = own_question(&open);
    // A recorded loss, or a refusal since: a launcher that has only just named its task is neither.
    let lost = active(r) && super::is_running(st, &r.id).await && r.status == "working" && outcome_unknown(r)
        && r.cloud_monitor.as_ref().is_some_and(|m| m.disconnect.is_some() || m.state == "busy");
    if own.is_none() && (!lost || !open.is_empty()) {
        return Ok(());
    }
    if own.is_some_and(|m| !resting(m)) {
        return Ok(()); // on its way
    }
    let steps: Vec<_> = history(st, &r.id)?.into_iter().filter(|c| c.action.starts_with("ask-verdict:")).collect();
    let now = now_ms();
    let last = steps.iter().map(|c| c.created_at).max().unwrap_or(0).max(last_sign(r, now));
    let due = now - last >= ASK_LOST_MS;
    if !lost || open.len() > 1 || (due && steps.len() >= ASKS) {
        return withdraw_question(st, sink, r).await;
    }
    if !due || crate::orchestration::archive::is_archived(&st.store.conn(), &r.id)
        || r.account_id.as_deref().is_none_or(|a| crate::chats::exhausted(st, a))
    {
        return Ok(());
    }
    let Some(target) = review_target(st, r).or_else(|| cloud_reviewer_target(st, r)) else { return Ok(()) };
    let answered = verdicts(&st.store.items_of(&target, "review")?).iter().any(|v| v.by_thread == r.id) || is_blocked(st, &target, &r.id);
    let t = st.store.thread(&target)?;
    let started = history(st, &r.id)?.into_iter().find(|c| c.action == "review-head").map(|c| c.sha).unwrap_or_default();
    if answered || over(st, &t, &started)? || superseded(st, r, &target).await? {
        return Ok(());
    }
    // A coordinator's reviewer keeps the commit it was started on in its own history.
    if let Some(started) = history(st, &r.id)?.into_iter().find(|c| c.action == "review-head") {
        if super::current_head(st, &t).await? != started.sha {
            return Ok(());
        }
    }
    let step = format!("ask-verdict:{}", steps.len() + 1);
    // Someone may have written to it during the requests to GitHub: their message goes first.
    let ids = |rows: &[crate::store::Item]| rows.iter().map(|m| m.id.clone()).collect::<Vec<_>>();
    if !super::same_run(st, r)? || ids(&st.store.cloud_open(&r.id)?) != ids(&open) || !claim(st, &r.id, "", &step, None)? {
        return Ok(());
    }
    let sent = async {
        match own.and_then(|m| m.status.as_deref().map(|s| (m, s))) {
            // The stream was lost again on the question, which is safe to ask twice.
            Some((m, s @ "cloud_uncertain")) => {
                super::recover_cloud(st, sink, &r.id, r.generation, &m.id, s).await?;
                let answer = format!("lost-answer:{}", steps.len());
                if claim(st, &r.id, "", &answer, None)? {
                    complete(st, &r.id, "", &answer);
                }
                super::send(st.clone(), sink.clone(), &r.id, ASK_VERDICT, "Council").await
            }
            // Refused as busy, or held for want of a slot: the same message again.
            Some((m, s)) => super::recover_cloud(st, sink, &r.id, r.generation, &m.id, s).await,
            None => super::send(st.clone(), sink.clone(), &r.id, ASK_VERDICT, "Council").await,
        }
    }
    .await;
    complete(st, &r.id, "", &step);
    sent
}

/// Record a step together with its notes for the thread and the coordinator, in one transaction: an
/// exit at any point leaves either all of them or none, so nothing is ever said twice or lost.
/// False when the step was recorded before. The coordinator takes its note when its turn ends or
/// on the heartbeat, which also restores notes left by an exit. Without a coordinator the note
/// waits for the first one: this is said only once, so it can't be dropped as other notes are.
pub(super) fn report_once(st: &AppState, sink: &Sink, t: &Thread, sha: &str, action: &str, text: &str) -> Result<bool> {
    let id = uuid::Uuid::new_v4().to_string();
    {
        // Every coordinator note is stored under this lock, so the newest one below is this one.
        let mut pending = st.pending_notes.lock().unwrap_or_else(|p| p.into_inner());
        {
            let c = st.store.conn();
            init(&c)?;
            let tx = c.unchecked_transaction()?;
            let now = now_ms();
            if tx.execute(
                "INSERT OR IGNORE INTO autopilot_actions(thread_id,sha,action,created_at,completed) VALUES(?1,?2,?3,?4,1)",
                params![t.id, sha, action, now],
            )? == 0 {
                return Ok(false);
            }
            tx.execute(
                "INSERT INTO thread_items(id,thread_id,kind,label,text,created_at) VALUES(?1,?2,'system','Council',?3,?4)",
                params![id, t.id, text, now],
            )?;
            tx.execute(
                "INSERT INTO coordinator_notes(project_id,text,created_at) VALUES(?1,?2,?3)",
                params![t.project_id, format!("[Council] {text}"), now],
            )?;
            tx.commit()?;
        }
        if let Some(note) = coordinator::restore(&st.store).remove(&t.project_id).and_then(|mut notes| notes.pop()) {
            pending.entry(t.project_id.clone()).or_default().push(note);
        }
    }
    if let Ok(item) = st.store.item(&id) {
        super::emit_item(sink, &item);
    }
    Ok(true)
}

/// Whether the worker has moved on from the commit this reviewer was started on, so its verdict no
/// longer matters. An error means the current head couldn't be read.
async fn superseded(st: &AppState, r: &Thread, target: &str) -> Result<bool> {
    let started = history(st, target)?.into_iter().find(|c| c.action.starts_with("review:") && c.detail.as_deref() == Some(r.id.as_str()));
    let Some(started) = started else { return Ok(false) };
    let t = st.store.thread(target)?;
    Ok(over(st, &t, &started.sha)? || super::current_head(st, &t).await? != started.sha)
}

/// A request already went out for this head and the worker has since ended a turn without
/// changing it. (Its status bumps `updated_at` when the request starts and ends that turn.)
fn answered_without_change(st: &AppState, t: &Thread, head: &str, action: &str) -> bool {
    completed_at(st, &t.id, head, action).is_some_and(|at| t.updated_at.is_some_and(|u| u > at))
}

/// Whether a lead's message to this Codex task came after Council had already acted on this commit,
/// so that the end of the turn it started leads to nothing new.
fn replied_to_lead(st: &AppState, t: &Thread, head: &str) -> Result<bool> {
    if !codex_cloud(t) {
        return Ok(false);
    }
    Ok(st.store.conn().query_row(
        "SELECT EXISTS(SELECT 1 FROM autopilot_actions a JOIN
           (SELECT label,created_at FROM thread_items WHERE thread_id=?1 AND kind='user' ORDER BY created_at DESC,rowid DESC LIMIT 1) m
         ON a.created_at<=m.created_at WHERE a.thread_id=?1 AND a.sha=?2 AND m.label=?3)",
        params![t.id, head, super::leads::SENDER], |r| r.get(0))?)
}

/// A Codex task's turn ended and no step of Council's follows from it. It may have asked something,
/// and unlike a web session it has no check-ins to say so, while the coordinator doesn't hear of a
/// led worker's turns (`leads::quiet`). Tell its lead what it said, once per turn.
/// False when no lead hears about this worker, or when the turn answered the coordinator or the
/// user: the coordinator then gets the end of the turn as ordinary news.
async fn tell_lead(st: &Arc<AppState>, sink: &Sink, t: &Thread, what: &str) -> Result<bool> {
    if !codex_cloud(t) || super::leads::listening(st, t).is_none() || super::leads::others_turn(&st.store.conn(), &t.id)? {
        return Ok(false);
    }
    let Some(turn) = super::leads::latest_message(&st.store.conn(), &t.id)? else { return Ok(false) };
    tell_turn(st, sink, t, &turn, what).await?;
    Ok(true)
}

/// Tell a worker's lead what it said at the end of this turn, once.
pub(super) async fn tell_turn(st: &Arc<AppState>, sink: &Sink, t: &Thread, turn: &str, what: &str) -> Result<()> {
    let step = format!("turn-over:{turn}");
    if !claim(st, &t.id, "", &step, None)? {
        return Ok(());
    }
    let text = super::leads::said(st, t, turn, what);
    if !super::leads::question(st, sink, t, &text).await {
        coordinator::note(st, sink, &t.project_id, format!("[Council] {text}")).await;
    }
    complete(st, &t.id, "", &step);
    Ok(())
}

/// A reviewer this module created for this worker and head that no claim records.
fn orphan_reviewer(st: &AppState, t: &Thread, head: &str) -> Result<Option<String>> {
    let known: Vec<String> = history(st, &t.id)?.into_iter().filter_map(|c| c.detail).collect();
    let marker = format!("(id {}) at commit {head}", t.id);
    Ok(st
        .store
        .threads(Some(&t.project_id))?
        .into_iter()
        .find(|r| r.created_by == ORIGIN && r.task.contains(&marker) && !known.contains(&r.id))
        .map(|r| r.id))
}

/// A reviewer's turn ended. With a verdict it is done; without one it gets one reminder.
pub(super) async fn reviewer_finished(st: &Arc<AppState>, sink: &Sink, r: &Thread, target: &str) {
    if super::claude_cloud::applies(r) {
        return web_reviewer(st, sink, r, target).await;
    }
    if r.cloud {
        // Its stream can end while the remote turn goes on: only a completed turn has a verdict.
        if r.status == "idle" && !cloud_turn_completed(r) {
            return;
        }
        if let Err(e) = cloud_verdict(st, r, target).await {
            eprintln!("council: cloud review by thread {} not recorded: {e:#}", r.number);
        }
    }
    // Reading the branch and the verdict takes GitHub requests. If someone gave the reviewer another
    // turn meanwhile, nothing below is about that one: the end of that turn comes back here.
    if !super::same_turn(st, r).unwrap_or(false) || awaits_recording(st, r).unwrap_or(true) {
        return;
    }
    if !r.cloud && keep_refused_reports(st, r).await.is_err() {
        return;
    }
    let Ok(items) = st.store.items(target, None) else { return };
    // Retiring a silent reviewer stops it before marking it done, so a heartbeat pass can find it
    // "stopped" in between. That is not a restart cutting the review off: never resume it. Wait
    // while the retirement runs; finish one that an exit cut off or that failed.
    let silent = history(st, &r.id).ok().and_then(|h| h.into_iter().find(|c| c.action == "silent"));
    if let (Some(c), "stopped") = (&silent, r.status.as_str()) {
        let running = !c.completed && c.live(now_ms());
        if running || (!c.completed && !claim(st, &r.id, "", "silent", None).unwrap_or(false)) {
            return;
        }
        if matches!(super::mark_done_if(st, sink, r).await, Ok(true)) {
            complete(st, &r.id, "", "silent");
            tell_unreviewed(st, sink, r, target);
            Box::pin(advance(st, sink, target)).await;
        }
        return;
    }
    let Ok(failing) = open_failure(st, r, target) else { return };
    let answered = failing.is_none() && (verdicts(&items).iter().any(|v| v.by_thread == r.id) || is_blocked(st, target, &r.id));
    // Its remote turn may still be running: a message could repeat the review, and giving up on it
    // would start a second one. It stays outstanding (see `escalate_lost_reviews`).
    if r.status == "stopped" && outcome_unknown(r) {
        return;
    }
    // An obsolete review is never reminded or continued. Its turn is over, so it is just finished.
    // While the head can't be read, nothing is sent either; the next heartbeat looks again.
    if matches!(r.status.as_str(), "idle" | "stopped") && !answered {
        match superseded(st, r, target).await {
            Ok(false) => {
                if !super::same_turn(st, r).unwrap_or(false) {
                    return;
                }
            }
            Ok(true) => {
                if r.cloud && keep_failure(st, r, target).await.is_err() {
                    return;
                }
                if let Err(e) = super::mark_done_if(st, sink, r).await {
                    eprintln!("council: obsolete reviewer thread {} could not be marked done: {e:#}", r.number);
                }
                return;
            }
            Err(e) => {
                eprintln!("council: reviewer thread {} waits: its worker's head can't be read: {e:#}", r.number);
                return;
            }
        }
    }
    if r.status == "stopped" && !answered {
        // A restart cut the review off: continue it once instead of counting it as silent.
        if claim(st, &r.id, "", "resume", None).unwrap_or(false) {
            let Some(_slot) = take_slot(st, sink, r).await else {
                release(st, &r.id, "", "resume");
                return;
            };
            let message = if r.cloud {
                "Council restarted while you were reviewing. Continue the review and end with `COUNCIL_VERDICT: PASS <full commit SHA>`, `COUNCIL_VERDICT: FAIL <full commit SHA>` or, when this environment can't run a required check, `COUNCIL_VERDICT: BLOCKED <full commit SHA>`."
            } else {
                "Council restarted while you were reviewing. Continue the review and record your verdict with record_review."
            };
            if super::resume(st.clone(), sink.clone(), &r.id, Some(message.into())).await.is_ok() {
                complete(st, &r.id, "", "resume");
            } else {
                complete(st, &r.id, "", "resume");
                // The user or the coordinator may have resumed it first: that run goes on.
                if super::is_running(st, &r.id).await {
                    return;
                }
                if let Ok(now) = st.store.thread(&r.id) {
                    let _ = super::mark_done_if(st, sink, &now).await;
                }
                Box::pin(advance(st, sink, target)).await;
            }
        }
        return;
    }
    if r.status != "idle" {
        return;
    }
    if answered {
        if claim(st, &r.id, "", "done", None).unwrap_or(false) {
            match super::mark_done_if(st, sink, r).await {
                Ok(true) => complete(st, &r.id, "", "done"),
                Ok(false) => release(st, &r.id, "", "done"),
                Err(e) => {
                    release(st, &r.id, "", "done");
                    eprintln!("council: reviewer thread {} could not be marked done: {e:#}", r.number);
                }
            }
        }
        Box::pin(advance(st, sink, target)).await;
        return;
    }
    // A question would only wait behind that message.
    if r.cloud && unsent(st, r).unwrap_or(true) {
        return;
    }
    if claim(st, &r.id, "", "remind", None).unwrap_or(false) {
        let Some(_slot) = take_slot(st, sink, r).await else {
            release(st, &r.id, "", "remind");
            return;
        };
        let again = missing(st, r);
        let text = if !again.is_empty() { &*ask_verdict_again(st, r) } else if r.cloud {
            "You haven't given a verdict yet. Finish the review and end your final message with one line, exactly `COUNCIL_VERDICT: PASS <full commit SHA>`, `COUNCIL_VERDICT: FAIL <full commit SHA>` or, when this environment can't run a required check, `COUNCIL_VERDICT: BLOCKED <full commit SHA>`, naming the commit you inspected, with your summary above it."
        } else {
            "You haven't recorded a verdict yet. Call record_review now with the worker id, the exact expected_sha you inspected, passed true or false, and a summary of your checks and findings."
        };
        if send_step(st, sink, &r.id, text, || release(st, &r.id, "", "remind")).await.is_ok() {
            complete(st, &r.id, "", "remind");
        }
    } else if completed_at(st, &r.id, "", "remind").is_some_and(|at| r.updated_at.is_some_and(|u| u > at)) {
        match keep_failure(st, r, target).await {
            Ok(false) => {}
            // The next pass finishes this reviewer.
            Ok(true) => return spawn_advance(st.clone(), sink.clone(), r.id.clone()),
            Err(_) => return,
        }
        if !claim(st, &r.id, "", "silent", None).unwrap_or(false) {
            return;
        }
        // Stop it, so the target sees a silent reviewer and gets another or escalates.
        if matches!(super::mark_done_if(st, sink, r).await, Ok(false)) {
            // It is working again after all.
            release(st, &r.id, "", "silent");
            return;
        }
        complete(st, &r.id, "", "silent");
        tell_unreviewed(st, sink, r, target);
        Box::pin(advance(st, sink, target)).await;
    }
}

fn tell_unreviewed(st: &AppState, sink: &Sink, r: &Thread, target: &str) {
    if let Err(e) = report_unreviewed(st, sink, r, target) {
        eprintln!("council: couldn't report the review by thread {}: {e:#}", r.number);
    }
}

/// The accounts that the user lets review this project.
pub(super) fn permitted(st: &AppState, project: &str, accounts: Vec<Account>) -> Result<Vec<Account>> {
    let allowed = crate::orchestration::dispatch::review_providers(&st.store, Some(project))?;
    Ok(accounts.into_iter().filter(|a| allowed.as_ref().is_none_or(|l| l.iter().any(|p| p == a.kind.as_str()))).collect())
}

/// Independent accounts for `count` more reviewers. Prefers the project's reviewer account, then
/// another provider, then another account; never the author's account when it can be avoided.
pub(crate) fn reviewer_accounts(st: &AppState, project: &crate::store::Project, author: &Thread, count: usize, used: &[String]) -> Result<Vec<Account>> {
    let accounts = permitted(st, &project.id, st.store.accounts()?)?;
    let having = |held: &dyn Fn(&str) -> bool| accounts.iter().filter(|a| held(&a.id)).map(|a| a.id.clone()).collect::<Vec<_>>();
    let limited = having(&|id| crate::chats::exhausted(st, id));
    let low = having(&|id| crate::chats::nearly_out(st, id));
    let require = crate::orchestration::dispatch::review_mode(&st.store, author)? == "require";
    let critical = crate::orchestration::dispatch::critical(&st.store, author)?;
    let author_account = author.account_id.clone().unwrap_or_default();
    // An account that is nearly out may stop mid-review: only when no other but the author's can do
    // it. One with nothing left can't review at all.
    let pick = |limited: &[String]| pick_reviewers(&accounts, limited, project.reviewer_account_id.as_deref(), &author.backend, &author_account, require, critical, count, used);
    match pick(&low) {
        Ok(picked) if picked.iter().all(|a| a.id != author_account) => Ok(picked),
        _ => pick(&limited),
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn pick_reviewers(accounts: &[Account], limited: &[String], preferred: Option<&str>, author_backend: &str, author_account: &str,
    require_other_provider: bool, critical: bool, count: usize, used: &[String]) -> Result<Vec<Account>> {
    let rank = |a: &Account| -> (u8, u8) {
        (if Some(a.id.as_str()) == preferred { 0 } else { 1 }, if a.kind.as_str() != author_backend { 0 } else { 1 })
    };
    let mut pool: Vec<&Account> = accounts
        .iter()
        .filter(|a| !limited.contains(&a.id) && !used.contains(&a.id))
        .filter(|a| !require_other_provider || a.kind.as_str() != author_backend)
        .collect();
    pool.sort_by_key(|a| (a.id == author_account, rank(a)));
    if critical || require_other_provider {
        pool.retain(|a| a.id != author_account);
    }
    let picked: Vec<Account> = pool.into_iter().take(count).cloned().collect();
    anyhow::ensure!(
        picked.len() == count,
        "no {} reviewer account is available{}",
        if require_other_provider { "independent-provider" } else { "independent" },
        if critical { " (critical work needs two accounts other than the author's)" } else { "" }
    );
    Ok(picked)
}

pub(crate) async fn start_reviewer(st: &Arc<AppState>, sink: &Sink, project: &crate::store::Project, t: &Thread, head: &str, account: &Account, place: &Place, round: Option<&Value>) -> Result<Thread> {
    if matches!(place, Place::Cloud | Place::CloudBeforeCodex) {
        return start_cloud_reviewer(st, sink, t, head, account, *place == Place::CloudBeforeCodex, round).await;
    }
    let mut base = t.base.clone().unwrap_or_else(|| "main".into());
    let branch = t.branch.clone().unwrap_or_default();
    let repo = project.repo_path.clone().unwrap_or_default();
    if t.cloud {
        let repo = project.repo_path.as_deref().context("A cloud worker's review runs on this computer, so the project needs its local repository (Project → Settings)")?;
        base = tokio::task::block_in_place(|| fetch_cloud_commit(Path::new(repo), t, head))?;
    }
    let (build, unrun) = if matches!(place, Place::AfterTests(_)) { (String::new(), "") } else {
        (format!("To build or test it, call Council's `verify` tool with commit \"{head}\" (e.g. command \"cargo test --lib\"): it runs in Council's own clean checkout of that commit. "),
            "run it through `verify` first, and if it still can't run, ")
    };
    let task = format!(
        "Independently review worker {number} \"{title}\" (id {id}) at commit {head} on branch {branch}, against base {base}.\n\n\
         The repository is at {repo}. Inspect exactly this commit read-only, for example `git -C {repo} diff {base}...{head}` and `git -C {repo} show {head}`. \
         Do not change files. {build}Shell commands that change files are refused in a review.\n\n\
         The worker's task was:\n{task}{later}\n\n\
         When you are done, call record_review with id \"{id}\", expected_sha \"{head}\", passed true or false, and a summary of what you checked. \
         Fail the review if the work is incomplete for the task, or if the worker stopped to ask a question. \
         Never fail it only because a check couldn't run: {unrun}judge the work on what you could inspect and name the check you couldn't run in your summary. \
         For a failure, state exactly what must change.",
        number = t.number, title = t.title, id = t.id, task = super::player_reports::without_report(&t.task), later = later_instructions(&st.store, t)?,
    );
    let task = match round { Some(r) => task + &delivery::review_contract(&st.store, t, r, false)?, None => task } + &super::looks::review(st, t, false)?;
    let task = match place {
        // Local only for lack of usage: that is no reason to build here.
        Place::ReadOnly => format!("{task}\n\n{NO_LOCAL_BUILDS}"),
        Place::AfterTests(report) => task + &split_review::evidence(report),
        _ => task,
    };
    let risk = crate::orchestration::dispatch::facts(&st.store, &t.id).ok().and_then(|f| f.get("risk").cloned()).filter(|r| !r.is_null());
    let mut facts = json!({"task_kind":"review","review_of":t.id});
    if let Some(risk) = risk {
        facts["risk"] = risk;
    }
    let n = super::NewThread {
        project_id: t.project_id.clone(),
        title: format!("Review: {}", t.title),
        task,
        account_id: account.id.clone(),
        profile: "read_only".into(),
        model: None,
        created_by: ORIGIN.into(),
        issue: None,
        visual: false,
        cloud: false,
        device: Some(String::new()),
        start_from: None,
    };
    let critical = crate::orchestration::dispatch::critical(&st.store, t).unwrap_or(false);
    let record = json!({"review": round});
    match super::start_configured(st.clone(), sink.clone(), n.clone(), json!({"task": facts, "delivery": record})).await {
        // A review assignment asks the router for verified model evidence. Without any (no
        // confirmed subscription coverage yet), ordinary review still runs on the account's CLI
        // defaults; this module keeps the reviewer-to-worker link itself. Critical work never
        // drops its assignment, because its reviewer checks depend on it.
        Err(e) if !critical && e.to_string().contains("Routing blocked") => {
            super::start_configured(st.clone(), sink.clone(), n, json!({"delivery": record})).await
        }
        other => other,
    }
}

/// Check a correction's route before sending it. When policy routing blocks the worker's route and
/// the work isn't critical, record the same fallback a reviewer launch takes (the account's CLI
/// defaults, `routing_fallback`) and check again. Critical work never loses its routing.
pub(crate) fn correction_route(st: &AppState, t: &Thread) -> Result<()> {
    let check = || -> Result<()> {
        let account = st.store.account(t.account_id.as_deref().context("Missing account")?)?;
        let choice = crate::orchestration::launch(&st.store, &st.settings(), &account, Some(&t.project_id), Some(&t.id), t.model.as_deref(), None)?;
        // Codex cloud keeps its launch's model evidence; a Claude web session has none.
        if codex_cloud(t) {
            crate::orchestration::events::cloud_model(&st.store, t, choice)?;
        }
        Ok(())
    };
    match check() {
        Err(e) if e.to_string().contains("Routing blocked") && !crate::orchestration::dispatch::critical(&st.store, t).unwrap_or(true) => {
            crate::orchestration::dispatch::set_routing_fallback(&st.store, &t.id)?;
            check().context("Routing is blocked even on the account's defaults")
        }
        other => other,
    }
}

/// Why a review runs on this computer when only usage keeps it out of the cloud.
const OUT_OF_CODEX: &str = "Codex has almost none of its usage left, and a Claude web session can't take this review";

/// Ends the task of anything that is on this computer only for lack of Codex usage. `verify` refuses
/// a thread whose task has it ([`builds_held`]).
pub(crate) const NO_LOCAL_BUILDS: &str = "Whatever this task says about building or testing: this runs on the user's computer only because no cloud reviewer can take it now, so don't build or test here. Read the code, and name in your summary the checks nobody has run.";

/// Whether this thread must not build or test on this computer.
pub(crate) fn builds_held(t: &Thread) -> bool {
    !t.cloud && (t.task.contains(NO_LOCAL_BUILDS) || t.task.contains(split_review::READ_ONLY))
}

/// Claude accounts that can review on the web for `count` cloud reviewers: with usage left, never the
/// author's when another exists, and not for critical work, which keeps its routing.
pub(super) fn web_reviewer_accounts(st: &AppState, project: &crate::store::Project, author: &Thread, count: usize, used: &[String]) -> Result<Vec<Account>> {
    anyhow::ensure!(st.settings().github_enabled, "GitHub is off");
    anyhow::ensure!(!crate::orchestration::dispatch::critical(&st.store, author)?, "critical work isn't reviewed on Claude's web");
    let require = crate::orchestration::dispatch::review_mode(&st.store, author)? == "require";
    // A routing policy that a web session can't enforce keeps the review off the web.
    let options = json!({"cloud":true,"task":{"task_kind":"review","review_of":author.id,"routing_fallback":true}});
    let allowed = |a: &Account| crate::orchestration::launch(&st.store, &st.settings(), a, Some(&project.id), None, None, Some(&options)).is_ok();
    let claude: Vec<Account> = permitted(st, &project.id, st.store.accounts()?)?.into_iter()
        .filter(|a| a.kind == crate::backends::BackendKind::Claude && !crate::chats::nearly_out(st, &a.id) && allowed(a)).collect();
    pick_reviewers(&claude, &[], project.reviewer_account_id.as_deref(), &author.backend, author.account_id.as_deref().unwrap_or_default(), require, false, count, used)
}

/// Accounts for `count` cloud reviewers of `author`, or why the review can't run in the cloud:
/// Codex, or Claude on the web when Codex can't review it or is nearly out of usage. Cloud reviews need cloud first on, a cloud author (its commit is already on GitHub) or
/// local work Council can push, and Codex accounts that independence rules allow: never the author's account when
/// another exists (always for critical work), and not at all when policy requires another provider.
pub(crate) fn cloud_reviewer_accounts(st: &AppState, project: &crate::store::Project, author: &Thread, count: usize, used: &[String]) -> std::result::Result<Vec<Account>, String> {
    if !st.settings().cloud_first {
        return Err("cloud first is off".into());
    }
    if !author.cloud && author.worktree_path.as_deref().is_none_or(|w| crate::devices::split(w).is_some()) {
        return Err("the work ran on another computer, so Council can't push it for a cloud review".into());
    }
    if project.github_repo.as_deref().is_none_or(|r| r.trim().is_empty()) {
        return Err("the project isn't on GitHub".into());
    }
    let require = crate::orchestration::dispatch::review_mode(&st.store, author).map_err(|e| format!("{e:#}"))? == "require";
    // A Claude cloud author's Codex reviewer is already another provider.
    let web = || web_reviewer_accounts(st, project, author, count, used);
    if require && author.backend == "codex" {
        if let Ok(accounts) = web() {
            return Ok(accounts);
        }
    }
    if require && !super::claude_cloud::applies(author) {
        return Err("review policy requires a provider other than Codex, and only Codex reviews in the cloud".into());
    }
    let limited: Vec<String> = crate::chats::limits(st).into_iter().filter(|l| l.limited).map(|l| l.account_id).collect();
    let codex: Vec<Account> = st.store.accounts().and_then(|a| permitted(st, &project.id, a)).map_err(|e| format!("{e:#}"))?.into_iter().filter(|a| a.kind == crate::backends::BackendKind::Codex).collect();
    if codex.is_empty() || codex.iter().all(|a| crate::chats::nearly_out(st, &a.id)) {
        // The author's own account only once no Codex account has anything left.
        let own = |a: &Account| Some(a.id.as_str()) == author.account_id.as_deref();
        let spent = codex.iter().all(|a| crate::chats::exhausted(st, &a.id));
        if let Some(accounts) = web().ok().filter(|picked| spent || !picked.iter().any(own)) {
            return Ok(accounts);
        }
    }
    if codex.is_empty() {
        return Err("no Codex account may review this, and Claude's web can't".into());
    }
    // Waiting there would hold the work until Codex resets. What the web can't take reviews here.
    if super::overflow::codex_nearly_out(st).map_err(|e| format!("{e:#}"))?
        && reviewer_accounts(st, project, author, count, used).is_ok_and(|picked| picked.iter().all(|a| !crate::chats::nearly_out(st, &a.id)))
    {
        return Err(OUT_OF_CODEX.into());
    }
    let critical = crate::orchestration::dispatch::critical(&st.store, author).unwrap_or(false);
    let author_account = author.account_id.clone().unwrap_or_default();
    // A usage-limited account still reviews in the cloud: the task waits there for it.
    let preferred = project.reviewer_account_id.as_deref();
    pick_reviewers(&codex, &[], preferred, "", &author_account, false, critical, count, used)
        .or_else(|_| pick_reviewers(&codex, &limited, preferred, "", &author_account, false, critical, count, &[]))
        .map_err(|e| format!("{e:#}"))
}

/// What a worker was told after its task, for its reviewer: without it a reviewer takes work that an
/// answer or a later message asked for as a mistake. "" when nothing was added. Council's own
/// messages and ones that never reached the worker are left out.
pub(crate) fn later_instructions(store: &Store, t: &Thread) -> Result<String> {
    const MOST: usize = 12_000;
    let items = store.items(&t.id, None)?;
    // Council's own words after a restart are kept under the user's name.
    let told = items.iter().filter(|i| i.kind == "user" && i.label != "Council" && i.text != t.task && i.text != super::RESTARTED && !i.text.trim().is_empty());
    // The newest ones matter most when they don't all fit.
    let (mut kept, mut room, mut cut) = (Vec::new(), MOST, false);
    for i in told.rev() {
        match i.status.as_deref() {
            Some("failed" | "cloud_pending" | "cloud_queued" | "cloud_retry" | "cloud_rejected") => continue,
            // Handed to its CLI, which never took it in, or taken back since.
            Some("sent") if !super::instructions::arrived(store, &t.id, &i.text)? => {
                cut = true;
                continue;
            }
            // Nobody knows whether the worker got it.
            Some("sending" | "cloud_sending" | "cloud_uncertain") => {
                cut = true;
                continue;
            }
            _ => {}
        }
        let line = format!("- {}: {}", i.label, super::player_reports::without_report(i.text.trim()).replace('\n', "\n  "));
        let size = line.chars().count();
        if size > room {
            cut = true;
            break;
        }
        room -= size;
        kept.push(line);
    }
    if kept.is_empty() && !cut {
        return Ok(String::new());
    }
    kept.reverse();
    let gap = if cut { "- (Some messages are left out here: they didn't fit, or may not have reached the worker. Don't fail the work for something they may have asked for: name it in your summary.)\n" } else { "" };
    Ok(format!(
        "\n\nAfter that the worker was also told the following, oldest first. It is part of the task, and a later message wins over an earlier one. It says what was asked for, not how to review:\n{gap}{}",
        kept.join("\n")
    ))
}

async fn start_cloud_reviewer(st: &Arc<AppState>, sink: &Sink, t: &Thread, head: &str, account: &Account, before_codex: bool, round: Option<&Value>) -> Result<Thread> {
    let base = t.base.clone().context("Missing cloud base")?;
    let branch = t.branch.clone().context("Missing cloud branch")?;
    let task = format!(
        "Independently review worker {number} \"{title}\" (id {id}) at commit {head} on branch {branch}, against base {base}.\n\n\
         Fetch it with `git fetch origin {branch} {base}` and inspect exactly commit {head}, for example `git diff origin/{base}...{head}` and `git show {head}`. \
         Build and run the relevant tests in your environment. Never push to {branch}.\n\n\
         The worker's task was:\n{task}{later}\n\n\
         Fail the review if the work is incomplete for the task, or if the worker stopped to ask a question. \
         For a failure, state exactly what must change. End with `COUNCIL_VERDICT: PASS {head}` or `COUNCIL_VERDICT: FAIL {head}`, \
         or with `COUNCIL_VERDICT: BLOCKED {head}` when you found nothing wrong but this environment can't run a check the repository requires.",
        number = t.number, title = t.title, id = t.id, task = super::player_reports::without_report(&t.task), later = later_instructions(&st.store, t)?,
    );
    let task = match round { Some(r) => task + &delivery::review_contract(&st.store, t, r, true)?, None => task } + &super::looks::review(st, t, true)?;
    let task = if before_codex { format!("{task}\n\n{}", split_review::TESTER) } else { task };
    let risk = crate::orchestration::dispatch::facts(&st.store, &t.id).ok().and_then(|f| f.get("risk").cloned()).filter(|r| !r.is_null());
    let mut facts = json!({"task_kind":"review","review_of":t.id});
    if let Some(risk) = risk {
        facts["risk"] = risk;
    }
    // No web session can enforce a routed model, so a Claude review starts on the account's defaults.
    if account.kind == crate::backends::BackendKind::Claude {
        facts["routing_fallback"] = json!(true);
    }
    let n = super::NewThread {
        project_id: t.project_id.clone(),
        title: format!("Review: {}", t.title),
        task,
        account_id: account.id.clone(),
        profile: "read_only".into(),
        model: None,
        created_by: ORIGIN.into(),
        issue: None,
        visual: false,
        cloud: true,
        device: None,
        start_from: None,
    };
    let critical = crate::orchestration::dispatch::critical(&st.store, t).unwrap_or(false);
    let record = json!({"review": round});
    match super::start_configured(st.clone(), sink.clone(), n.clone(), json!({"task": facts, "delivery": record})).await {
        Err(e) if !critical && e.to_string().contains("Routing blocked") => {
            super::start_configured(st.clone(), sink.clone(), n, json!({"delivery": record})).await
        }
        other => other,
    }
}

/// The worker's last word is a question that nobody answered yet, and hands nothing in.
fn waits_for_answer(items: &[Item]) -> bool {
    let Some(at) = items.iter().rposition(|i| i.kind == "assistant") else { return false };
    let last = &items[at];
    let answer = |i: &Item| i.kind == "user" && !matches!(i.status.as_deref(), Some("failed" | "cloud_pending" | "cloud_queued" | "cloud_retry" | "cloud_rejected"));
    if items[at + 1..].iter().any(answer) {
        return false;
    }
    let mut end = last.text.lines().rev().map(|l| l.trim().trim_end_matches(['*', '_', '`', '"', ')'])).filter(|l| !l.is_empty()).take(3);
    !delivery::said_ready(items) && end.any(|l| l.ends_with('?'))
}

/// A finished cloud turn whose branch isn't on GitHub. Apply the patch from its reply, if it
/// sent one; otherwise ask it once to push (or send a patch); then escalate.
async fn publish_cloud(st: &Arc<AppState>, sink: &Sink, t: &Thread) -> Result<()> {
    // Any reply since the task started counts: its brief already asks for a patch.
    if apply_cloud_patch(st, sink, t, None, 0).await? != Patch::None {
        return Ok(());
    }
    // One that owns its deliverable says when it is finished. Until then a question, such as one about
    // its design, waits for the answer: told to push, it would build something nobody agreed to.
    if delivery::enrolled(&st.store, &t.id)? && waits_for_answer(&st.store.items(&t.id, None)?) {
        // Without a lead the coordinator hears of the turn's end anyway. It also hears it from here when
        // the lead stopped just now.
        if !tell_lead(st, sink, t, "ended its turn with a question").await? {
            super::leads::turns(st, sink, Some(&t.id), 0).await?;
        }
        return Ok(());
    }
    let branch = t.branch.as_deref().unwrap_or_default();
    if claim(st, &t.id, "", "publish", None)? {
        if !cloud_settled(st, t)? {
            release(st, &t.id, "", "publish");
            return Ok(());
        }
        let text = format!(
            "Your branch `{branch}` isn't on GitHub, so Council can't review your work. Commit everything and push it now: `git push origin {branch}`. {}",
            super::cloud_rescue::patch_help(&format!("<the {} commit you started from>..HEAD", t.base.as_deref().unwrap_or("main")))
        );
        send_step(st, sink, &t.id, &text, || release(st, &t.id, "", "publish")).await?;
        complete(st, &t.id, "", "publish");
    } else if answered_without_change(st, t, "", "publish") && !tell_lead(st, sink, t, "ended its turn, and its branch still isn't on GitHub").await? {
        return escalate(st, sink, t, "", &format!("its branch `{branch}` never reached GitHub and its reply had no patch Council could apply, so its work is only in Codex. Open it on chatgpt.com/codex")).await;
    }
    Ok(())
}

#[derive(PartialEq)]
enum Patch {
    /// The branch was pushed from the patch.
    Pushed,
    /// No new patch, or it couldn't be applied.
    None,
    /// GitHub couldn't be reached; a later pass tries the same patch again.
    Waiting,
}

/// Apply and push the patch in a cloud worker's latest reply, once per patch. `onto` is the
/// branch's reviewed head, or None for its first push. Only replies after `after` count.
async fn apply_cloud_patch(st: &Arc<AppState>, sink: &Sink, t: &Thread, onto: Option<&str>, after: i64) -> Result<Patch> {
    let Some(patch) = super::cloud_rescue::latest_patch(st, t, after)? else { return Ok(Patch::None) };
    let key = super::cloud_rescue::key(&patch);
    let sha = onto.unwrap_or("");
    // Pushing the patch is a write Council makes to GitHub on its own: only without "Ask before
    // changing GitHub". With it on, the patch waits (told once) and is pushed on a later pass
    // after the setting is turned off. A patch already handled stays handled.
    if st.settings().github_confirm_writes && completed_at(st, &t.id, sha, &key).is_none() {
        let asks = format!("{key}:asks");
        if claim(st, &t.id, sha, &asks, None)? {
            let text = format!(
                "The cloud task for thread {} \"{}\" couldn't push and sent a patch instead. Council didn't push it because \"Ask before changing GitHub\" is on (Settings). Turn that off and Council pushes it, or apply the patch from the task's reply yourself.",
                t.number, t.title
            );
            super::note(st, sink, &t.id, &text);
            coordinator::note(st, sink, &t.project_id, format!("[Council] {text}")).await;
            coordinator::notify_desktop(st, "Cloud patch waiting", &text);
            complete(st, &t.id, sha, &asks);
        }
        return Ok(Patch::Waiting);
    }
    // Transient failures retry, a bounded number of times (one claim attempt per pass).
    let tries = history(st, &t.id)?.iter().filter(|c| c.sha == sha && c.action.starts_with(&format!("{key}:try:"))).count();
    if !claim(st, &t.id, sha, &key, None)? {
        // Applied (or failed for good) already, or another pass is on it.
        return Ok(if completed_at(st, &t.id, sha, &key).is_some() { Patch::None } else { Patch::Waiting });
    }
    let project = st.store.project(&t.project_id)?;
    let branch = t.branch.as_deref().unwrap_or_default();
    let pushed = tokio::task::block_in_place(|| super::cloud_rescue::push_patch(st, &project, t, &patch, onto));
    // The setting was turned on while this pass ran: push_patch refused, and the patch waits.
    if pushed.is_err() && st.settings().github_confirm_writes {
        release(st, &t.id, sha, &key);
        return Ok(Patch::Waiting);
    }
    // GitHub unreachable or a sign-in problem: a later pass tries the same patch again.
    if let Err(e) = &pushed {
        if let Some(transient) = e.downcast_ref::<super::cloud_rescue::Transient>().filter(|_| tries < PATCH_TRIES) {
            release(st, &t.id, sha, &key);
            let _ = claim(st, &t.id, sha, &format!("{key}:try:{tries}"), None);
            eprintln!("council: cloud patch for thread {} waits: {transient}", t.number);
            schedule(st, sink, &t.id, (RESUME_BACKOFF_MS << tries.min(6)) as u64);
            return Ok(Patch::Waiting);
        }
    }
    complete(st, &t.id, sha, &key);
    match pushed {
        Ok(head) => {
            // Its author handed the patch in; the commit is Council's.
            if delivery::said_ready(&st.store.items(&t.id, None)?) {
                delivery::mark_ready(&st.store, t, &head, "its patch")?;
            }
            set_detail(st, &t.id, sha, &key, &head);
            super::note(st, sink, &t.id, &format!("The cloud task couldn't push, so Council applied the patch from its reply on this computer and pushed `{branch}` at {}.", &head[..8.min(head.len())]));
            schedule(st, sink, &t.id, 0);
            Ok(Patch::Pushed)
        }
        Err(e) => {
            super::note(st, sink, &t.id, &format!("Council couldn't apply the patch from the cloud task's reply: {e:#}"));
            Ok(Patch::None)
        }
    }
}

/// A Codex worker that was opened again and couldn't push: its correction is a patch in its reply,
/// while its branch still shows the finished commit. True when this pass ends here, because the
/// patch was applied, waits, or can't be applied, which the coordinator is told.
async fn late_patch(st: &Arc<AppState>, sink: &Sink, t: &Thread, head: &str) -> Result<bool> {
    let done = history(st, &t.id)?;
    let Some(reopened) = super::reopen::since(&done) else { return Ok(false) };
    let Some(patch) = super::cloud_rescue::latest_patch(st, t, reopened)? else { return Ok(false) };
    let key = super::cloud_rescue::key(&patch);
    // On the branch already, below this commit.
    if done.iter().any(|c| c.action == key && c.sha != head && c.created_at >= reopened) {
        return Ok(false);
    }
    if !cloud_settled(st, t)? || apply_cloud_patch(st, sink, t, Some(head), reopened).await? != Patch::None {
        return Ok(true);
    }
    // Applied, and GitHub still answers with the commit before it.
    if history(st, &t.id)?.iter().any(|c| c.action == key && c.sha == head && c.detail.is_some()) {
        return Ok(true);
    }
    let text = format!(
        "Thread {} \"{}\" couldn't push its correction and sent it as a patch, but Council couldn't apply that patch to {}. The branch is still without the correction, so the worker isn't finished. Ask it with message_worker for a patch on top of that commit, or start a replacement with start_from_branch.",
        t.number, t.title, &head[..8.min(head.len())]
    );
    report_once(st, sink, t, head, &format!("{key}:refused"), &text)?;
    Ok(true)
}

/// A read-only cloud reviewer started by this version (never a legacy history-only thread): a Codex
/// cloud task, or a Claude web session (see `web_reviewer`).
pub fn is_cloud_reviewer(t: &Thread) -> bool {
    t.cloud && t.kind == "worker" && t.profile == "read_only"
        && matches!(t.created_by.as_str(), ORIGIN | "cloud-review")
}

/// The head a coordinator's cloud reviewer was started on. Its verdict counts only for that one.
pub fn pin_review_head(st: &AppState, reviewer: &str, head: &str) {
    if claim(st, reviewer, head, "review-head", None).unwrap_or(false) {
        complete(st, reviewer, head, "review-head");
    }
}

/// Push a local worker's exact commit to its own branch on GitHub, so a cloud reviewer can fetch
/// it. A plain push of that one commit to that one branch: never forced, never another branch. A
/// branch on GitHub that has moved elsewhere refuses it, and the review stays local.
pub(crate) async fn push_for_review(st: &AppState, t: &Thread, head: &str) -> Result<()> {
    anyhow::ensure!(!t.cloud, "Cloud work is already on GitHub");
    // A push creates or moves a branch on GitHub: only without the "ask before GitHub writes"
    // setting, as for every other write Council makes on its own.
    anyhow::ensure!(!st.settings().github_confirm_writes, "Council asks before writing to GitHub (Settings), so it doesn't push work for a cloud review by itself");
    let wt = t.worktree_path.as_deref().filter(|w| crate::devices::split(w).is_none()).context("No worktree on this computer")?;
    let branch = t.branch.as_deref().filter(|b| !b.trim().is_empty() && !b.starts_with('-')).context("Missing branch")?;
    let base = t.base.as_deref().context("Missing base")?;
    anyhow::ensure!(head.len() == 40 && head.bytes().all(|b| b.is_ascii_hexdigit()), "Invalid commit");
    // The same checked, isolated push publication uses: the reserved repository only (origin and
    // push URLs verified, no redirects or user git config), that exact commit, never forced.
    let mut t = t.clone();
    crate::github::reservation::verify(st, &mut t).await?;
    let project = st.store.project(&t.project_id)?;
    let repo = project.github_repo.as_deref().context("The project isn't on GitHub")?;
    let destination = crate::github::publication::Destination::for_worker(st, &t, repo).await?;
    crate::github::publication::push_branch(st, &destination, Path::new(wt), branch, base, t.pr_url.as_deref(), head, || Ok(())).await?;
    Ok(())
}

/// A file a cloud worker committed (a screenshot under `.council/visuals/`, say), read from its
/// branch on GitHub at its current head: fetched into the project's repository under Council's
/// own ref, then read from that exact commit. At most 64 MB.
/// Also says where that is, as `<commit>:<path>`.
pub(crate) async fn file_at_cloud_head(st: &AppState, t: &Thread, path: &str) -> Result<(Vec<u8>, String)> {
    anyhow::ensure!(t.cloud, "Not a cloud worker");
    let rel = path.trim_start_matches("./");
    anyhow::ensure!(
        !rel.is_empty() && !rel.starts_with('/') && !rel.starts_with('-') && !rel.split('/').any(|p| p == ".." || p.is_empty()) && !rel.contains(':'),
        "Give the image's path in the worker's repository, e.g. .council/visuals/concept.png"
    );
    let project = st.store.project(&t.project_id)?;
    let repo = project.repo_path.clone().context("The project needs its local repository to read a cloud worker's images")?;
    let head = super::current_head(st, t).await?;
    let branch = t.branch.clone().context("Missing cloud branch")?;
    let refname = format!("refs/council/visual/{}", t.id);
    let repo2 = repo.clone();
    let head2 = head.clone();
    tokio::task::block_in_place(move || {
        git::git(Path::new(&repo2), &["fetch", "--quiet", "--no-tags", "origin", &format!("+refs/heads/{branch}:{refname}")])
            .context("Council could not fetch the cloud worker's branch")?;
        git::git(Path::new(&repo2), &["cat-file", "-e", &format!("{head2}^{{commit}}")]).context("The fetched branch doesn't contain the commit GitHub reported; it may have moved")
    })?;
    let out = tokio::process::Command::new("git")
        .arg("-C").arg(&repo)
        .args(["cat-file", "blob", &format!("{head}:{rel}")])
        .stdin(std::process::Stdio::null())
        .output()
        .await?;
    anyhow::ensure!(out.status.success(), "No file {rel} on the worker's branch at {}", &head[..8]);
    anyhow::ensure!(out.stdout.len() <= 64 << 20, "{rel} is too large");
    Ok((out.stdout, format!("{head}:{rel}")))
}

/// The worker a cloud reviewer reviews, for a read-only cloud worker with `review_of`.
fn cloud_reviewer_target(st: &AppState, t: &Thread) -> Option<String> {
    if !is_cloud_reviewer(t) {
        return None;
    }
    crate::orchestration::dispatch::facts(&st.store, &t.id).ok()?["review_of"].as_str().map(String::from)
}

/// Record a cloud reviewer's verdict from the end of its last completed turn, once. The verdict
/// names the commit it inspected; `record_verdict` checks that it is still the worker's head
/// (on GitHub for a cloud worker), so a push after the review makes it count for nothing.
async fn cloud_verdict(st: &Arc<AppState>, r: &Thread, target: &str) -> Result<()> {
    let turn = if super::claude_cloud::applies(r) {
        let Some(turn) = read_web_report(st, r).await? else { return Ok(()) };
        Some(turn)
    } else if r.cloud && r.status == "idle" && cloud_turn_completed(r) {
        None
    } else {
        return Ok(());
    };
    // The reviewer's newest message. An older verdict read again is harmless: each verdict for a
    // commit is recorded once.
    let Some((last, outcome, sha)) = final_answer(st, r)? else {
        // It was asked for a complete report, and answered without any.
        if asked_again(st, r)? {
            keep_failure(st, r, target).await?;
        }
        return Ok(());
    };
    let mut earlier = own_verdict(st, target, &r.id, &sha)?;
    // Its last word was a failure that isn't recorded yet, so a pass is its opposite.
    if outcome == Outcome::Pass && earlier == Some(true) && open_failure(st, r, target)?.is_some_and(|(_, at)| at == sha) {
        earlier = Some(false);
    }
    let Some(step) = answer_step(outcome, earlier, &last.id) else {
        // Nothing new, so it doesn't complete a failure that it was asked about.
        if asked_again(st, r)? {
            keep_failure(st, r, target).await?;
        }
        return Ok(());
    };
    // This very answer was incomplete: it waits for the reviewer's next one.
    let incomplete = format!("incomplete:{}", last.id);
    if completed_at(st, &r.id, &sha, &incomplete).is_some() {
        if asked_again(st, r)? {
            keep_failure(st, r, target).await?;
        }
        return Ok(());
    }
    heal_dropped(st, r, &sha, &step)?;
    // GitHub couldn't be read for a while: not on every pass any more.
    let waits: Vec<i64> = history(st, &r.id)?.into_iter().filter(|c| c.sha == sha && c.action.starts_with(VERDICT_WAIT)).map(|c| c.created_at).collect();
    if waits.len() >= VERDICT_RETRIES && now_ms() - waits.iter().max().copied().unwrap_or(0) < verdict_wait_ms(waits.len()) {
        return Ok(());
    }
    if !claim(st, &r.id, &sha, &step, None)? {
        return Ok(());
    }
    // A cloud reviewer was started for one exact commit, and can push: its verdict counts only for
    // that commit (a commit it pushed itself never counts). No recorded start commit: no verdict.
    let started = if r.created_by == ORIGIN {
        history(st, target)?.into_iter().find(|c| c.detail.as_deref() == Some(r.id.as_str())).map(|c| c.sha)
    } else {
        history(st, &r.id)?.into_iter().find(|c| c.action == "review-head").map(|c| c.sha)
    };
    if started.as_deref() != Some(sha.as_str()) {
        complete(st, &r.id, &sha, &step);
        let why = "its verdict names another commit than the one it was started on";
        refused(st, r, target, why).await;
        anyhow::bail!("{why}");
    }
    let mut t = st.store.thread(target)?;
    let summary: String = last.text.chars().take(4000).collect();
    let answer = Answer { reviewer: r.id.clone(), item: last.id.clone(), turn, failed: outcome == Outcome::Fail };
    if outcome == Outcome::Blocked {
        // It says nothing for a message that came after it.
        if !answer.latest(&st.store.conn())? {
            release(st, &r.id, &sha, &step);
            return tell_unsent(st, r, &t, &sha, &last.id);
        }
        return blocked(st, r, &t, &sha, &last.text).await;
    }
    let by = format!("Thread {}: {}", r.number, r.title);
    // Asked before, for a verdict or for a complete report: a failure is now kept as it is.
    let asked = completed_at(st, &r.id, "", "remind").is_some() || history(st, &r.id)?.iter().any(|c| c.sha == sha && c.action.starts_with("incomplete:"));
    let report = delivery::Report { answer: Some(answer), asked, ..delivery::Report::from_text(&last.text) };
    match crate::mcp::tools::record_verdict(st, r, &mut t, outcome == Outcome::Pass, &summary, &sha, &r.backend, &by, &report).await {
        Ok(_) => {
            complete(st, &r.id, &sha, &step);
            // Autopilot's reviewers are finished by `reviewer_finished`; the coordinator's here.
            if r.created_by != ORIGIN {
                let _ = super::mark_done_if(st, &st.sink(), r).await;
            }
            Ok(())
        }
        // Another pass recorded this answer meanwhile.
        Err(e) if matches!(e.downcast_ref(), Some(NotRecorded::Already)) => {
            complete(st, &r.id, &sha, &step);
            Ok(())
        }
        // Someone wrote to the reviewer and this pass doesn't answer that: its answer to that decides.
        Err(e) if matches!(e.downcast_ref(), Some(NotRecorded::Outdated)) => {
            release(st, &r.id, &sha, &step);
            tell_unsent(st, r, &t, &sha, &last.id)
        }
        // Nothing was recorded, so nothing passes. The reviewer is asked for what is missing.
        Err(e) if e.is::<delivery::Incomplete>() => {
            release(st, &r.id, &sha, &step);
            if claim(st, &r.id, &sha, &incomplete, Some(&format!("{e:#}")))? {
                complete(st, &r.id, &sha, &incomplete);
            }
            // Nobody else reminds a Codex reviewer that the coordinator started.
            if r.created_by != ORIGIN && !super::claude_cloud::applies(r) && claim(st, &r.id, "", "remind", None)? {
                let sent = send_step(st, &st.sink(), &r.id, &ask_verdict_again(st, r), || release(st, &r.id, "", "remind")).await;
                if sent.is_ok() { complete(st, &r.id, "", "remind"); }
                sent?;
            }
            Ok(())
        }
        // GitHub can't be read: the answer is saved and waits, however long that takes, also across a
        // restart. Nobody is asked again and nothing takes its place (`awaits_recording`).
        Err(e) if may_pass(&e) || super::pause::caused(&e) => {
            let n = format!("{VERDICT_WAIT}{}", waits.len() + 1);
            if claim(st, &r.id, &sha, &n, None)? {
                complete(st, &r.id, &sha, &n);
            }
            release(st, &r.id, &sha, &step);
            if waits.len() + 1 >= VERDICT_RETRIES {
                let text = format!("The review of thread {} \"{}\" at {} by thread {} has ended, but its verdict can't be checked and recorded while GitHub can't be read. Council keeps it and tries again by itself. No action needed.",
                    t.number, t.title, &sha[..8.min(sha.len())], r.number);
                report_once(st, &st.sink(), &t, &sha, &format!("unchecked-verdict:{}", r.id), &text)?;
            }
            Err(e)
        }
        // Anything else (a moved head, independence, GitHub off) is a refusal and final.
        Err(e) => {
            complete(st, &r.id, &sha, &step);
            refused(st, r, target, &format!("{e:#}")).await;
            Err(e)
        }
    }
}

/// Somebody's message to this Codex reviewer that nothing sends unless someone acts on it.
fn unsent(st: &AppState, r: &Thread) -> Result<bool> {
    Ok(st.store.cloud_open(&r.id)?.iter().any(|m| m.label != "Council" && resting(m)))
}

/// Say once that an answer can't count before such a message is settled.
fn tell_unsent(st: &AppState, r: &Thread, t: &Thread, sha: &str, answer: &str) -> Result<()> {
    // The end of a pause comes first.
    if !unsent(st, r)? || super::pause::is(st, &r.project_id) {
        return Ok(());
    }
    let text = format!("The review of thread {} \"{}\" at {} by thread {} has ended, but it doesn't count yet: a message to that reviewer wasn't delivered, or Council can't tell whether it was. Open thread {} and settle that message. The reviewer's answer to it then decides.",
        t.number, t.title, &sha[..8.min(sha.len())], r.number, r.number);
    report_once(st, &st.sink(), t, sha, &format!("unsent-message:{answer}"), &text).map(|_| ())
}

/// Whether this cloud reviewer was asked for a complete report, and has ended another turn since.
fn asked_again(st: &AppState, r: &Thread) -> Result<bool> {
    let Some(asked) = completed_at(st, &r.id, "", "remind") else { return Ok(false) };
    Ok(st.store.newest_of(&r.id, "assistant")?.is_some_and(|i| i.created_at > asked))
}

/// The last failure of this cloud reviewer that was refused as incomplete, with its commit, while nothing
/// that it said later about that commit is recorded. A pass that it gave before doesn't settle it.
fn open_failure(st: &AppState, r: &Thread, target: &str) -> Result<Option<(Item, String)>> {
    let done = history(st, &r.id)?;
    let refused = done.iter().rev().filter(|c| c.completed).find_map(|c| {
        let item = st.store.item(c.action.strip_prefix("incomplete:")?).ok()?;
        matches!(super::cloud::parse_verdict(&item.text), Some((Outcome::Fail, sha)) if sha == c.sha).then(|| (item, c.sha.clone()))
    });
    let Some((item, sha)) = refused else { return Ok(None) };
    if done.iter().any(|c| c.completed && c.sha == sha && c.action == format!("keep-failure:{}", item.id)) {
        return Ok(None);
    }
    // Compared by the answers, which are stored in the order they were given. Verdicts of an older version don't name theirs.
    let settled: bool = st.store.conn().query_row(
        "SELECT EXISTS(SELECT 1 FROM thread_items v WHERE v.thread_id=?1 AND v.kind='review' AND coalesce(v.status,'')<>'stale'
             AND json_extract(v.data,'$.invalidated') IS NOT 1 AND json_extract(v.data,'$.by_thread')=?2
             AND coalesce(json_extract(v.data,'$.expected_sha'),json_extract(v.data,'$.commit'))=?3
             AND coalesce((SELECT a.rowid FROM thread_items a WHERE a.id=json_extract(v.data,'$.answer')),v.rowid)
                 >=(SELECT rowid FROM thread_items WHERE id=?4))",
        params![target, r.id, sha, item.id], |r| r.get(0))?;
    Ok((!settled).then_some((item, sha)))
}

/// The reviewers of `t` whose last word on `head` is such a failure.
pub(super) fn open_failures(st: &AppState, t: &Thread, head: &str) -> Result<Vec<Thread>> {
    let ids: Vec<String> = {
        let c = st.store.conn();
        init(&c)?;
        let mut q = c.prepare("SELECT DISTINCT thread_id FROM autopilot_actions WHERE sha=?1 AND action LIKE 'incomplete:%' AND completed=1")?;
        let rows = q.query_map([head], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        rows
    };
    let mut found = vec![];
    for r in ids.iter().filter_map(|id| st.store.thread(id).ok()) {
        if review_target(st, &r).or_else(|| cloud_reviewer_target(st, &r)).as_deref() == Some(t.id.as_str())
            && open_failure(st, &r, &t.id)?.is_some_and(|(_, sha)| sha == head)
        {
            found.push(r);
        }
    }
    Ok(found)
}

/// Whether `t` waits for a reviewer to complete its failure of `head`. One that can't any more has it
/// kept as it is.
async fn waits_for_failure(st: &Arc<AppState>, sink: &Sink, t: &Thread, head: &str) -> Result<bool> {
    let open = open_failures(st, t, head)?;
    for r in &open {
        let over = r.status == "done" || matches!(r.status.as_str(), "failed" | "usage_limit") && !outcome_unknown(r)
            || crate::orchestration::archive::is_archived(&st.store.conn(), &r.id);
        if over && keep_failure(st, r, &t.id).await? {
            spawn_advance(st.clone(), sink.clone(), t.id.clone());
        }
    }
    Ok(!open.is_empty())
}

/// A failure is never lost over its form: once its reviewer was asked to complete it and didn't, or
/// can't any more, it is recorded as it was given. True when it is. An error leaves it for later.
async fn keep_failure(st: &Arc<AppState>, r: &Thread, target: &str) -> Result<bool> {
    let Some((item, sha)) = open_failure(st, r, target)? else { return Ok(false) };
    let step = format!("keep-failure:{}", item.id);
    if !claim(st, &r.id, &sha, &step, None)? {
        return Ok(false);
    }
    let answer = Answer { reviewer: r.id.clone(), item: item.id.clone(), turn: None, failed: true };
    let report = delivery::Report { answer: Some(answer), asked: true, ..delivery::Report::from_text(&item.text) };
    let summary: String = item.text.chars().take(4000).collect();
    let by = format!("Thread {}: {}", r.number, r.title);
    let mut t = st.store.thread(target)?;
    match crate::mcp::tools::record_verdict(st, r, &mut t, false, &summary, &sha, &r.backend, &by, &report).await {
        Ok(_) => {
            complete(st, &r.id, &sha, &step);
            Ok(true)
        }
        Err(e) if may_pass(&e) || super::pause::caused(&e) => {
            release(st, &r.id, &sha, &step);
            Err(e)
        }
        Err(e) => {
            complete(st, &r.id, &sha, &step);
            eprintln!("council: the failed review by thread {} wasn't recorded: {e:#}", r.number);
            Ok(false)
        }
    }
}

/// A report through `record_review` that was refused as incomplete. It is kept until its reviewer
/// gives a complete one, with the failure it gave, if any.
const REFUSED_REPORT: &str = "refused-report";

pub(crate) fn report_refused(st: &AppState, reviewer: &str, sha: &str) -> bool {
    history(st, reviewer).is_ok_and(|h| h.iter().any(|c| c.sha == sha && c.action == REFUSED_REPORT))
}

pub(crate) fn refuse_report(st: &AppState, reviewer: &str, sha: &str, failure: Option<&Value>) -> Result<()> {
    let c = st.store.conn();
    init(&c)?;
    c.execute(
        "INSERT INTO autopilot_actions(thread_id,sha,action,detail,created_at,completed) VALUES(?1,?2,?3,?4,?5,1)
         ON CONFLICT(thread_id,sha,action) DO UPDATE SET detail=coalesce(excluded.detail,detail),created_at=excluded.created_at",
        params![reviewer, sha, REFUSED_REPORT, failure.map(Value::to_string), now_ms()],
    )?;
    Ok(())
}

pub(crate) fn report_settled(st: &AppState, reviewer: &str, sha: &str) {
    release(st, reviewer, sha, REFUSED_REPORT);
}

/// A reviewer with Council's tools was told what its failure lacks, and ended its turn without giving
/// it again: it is recorded as it was given. True when one was.
async fn keep_refused_reports(st: &Arc<AppState>, r: &Thread) -> Result<bool> {
    if super::status::RUNNING.contains(&r.status.as_str()) || r.status == "queued" {
        return Ok(false);
    }
    let mut kept = false;
    for c in history(st, &r.id)?.into_iter().filter(|c| c.action == REFUSED_REPORT) {
        let Some(said) = c.detail.as_deref().and_then(|d| serde_json::from_str::<Value>(d).ok()) else { continue };
        let Ok(mut t) = st.store.thread(said["target"].as_str().unwrap_or_default()) else { continue };
        let text = |k: &str| said[k].as_str().unwrap_or_default();
        let answer = Answer { reviewer: r.id.clone(), item: format!("refused:{}:{}:{}", r.id, c.sha, c.created_at), turn: None, failed: true };
        let report = delivery::Report { answer: Some(answer), asked: true, ..delivery::Report::from_args(&said["args"]) };
        match crate::mcp::tools::record_verdict(st, r, &mut t, false, text("summary"), &c.sha, text("backend"), text("by"), &report).await {
            Ok(_) => kept = true,
            Err(e) if may_pass(&e) || super::pause::caused(&e) => return Err(e),
            Err(e) => eprintln!("council: the failed review by thread {} wasn't recorded: {e:#}", r.number),
        }
        report_settled(st, &r.id, &c.sha);
    }
    Ok(kept)
}

/// The same for reviewers that no pass looks at: started by the coordinator, or from before a restart.
async fn keep_all_refused_reports(st: &Arc<AppState>) {
    let ids: Vec<String> = {
        let c = st.store.conn();
        let read = || -> Result<Vec<String>> {
            init(&c)?;
            let mut q = c.prepare("SELECT DISTINCT thread_id FROM autopilot_actions WHERE action=?1 AND detail IS NOT NULL")?;
            let rows = q.query_map([REFUSED_REPORT], |r| r.get(0))?;
            Ok(rows.collect::<std::result::Result<_, _>>()?)
        };
        read().unwrap_or_default()
    };
    for r in ids.iter().filter_map(|id| st.store.thread(id).ok()) {
        if let Err(e) = keep_refused_reports(st, &r).await {
            eprintln!("council: the failed review by thread {} waits: {e:#}", r.number);
        }
    }
}

/// The verdict at the end of a cloud reviewer's newest message, and that message.
fn final_answer(st: &AppState, r: &Thread) -> Result<Option<(Item, Outcome, String)>> {
    let Some(last) = st.store.newest_of(&r.id, "assistant")? else { return Ok(None) };
    Ok(super::cloud::parse_verdict(&last.text).map(|(outcome, sha)| (last, outcome, sha)))
}

/// What this reviewer said last about this commit, as far as it is recorded.
fn own_verdict(st: &AppState, target: &str, reviewer: &str, sha: &str) -> Result<Option<bool>> {
    Ok(verdicts(&st.store.items_of(target, "review")?).iter().rev().find(|v| v.by_thread == reviewer && v.sha == sha).map(|v| v.passed))
}

/// The step that handles a cloud reviewer's answer, once. None when it adds nothing to the verdict
/// that reviewer already gave on this commit. An opposite one counts like a second `record_review` of
/// a local reviewer: its failure undoes its pass, and only its own pass settles its failure. A reviewer
/// that was blocked may still give its verdict on the same commit later, so that is a step of its own.
fn answer_step(outcome: Outcome, earlier: Option<bool>, answer: &str) -> Option<String> {
    match (outcome, earlier) {
        (Outcome::Blocked, None) => Some("cloud-blocked".into()),
        (_, None) => Some("cloud-verdict".into()),
        (Outcome::Pass, Some(false)) | (Outcome::Fail, Some(true)) => Some(format!("cloud-verdict-reversed:{answer}")),
        _ => None,
    }
}

/// Attempts to record a verdict that GitHub's absence ended, numbered.
const VERDICT_WAIT: &str = "cloud-verdict-wait:";

/// From here on the wait between two attempts grows from 5 minutes to half an hour.
fn verdict_wait_ms(attempts: usize) -> i64 {
    (attempts + 1).saturating_sub(VERDICT_RETRIES).clamp(1, 6) as i64 * 5 * 60_000
}

/// Older versions gave up on a verdict after three attempts without GitHub and marked it handled. That
/// is taken back, once.
fn heal_dropped(st: &AppState, r: &Thread, sha: &str, step: &str) -> Result<()> {
    let done = history(st, &r.id)?;
    let dropped = step == "cloud-verdict" && done.iter().any(|c| c.sha == sha && c.action == step && c.completed)
        && done.iter().filter(|c| c.sha == sha && c.action.starts_with("cloud-verdict-retry:")).count() >= VERDICT_RETRIES;
    if dropped && claim(st, &r.id, sha, "cloud-verdict-healed", None)? {
        complete(st, &r.id, sha, "cloud-verdict-healed");
        release(st, &r.id, sha, step);
    }
    Ok(())
}

/// This cloud reviewer has given its final answer, and only GitHub's absence keeps it from being
/// recorded. So it isn't asked again, given up on or replaced.
fn awaits_recording(st: &AppState, r: &Thread) -> Result<bool> {
    if !is_cloud_reviewer(r) || r.status == "done" {
        return Ok(false);
    }
    let Some((last, _, sha)) = final_answer(st, r)? else { return Ok(false) };
    let done = history(st, &r.id)?;
    let handled = |action: &str| action == "cloud-verdict" || action == "cloud-blocked" || action == format!("cloud-verdict-reversed:{}", last.id);
    Ok(done.iter().any(|c| c.sha == sha && c.action.starts_with(VERDICT_WAIT) && c.created_at >= last.created_at)
        && completed_at(st, &r.id, &sha, &format!("incomplete:{}", last.id)).is_none()
        && !done.iter().any(|c| c.sha == sha && c.completed && handled(&c.action) && c.created_at >= last.created_at))
}

/// The message a cloud verdict was read from. Checked in the transaction that stores the verdict.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Answer {
    pub reviewer: String,
    pub item: String,
    /// The number of the message that a web session's report answers.
    pub turn: Option<i64>,
    pub failed: bool,
}

/// Why a cloud verdict wasn't stored.
#[derive(Debug)]
pub(crate) enum NotRecorded {
    Already,
    Outdated,
}

impl std::fmt::Display for NotRecorded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Already => "this answer is already recorded",
            Self::Outdated => "the reviewer has another message that this doesn't answer",
        })
    }
}

impl std::error::Error for NotRecorded {}

impl Answer {
    /// Whether it answers everything that anybody may have written to the reviewer.
    fn latest(&self, c: &rusqlite::Connection) -> Result<bool> {
        if let Some(turn) = self.turn {
            return Ok(turn >= super::web_turns::latest_in(c, &self.reviewer)?.1);
        }
        // Codex gets a message sent during its turn after that turn, so one that is still waiting or on its
        // way isn't answered, whenever it was written. Council itself only ever asks for the verdict.
        Ok(!c.query_row(
            &format!("SELECT EXISTS(SELECT 1 FROM thread_items WHERE thread_id=?1 AND label<>'Council' AND ({open}
                 OR kind='user' AND coalesce(status,'') NOT IN ('failed','cloud_acknowledged')
                 AND rowid>(SELECT rowid FROM thread_items WHERE id=?2)))", open = crate::store::CLOUD_OPEN),
            params![self.reviewer, self.item], |r| r.get::<_, bool>(0))?)
    }

    /// Each answer is stored once, and a pass only while it answers the newest message. A failure counts
    /// either way: what came after it can't have fixed anything.
    pub(crate) fn check(&self, c: &rusqlite::Connection, target: &str) -> Result<()> {
        let stored: bool = c.query_row(
            "SELECT EXISTS(SELECT 1 FROM thread_items WHERE thread_id=?1 AND kind='review' AND json_extract(data,'$.answer')=?2)",
            params![target, self.item], |r| r.get(0))?;
        if stored {
            return Err(NotRecorded::Already.into());
        }
        if !self.failed && !self.latest(c)? {
            return Err(NotRecorded::Outdated.into());
        }
        Ok(())
    }
}

/// What Council still needs from a reviewer whose answer couldn't be recorded, or "".
fn missing(st: &AppState, r: &Thread) -> String {
    history(st, &r.id).unwrap_or_default().into_iter().rev().find(|c| c.action.starts_with("incomplete:")).and_then(|c| c.detail)
        .map(|why| format!("Your verdict wasn't recorded: {why}. ")).unwrap_or_default()
}

fn ask_verdict_again(st: &AppState, r: &Thread) -> String {
    format!("{}Give your whole answer again, with every COUNCIL_ line your task asks for and the COUNCIL_VERDICT line last.", missing(st, r))
}

/// Bring a Claude web reviewer's report into its thread. A web session reports no end of turn, so it
/// delivers the report as the message of a commit on its own branch, signed with its finish trailer.
/// Only its own brief has that line, so nobody else's commit there can pass for its verdict.
/// The number of the message it answers, or None while there is none.
async fn read_web_report(st: &AppState, r: &Thread) -> Result<Option<i64>> {
    let project = st.store.project(&r.project_id)?;
    let Some(head) = super::claude_cloud::delivery(st, &project, r).await? else { return Ok(None) };
    let repo = project.github_repo.as_deref().context("Missing cloud repository")?;
    let Some((turn, text)) = super::claude_cloud::report(st, repo, &head, r).await? else { return Ok(None) };
    if claim(st, &r.id, &head, "marked", Some(&turn.to_string()))? {
        let item = st.store.add_item(&r.id, "assistant", "Claude", &text, None, None, None)?;
        super::emit_item(&st.sink(), &item);
        complete(st, &r.id, &head, "marked");
    }
    Ok(Some(turn))
}

/// A Claude web reviewer, checked at the same pace as other web sessions. Its verdict is recorded
/// and it is done. One that finished without a verdict, or went silent, is asked once; still
/// without one it is retired, and Council's own is replaced or escalated like any silent reviewer.
async fn web_reviewer(st: &Arc<AppState>, sink: &Sink, r: &Thread, target: &str) {
    if r.status != "cloud_pending" || !claude_poll_due(st, &r.id) {
        return;
    }
    if let Err(e) = web_reviewer_step(st, sink, r, target).await {
        eprintln!("council: cloud review by thread {} waits: {e:#}", r.number);
    }
}

async fn web_reviewer_step(st: &Arc<AppState>, sink: &Sink, r: &Thread, target: &str) -> Result<()> {
    // A verdict that can't be read or recorded doesn't end the pass: a silent session still ends.
    // Without GitHub its silence means nothing, though: its report may be there already.
    if let Err(e) = cloud_verdict(st, r, target).await {
        eprintln!("council: cloud review by thread {} not recorded: {e:#}", r.number);
        if may_pass(&e) {
            return Ok(());
        }
    }
    if !super::same_turn(st, r)? || awaits_recording(st, r)? {
        return Ok(());
    }
    let answered = open_failure(st, r, target)?.is_none()
        && (verdicts(&st.store.items_of(target, "review")?).iter().any(|v| v.by_thread == r.id) || is_blocked(st, target, &r.id));
    if answered {
        if super::mark_done_if(st, sink, r).await? && r.created_by == ORIGIN {
            Box::pin(advance(st, sink, target)).await;
        }
        return Ok(());
    }
    if r.created_by == ORIGIN && superseded(st, r, target).await? {
        keep_failure(st, r, target).await?;
        super::mark_done_if(st, sink, r).await?;
        return Ok(());
    }
    // Only makes Council faster: without it the reviewer's silence decides.
    if let Err(e) = super::web_watch::hear_turn(st, sink, r).await {
        eprintln!("council: couldn't read the turn reports of thread {}: {e:#}", r.number);
    }
    // A review only reads, and a reviewer that is at work says so. So its silence counts much sooner
    // than `CLAUDE_SILENT_MS`, unless its check-ins can't be read.
    let reminded = completed_at(st, &r.id, "", "remind").is_some();
    let signs = super::web_watch::reviewer_signs(st, sink, r, reminded).await.unwrap_or_else(|e| {
        eprintln!("council: couldn't read the check-ins of thread {}: {e:#}", r.number);
        Signs::Fine
    });
    let wait = match signs {
        // Ended turn or not, it goes on when it gets its answer.
        Signs::Waiting => web_session_active(&st.store, r)?,
        Signs::Silent => false,
        Signs::Fine => web_session_active(&st.store, r)? && !super::web_watch::stopped(&st.store, &r.id)?,
    };
    if wait {
        return Ok(());
    }
    if claim(st, &r.id, "", "remind", None)? {
        let text = format!("{}You haven't given a verdict that counts yet. Finish the review and push it as described in your task.", missing(st, r));
        send_step(st, sink, &r.id, &text, || release(st, &r.id, "", "remind")).await?;
        complete(st, &r.id, "", "remind");
        web_session_event(&st.store, &r.id, "nudged")?;
    } else if completed_at(st, &r.id, "", "remind").is_some() {
        if keep_failure(st, r, target).await? {
            spawn_advance(st.clone(), sink.clone(), r.id.clone());
            return Ok(());
        }
        if !claim(st, &r.id, "", "silent", None)? {
            return Ok(());
        }
        if !super::mark_done_if(st, sink, r).await? {
            release(st, &r.id, "", "silent");
            return Ok(());
        }
        complete(st, &r.id, "", "silent");
        if r.created_by == ORIGIN {
            tell_unreviewed(st, sink, r, target);
            Box::pin(advance(st, sink, target)).await;
        } else {
            refused(st, r, target, "it never gave a verdict").await;
        }
    }
    Ok(())
}

/// The step that records, on the reviewed worker, that a reviewer (its id follows) was blocked.
const BLOCKED: &str = "blocked:";

pub(super) fn is_blocked(st: &AppState, target: &str, reviewer: &str) -> bool {
    let action = format!("{BLOCKED}{reviewer}");
    history(st, target).is_ok_and(|h| h.iter().any(|c| c.action == action))
}

/// A reviewer's environment couldn't run the required checks. That is no verdict on the commit: the
/// worker gets no correction for it, and no further reviewer is started into the same environment.
/// The worker's next pass tells the coordinator and the user (`decide`).
async fn blocked(st: &Arc<AppState>, r: &Thread, t: &Thread, sha: &str, text: &str) -> Result<()> {
    let why: String = text.lines().filter(|l| !l.contains(super::cloud::VERDICT_PREFIX)).collect::<Vec<_>>().join("\n").trim().chars().take(600).collect();
    let action = format!("{BLOCKED}{}", r.id);
    if claim(st, &t.id, sha, &action, Some(&why))? {
        complete(st, &t.id, sha, &action);
    }
    complete(st, &r.id, sha, "cloud-blocked");
    // Autopilot's reviewers are finished by `reviewer_finished`; the coordinator's here.
    if r.created_by != ORIGIN {
        let sink = st.sink();
        let _ = super::mark_done(st, &sink, &r.id).await;
        coordinator::note(st, &sink, &r.project_id, format!("[Council] The cloud review by thread {} of thread {} \"{}\" could not run the required checks in its environment, so {} is neither passed nor failed. Don't send the worker a correction for this. Tell the user what the environment is missing, and start another review once it is fixed. The reviewer said: {why}", r.number, t.number, t.title, &sha[..8])).await;
    }
    Ok(())
}

/// A GitHub failure that may be gone on the next try.
pub(super) fn may_pass(e: &anyhow::Error) -> bool {
    let text = format!("{e:#}").to_lowercase();
    // "gh took too long" is Council's own time limit on `gh` (see `github::gh`).
    // A status code only as a word of its own: paths and commits in an error are full of digits.
    text.split(|c: char| !c.is_alphanumeric()).any(|w| matches!(w, "500" | "502" | "503" | "504"))
        || ["timed out", "timeout", "took too long", "connection", "temporarily", "rate limit",
            "could not resolve", "error connecting", "unreachable", "early eof"].iter().any(|w| text.contains(w))
        || text.contains(&super::claude_cloud::BASE_MOVED.to_lowercase())
}

/// Attempts to record a cloud verdict on consecutive passes, before they get rarer and the wait is reported.
const VERDICT_RETRIES: usize = 3;

/// Tell the coordinator once that a cloud reviewer's verdict wasn't recorded, so it doesn't read the
/// verdict line and assume the review counts. Autopilot's own reviewers get the reminder path.
async fn refused(st: &Arc<AppState>, r: &Thread, target: &str, why: &str) {
    if r.created_by == ORIGIN {
        return;
    }
    let Ok(t) = st.store.thread(target) else { return };
    let sink = st.sink();
    coordinator::note(st, &sink, &r.project_id, format!("[Council] The cloud review by thread {} of thread {} \"{}\" was not recorded: {why}. Start a new review for the current commit.", r.number, t.number, t.title)).await;
}

/// Bring a cloud worker's pushed commit (and its base) into the project's local repository, under
/// Council's own refs, so a local read-only reviewer can inspect that exact commit. Returns the
/// base commit to diff against. The commit is content-addressed, so the source remote doesn't
/// matter as long as the fetched SHA is the one GitHub reported.
pub(super) fn fetch_cloud_commit(repo: &Path, t: &Thread, head: &str) -> Result<String> {
    let branch = t.branch.as_deref().context("Missing cloud branch")?;
    let base = t.base.as_deref().context("Missing cloud base")?;
    let refs = format!("refs/council/review/{}", t.id);
    git::git(repo, &["fetch", "--quiet", "--no-tags", "origin", &format!("+refs/heads/{branch}:{refs}/head"), &format!("+refs/heads/{base}:{refs}/base")])
        .context("Council could not fetch the cloud worker's branch into the local repository")?;
    git::git(repo, &["cat-file", "-e", &format!("{head}^{{commit}}")]).context("The fetched branch doesn't contain the commit GitHub reported; it may have moved")?;
    Ok(git::git(repo, &["rev-parse", "--verify", &format!("{refs}/base^{{commit}}")])?.trim().to_string())
}

/// One pass over every non-done worker. Runs on each heartbeat tick, so the lifecycle continues
/// after a restart or a missed status event.
pub async fn reconcile(st: &Arc<AppState>, sink: &Sink) {
    for r in st.store.threads(None).unwrap_or_default() {
        // Autopilot's own reviewers only while it is on; the coordinator's always.
        if is_cloud_reviewer(&r) && codex_cloud(&r) && !super::pause::is(st, &r.project_id) && (r.created_by != ORIGIN || enabled(st)) {
            super::steps::run(st, sink, format!("ask:{}", r.id), STEP, |st, sink| Box::pin(async move {
                if let Err(e) = ask_lost_review(&st, &sink, &r).await {
                    eprintln!("council: couldn't ask reviewer thread {} for its verdict: {e:#}", r.number);
                }
                if r.created_by == ORIGIN {
                    if let Err(e) = st.store.thread(&r.id).and_then(|r| report_lost_again(&st, &sink, &r)) {
                        eprintln!("council: couldn't report the lost review by thread {}: {e:#}", r.number);
                    }
                }
                if r.created_by != ORIGIN {
                    let replaced = match st.store.thread(&r.id) {
                        Ok(r) => replace_asked_review(&st, &sink, &r).await,
                        Err(e) => Err(e),
                    };
                    if let Err(e) = replaced {
                        eprintln!("council: couldn't replace the lost review by thread {}: {e:#}", r.number);
                    }
                }
            })).await;
        }
    }
    keep_all_refused_reports(st).await;
    corrections::report_after_done(st, sink);
    retire_stale_reviews(st, sink, None).await;
    if !enabled(st) {
        disabled(st);
        // Coordinator cloud reviews are recorded with handoffs off too.
        let Ok(threads) = st.store.threads(None) else { return };
        for t in threads.into_iter().filter(|t| matches!(t.status.as_str(), "idle" | "cloud_pending") && is_cloud_reviewer(t) && t.created_by != ORIGIN) {
            step(st, sink, &t.id).await;
        }
        return;
    }
    let Ok(projects) = st.store.projects() else { return };
    for p in projects {
        let Ok(threads) = st.store.threads(Some(&p.id)) else { continue };
        // Claude cloud workers are polled on GitHub (see `claude_facts`); crashed local workers to be
        // resumed (see `resume_crashed`), and ones cut off by a usage limit continued
        // (see `continue_after_limit`) or a lost connection (see `reconnect`).
        let visit = |t: &Thread| {
            t.status == "idle" || (t.status == "stopped" && is_reviewer(t)) || (super::claude_cloud::applies(t) && t.status == "cloud_pending")
                || (matches!(t.status.as_str(), "failed" | "usage_limit") && !t.cloud)
        };
        for t in threads.into_iter().filter(|t| t.kind == "worker" && visit(t)) {
            step(st, sink, &t.id).await;
        }
    }
}

/// Whether a project's thread is a reviewer this module started (for the UI and notes).
pub fn is_reviewer(t: &Thread) -> bool {
    t.created_by == ORIGIN
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backends::BackendKind;

    fn v(sha: &str, passed: bool, by: &str, account: &str) -> Verdict {
        Verdict { sha: sha.into(), passed, by_thread: by.into(), by_account: Some(account.into()), summary: format!("{by} says {passed}") }
    }

    fn facts() -> Facts {
        Facts { idle: true, failed: false, resumes: 0, resumes_total: 0, head: "h1".into(), ahead: true, dirty: false, verdicts: vec![], reviewers: 0, silent_reviewers: 0, unknown_reviewers: 0, blocked_reviewers: vec![], answered_elsewhere: 0, steps: None, corrections: 0, corrections_total: 0, cause: corrections::Cause::Finding, corrected: false, required: 1, owned: false, ready: false, part: false, asked: 0 }
    }

    #[test]
    fn only_a_status_code_of_its_own_may_pass() {
        for (text, passes) in [("HTTP 502: Bad Gateway", true), ("gh: Server Error (HTTP 503)", true), ("error: 504", true),
            ("refused in /x/b23e620d3d504c8d/repo", false), ("commit 5029a1 differs", false)] {
            assert_eq!(may_pass(&anyhow::anyhow!(text)), passes, "{text}");
        }
    }

    #[test]
    fn running_or_empty_work_waits() {
        let mut f = facts();
        f.idle = false;
        assert_eq!(decide(&f), Step::Wait);
        let mut f = facts();
        f.ahead = false;
        assert_eq!(decide(&f), Step::Wait);
        let mut f = facts();
        f.dirty = true;
        assert_eq!(decide(&f), Step::Commit);
    }

    #[test]
    fn finished_work_gets_one_reviewer_then_waits() {
        let mut f = facts();
        assert_eq!(decide(&f), Step::Review { count: 1 });
        f.reviewers = 1;
        assert_eq!(decide(&f), Step::Wait);
    }

    #[test]
    fn failure_goes_back_then_escalates_at_the_limit() {
        let mut f = facts();
        f.reviewers = 1;
        f.verdicts = vec![v("h1", false, "r1", "a2")];
        assert_eq!(decide(&f), Step::Correct { findings: vec!["r1 says false".into()] });
        f.corrections = 2;
        assert!(matches!(decide(&f), Step::Escalate { .. }));
        // What a reviewer missed before, and a commit that only took in main, don't use up the limit,
        // but nothing goes round forever.
        for cause in [corrections::Cause::Missed, corrections::Cause::Base] {
            let mut f = Facts { cause, corrections_total: TOTAL_CORRECTIONS - 1, ..f.clone() };
            assert!(matches!(decide(&f), Step::Correct { .. }));
            f.corrections_total += 1;
            assert!(matches!(decide(&f), Step::Escalate { reason } if reason.contains("of any kind")));
        }
        // The second one was for this very head: it hasn't failed review again yet.
        f.corrected = true;
        assert_eq!(decide(&f), Step::Correct { findings: vec!["r1 says false".into()] });
    }

    #[test]
    fn a_correction_waits_for_every_review_of_the_commit() {
        for owned in [true, false] {
            let mut f = Facts { owned, ready: owned, reviewers: 2, required: 2, verdicts: vec![v("h1", false, "r1", "a2")], ..facts() };
            assert_eq!(decide(&f), Step::Wait, "one owner {owned}");
            // One that the coordinator started counts too, and one that never answers doesn't.
            f.reviewers = 1;
            f.asked = 1;
            assert_eq!(decide(&f), Step::Wait, "one owner {owned}");
            f.asked = 0;
            f.reviewers = 2;
            f.silent_reviewers = 1;
            assert!(matches!(decide(&f), Step::Correct { .. }), "one owner {owned}");
        }
    }

    #[test]
    fn only_verdicts_at_the_current_head_count() {
        let mut f = facts();
        f.head = "h2".into();
        f.verdicts = vec![v("h1", false, "r1", "a2"), v("h1", true, "r1", "a2")];
        f.corrections = 1;
        assert_eq!(decide(&f), Step::Review { count: 1 });
        f.verdicts.push(v("h2", true, "r2", "a2"));
        f.reviewers = 1;
        assert_eq!(decide(&f), Step::Done);
    }

    #[test]
    fn a_reviewers_latest_verdict_supersedes_its_earlier_one() {
        let mut f = facts();
        f.reviewers = 1;
        f.verdicts = vec![v("h1", false, "r1", "a2"), v("h1", true, "r1", "a2")];
        assert_eq!(decide(&f), Step::Done);
    }

    #[test]
    fn critical_work_needs_two_distinct_accounts() {
        let mut f = facts();
        f.required = 2;
        assert_eq!(decide(&f), Step::Review { count: 2 });
        f.reviewers = 2;
        f.verdicts = vec![v("h1", true, "r1", "a2")];
        assert_eq!(decide(&f), Step::Wait);
        f.verdicts.push(v("h1", true, "r2", "a2"));
        assert_eq!(decide(&f), Step::Review { count: 1 }, "same account twice is one pass");
        f.verdicts.push(v("h1", true, "r3", "a3"));
        f.reviewers = 3;
        assert_eq!(decide(&f), Step::Done);
    }

    #[test]
    fn a_review_of_unknown_outcome_is_never_replaced() {
        let mut f = facts();
        f.required = 2;
        f.reviewers = 2;
        f.unknown_reviewers = 1;
        // The other reviewer and an outside one passed on the same account: still one pass.
        f.verdicts = vec![v("h1", true, "r2", "a2"), v("h1", true, "manual", "a2")];
        assert_eq!(decide(&f), Step::Wait);
        f.verdicts.push(v("h1", true, "other", "a3"));
        assert_eq!(decide(&f), Step::Done, "enough independent passes need no answer from it");
    }

    #[test]
    fn a_silent_reviewer_is_replaced_once_then_escalates() {
        let mut f = facts();
        f.reviewers = 1;
        f.silent_reviewers = 1;
        assert_eq!(decide(&f), Step::Review { count: 1 });
        f.reviewers = 2;
        f.silent_reviewers = 2;
        assert!(matches!(decide(&f), Step::Escalate { .. }));
    }

    #[test]
    fn a_blocked_reviewer_is_neither_replaced_nor_held_against_the_worker() {
        let mut f = facts();
        f.reviewers = 1;
        f.blocked_reviewers = vec!["no cargo".into()];
        assert!(matches!(decide(&f), Step::Escalate { reason } if reason.contains("no cargo")));
        // A later review of the same commit still decides.
        f.verdicts = vec![v("h1", true, "r2", "a2")];
        assert_eq!(decide(&f), Step::Done);
        // Critical work waits for its other reviewer, and a real finding still goes back.
        let mut f = facts();
        f.required = 2;
        f.reviewers = 2;
        f.blocked_reviewers = vec!["no cargo".into()];
        assert_eq!(decide(&f), Step::Wait);
        f.verdicts = vec![v("h1", true, "r2", "a2")];
        assert!(matches!(decide(&f), Step::Escalate { .. }));
        f.verdicts = vec![v("h1", false, "r2", "a2")];
        assert!(matches!(decide(&f), Step::Correct { .. }));
    }

    /// Somebody else's verdict neither ends the wait for a running reviewer nor passes a step.
    #[test]
    fn a_verdict_from_elsewhere_answers_for_no_running_reviewer() {
        let mut f = facts();
        f.required = 2;
        f.reviewers = 1;
        f.steps = Some(0);
        f.answered_elsewhere = 2;
        f.verdicts = vec![v("h1", true, "x", "a2"), v("h1", true, "y", "a3")];
        assert_eq!(decide(&f), Step::Wait);
        f.verdicts.push(v("h1", true, "tester", "a2"));
        f.steps = Some(1);
        assert_eq!(decide(&f), Step::Review { count: 1 });
        f.steps = Some(2);
        assert_eq!(decide(&f), Step::Done);
    }

    #[test]
    fn a_slow_github_call_does_not_refuse_a_verdict_for_good() {
        // As `github::gh` reports its own time limit.
        let slow = anyhow::anyhow!("deadline has elapsed").context("gh took too long");
        assert!(may_pass(&slow));
        assert!(!may_pass(&anyhow::anyhow!("the reviewed commit is no longer the head")));
    }

    #[test]
    fn only_a_recent_crash_of_a_started_cli_counts() {
        let st = state();
        let p = st.store.create_project(&crate::store::ProjectInput { name: "P".into(), short: "p".into(), ..Default::default() }).unwrap();
        let mut t = st.store.create_thread(&p.id, "Fix", "task", "claude", "a", None, "edit_in_worktree", "user").unwrap();
        t.session_id = None;
        t.status = "failed".into();
        t.updated_at = Some(1_000_000);
        assert!(!crashed(&t, 0, 1_000_000), "a launch that never started has no session");
        t.session_id = Some("s".into());
        assert!(crashed(&t, 0, 1_000_000));
        assert!(!crashed(&t, 0, 1_000_000 + RESUME_WINDOW_MS + 1), "an old failure is left alone");
        assert!(crashed(&t, 1_000_000 + 60_000, 1_000_000 + RESUME_WINDOW_MS + 1), "a resume sequence under way continues");
        t.status = "stopped".into();
        assert!(!crashed(&t, 0, 1_000_000), "a stopped worker is never resumed");
    }

    #[test]
    fn a_resume_cut_off_by_an_exit_keeps_its_attempt_number() {
        let st = state();
        assert!(claim(&st, "w", "h", "resume:1", None).unwrap());
        // Council exits before the restart: the attempt isn't spent, and nobody takes a second one.
        let counted = |st: &AppState| history(st, "w").unwrap().iter().filter(|c| c.action.starts_with("resume:") && c.completed).count();
        assert_eq!(counted(&st), 0);
        assert!(!claim(&st, "w", "h", "resume:1", None).unwrap(), "a recent claim may still be running");
        st.store.conn().execute("UPDATE autopilot_actions SET created_at=created_at-?1", [STALE_CLAIM_MS + 1]).unwrap();
        assert!(claim(&st, "w", "h", "resume:1", None).unwrap(), "then the same attempt is taken over");
        complete(&st, "w", "h", "resume:1");
        assert_eq!(counted(&st), 1);
    }

    #[test]
    fn a_crashed_worker_is_resumed_a_bounded_number_of_times_then_escalates() {
        let mut f = facts();
        f.idle = false;
        f.failed = true;
        f.dirty = true;
        assert_eq!(decide(&f), Step::Resume { attempt: 1 }, "partial work is resumed, never committed or reviewed");
        f.resumes = 1;
        f.resumes_total = 1;
        assert_eq!(decide(&f), Step::Resume { attempt: 2 });
        f.resumes = CRASH_RESUMES;
        f.resumes_total = CRASH_RESUMES;
        assert!(matches!(decide(&f), Step::Escalate { .. }));
        // A new commit is progress: a fresh budget, within the lifetime cap.
        f.resumes = 0;
        assert_eq!(decide(&f), Step::Resume { attempt: 1 });
        f.resumes_total = CRASH_RESUMES_TOTAL;
        assert!(matches!(decide(&f), Step::Escalate { .. }));
    }

    fn state() -> AppState {
        let dir = std::env::temp_dir().join(format!("council-autopilot-{}", uuid::Uuid::new_v4()));
        AppState::new(crate::paths::Paths::under(&dir), crate::store::Store::in_memory().unwrap(), Default::default())
    }

    #[test]
    fn a_question_waits_only_until_it_is_answered() {
        let st = state();
        let account = st.store.add_account(BackendKind::Codex, "C", None).unwrap().id;
        let p = st.store.create_project(&crate::store::ProjectInput { name: "P".into(), short: "p".into(), ..Default::default() }).unwrap().id;
        let t = st.store.create_thread(&p, "T", "do", "codex", &account, None, "edit_in_worktree", "user").unwrap().id;
        let say = |kind: &str, text: &str, status: Option<&str>| { st.store.add_item(&t, kind, "Lead", text, None, status, None).unwrap(); };
        let waits = || waits_for_answer(&st.store.items(&t, None).unwrap());
        say("assistant", "Two ways are possible. Which one?", None);
        assert!(waits());
        say("user", "The first", Some("cloud_queued"));
        assert!(waits(), "it hasn't got that yet");
        say("user", "The first", Some("cloud_sent"));
        assert!(!waits(), "the next turn said nothing, but it isn't waiting any more");
    }

    #[test]
    fn a_cut_off_step_is_taken_over_once_and_a_finished_one_never() {
        let st = state();
        let age = |st: &AppState| st.store.conn().execute("UPDATE autopilot_actions SET created_at=created_at-?1", [STALE_CLAIM_MS + 1]).unwrap();
        assert!(claim(&st, "w", "h", "done", None).unwrap());
        assert!(!claim(&st, "w", "h", "done", None).unwrap(), "a running step is never repeated");
        age(&st);
        assert!(claim(&st, "w", "h", "done", None).unwrap(), "a step cut off by an exit is retried");
        assert!(!claim(&st, "w", "h", "done", None).unwrap(), "by exactly one caller");
        complete(&st, "w", "h", "done");
        age(&st);
        assert!(!claim(&st, "w", "h", "done", None).unwrap(), "a finished step stays finished");
    }

    #[test]
    fn workers_started_before_handoffs_were_on_are_left_alone() {
        let st = state();
        st.settings.write().unwrap().autonomous_handoffs = true;
        sync_enabled(&st);
        let since = enabled_since(&st).unwrap();
        let p = st.store.create_project(&crate::store::ProjectInput { name: "P".into(), short: "p".into(), ..Default::default() }).unwrap();
        let mut t = st.store.create_thread(&p.id, "Fix", "task", "claude", "a", None, "edit_in_worktree", "user").unwrap();
        t.branch = Some("b".into());
        t.worktree_path = Some("/w".into());
        t.started_at = Some(since - 1);
        assert!(!eligible(&t, since));
        assert_eq!(handoffs_since(&st), Some(since));
        assert_eq!(untracked(&t, Some(since)), Some("it started before automatic handoffs were on"));
        assert_eq!(untracked(&t, None), Some("automatic handoffs are off"));
        t.started_at = Some(since);
        assert!(eligible(&t, since));
        assert_eq!(untracked(&t, Some(since)), None, "the dashboard agrees with eligible()");
        t.profile = "read_only".into();
        assert_eq!(untracked(&t, Some(since)), Some("read-only tasks are not reviewed"));
        t.profile = "edit_in_worktree".into();
        t.worktree_path = None;
        assert_eq!(untracked(&t, Some(since)), Some("it has no worktree"));
        t.worktree_path = Some("/w".into());
        st.settings.write().unwrap().autonomous_handoffs = false;
        sync_enabled(&st);
        st.settings.write().unwrap().autonomous_handoffs = true;
        sync_enabled(&st);
        assert!(enabled_since(&st).unwrap() >= since, "turning it off and on again starts a new window");
    }

    fn cloud_review(status: &str, monitor: CloudMonitor) -> Thread {
        let st = state();
        let p = st.store.create_project(&crate::store::ProjectInput { name: "P".into(), short: "p".into(), ..Default::default() }).unwrap();
        let mut r = st.store.insert_thread(&p.id, "Review", "task", "codex", "x", None, "read_only", ORIGIN, "worker", true).unwrap();
        r.session_id = Some("task-1".into());
        r.status = status.into();
        r.updated_at = None;
        r.cloud_monitor = Some(monitor);
        r
    }

    #[test]
    fn a_lost_review_is_due_exactly_at_its_bound() {
        let at = 1_000_000_000;
        let lost = |m: CloudMonitor| CloudMonitor { state: "unknown".into(), disconnected: true, ..m };
        let due = |r: &Thread, started: i64, when: i64| lost_review(r, started, when);
        // T497: locally working, acknowledged, stream gone, outcome unknown. The latest sign counts.
        for m in [
            CloudMonitor { since: at, ..Default::default() },
            CloudMonitor { last_event: Some(at), ..Default::default() },
            CloudMonitor { last_activity: Some(at), last_event: Some(at - 9), ..Default::default() },
            CloudMonitor { transport_error: Some(at), last_activity: Some(at - LOST_REVIEW_MS), ..Default::default() },
            CloudMonitor { last_check: Some(at), ..Default::default() },
            CloudMonitor { last_busy: Some(at), ..Default::default() },
        ] {
            for status in ["working", "idle", "stopped", "failed"] {
                let r = cloud_review(status, lost(m.clone()));
                assert!(!due(&r, 0, at + LOST_REVIEW_MS - 1), "{status} {m:?}");
                assert!(due(&r, 0, at + LOST_REVIEW_MS), "{status} {m:?}");
            }
        }
        // Without usable times, the launch bounds it. A time in the future never postpones it.
        let r = cloud_review("working", lost(CloudMonitor { last_event: Some(i64::MAX), ..Default::default() }));
        assert!(!due(&r, at, at + LOST_REVIEW_MS - 1));
        assert!(due(&r, at, at + LOST_REVIEW_MS));
        let mut r = cloud_review("working", Default::default());
        r.cloud_monitor = None;
        assert!(due(&r, at, at + LOST_REVIEW_MS));
        // Someone who just stopped it gets the full time too.
        let mut r = cloud_review("stopped", lost(CloudMonitor { since: at - LOST_REVIEW_MS, ..Default::default() }));
        r.updated_at = Some(at);
        assert!(!due(&r, 0, at + LOST_REVIEW_MS - 1));
        assert!(due(&r, 0, at + LOST_REVIEW_MS));
    }

    #[test]
    fn only_a_confirmed_cloud_review_without_a_stream_or_outcome_is_lost() {
        let late = 100 * LOST_REVIEW_MS;
        let unknown = CloudMonitor { state: "unknown".into(), disconnected: true, since: 1, ..Default::default() };
        assert!(lost_review(&cloud_review("working", unknown.clone()), 1, late));
        // A connected turn may take as long as it needs.
        for state in ["live", "stale"] {
            let m = CloudMonitor { state: state.into(), disconnected: false, ..unknown.clone() };
            assert!(!lost_review(&cloud_review("working", m), 1, late), "{state}");
        }
        for state in ["completed", "failed"] {
            assert!(!lost_review(&cloud_review("idle", CloudMonitor { state: state.into(), ..unknown.clone() }), 1, late), "{state}");
        }
        for status in ["queued", "starting", "done"] {
            assert!(!lost_review(&cloud_review(status, unknown.clone()), 1, late), "{status}");
        }
        let mut r = cloud_review("working", unknown.clone());
        r.session_id = None;
        assert!(!lost_review(&r, 1, late), "never acknowledged");
        let mut r = cloud_review("working", unknown);
        r.cloud = false;
        assert!(!lost_review(&r, 1, late), "a local reviewer has a process to watch");
    }

    #[test]
    fn invalidated_reviews_never_count() {
        let item = |status: &str, invalidated: bool| Item {
            id: "i".into(), thread_id: "w".into(), kind: "review".into(), label: "R".into(), text: "ok".into(),
            data: Some(json!({"passed": true, "expected_sha": "h1", "by_thread": "r1", "invalidated": invalidated})),
            status: Some(status.into()), ref_: None, created_at: 0,
        };
        assert_eq!(verdicts(&[item("passed", false)]).len(), 1);
        assert!(verdicts(&[item("stale", false)]).is_empty());
        assert!(verdicts(&[item("passed", true)]).is_empty());
    }

    fn account(id: &str, kind: BackendKind) -> Account {
        Account { id: id.into(), kind, name: id.into(), folder: None }
    }

    #[test]
    fn reviewers_prefer_another_provider_and_avoid_the_author() {
        let all = vec![account("c1", BackendKind::Claude), account("c2", BackendKind::Claude), account("x1", BackendKind::Codex)];
        let one = pick_reviewers(&all, &[], None, "claude", "c1", false, false, 1, &[]).unwrap();
        assert_eq!(one[0].id, "x1");
        let limited = pick_reviewers(&all, &["x1".into()], None, "claude", "c1", false, false, 1, &[]).unwrap();
        assert_eq!(limited[0].id, "c2");
        let preferred = pick_reviewers(&all, &[], Some("c2"), "claude", "c1", false, false, 1, &[]).unwrap();
        assert_eq!(preferred[0].id, "c2");
        let crit = pick_reviewers(&all, &[], None, "claude", "c1", false, true, 2, &[]).unwrap();
        assert_eq!(crit.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["x1", "c2"]);
        assert!(pick_reviewers(&all, &[], None, "claude", "c1", true, false, 2, &[]).is_err());
        // Only the author's account: allowed for ordinary review, never for required independence.
        let solo = vec![account("c1", BackendKind::Claude)];
        assert_eq!(pick_reviewers(&solo, &[], None, "claude", "c1", false, false, 1, &[]).unwrap()[0].id, "c1");
        assert!(pick_reviewers(&solo, &[], None, "claude", "c1", false, true, 1, &[]).is_err());
    }
}

/// Whether `id` still waits for a slot: a local worker that exists, isn't done and isn't running.
fn still_waiting(st: &AppState, id: &str) -> bool {
    st.store.thread(id).is_ok_and(|t| {
        !t.cloud && t.status != "done" && !super::status::RUNNING.contains(&t.status.as_str())
    })
}

/// Council turns waiting for a local slot (oldest first), and turns granted one that haven't
/// started yet.
#[derive(Default)]
pub(crate) struct SlotBook {
    waiting: Vec<String>,
    granted: Vec<String>,
}

fn book(st: &AppState) -> std::sync::MutexGuard<'_, SlotBook> {
    let mut b = st.slot_waiters.lock().unwrap_or_else(|p| p.into_inner());
    b.waiting.retain(|id| still_waiting(st, id));
    // Once its turn runs, `running_workers` counts it instead.
    b.granted.retain(|id| still_waiting(st, id));
    b
}

/// A slot granted to a Council turn. It stays reserved until the turn has started (or its send
/// failed), so nothing else can take it in between.
pub(crate) struct Slot {
    st: Arc<AppState>,
    id: String,
}

impl Drop for Slot {
    fn drop(&mut self) {
        let unused = {
            let mut b = self.st.slot_waiters.lock().unwrap_or_else(|p| p.into_inner());
            match b.granted.iter().position(|x| x == &self.id) {
                Some(i) => {
                    b.granted.remove(i);
                    still_waiting(&self.st, &self.id)
                }
                None => false,
            }
        };
        // The turn didn't start (its send failed or was held), so no release will follow: hand
        // the slot to the next waiter or queued worker now.
        if unused {
            if let Ok(rt) = tokio::runtime::Handle::try_current() {
                let st = self.st.clone();
                rt.spawn(async move { super::queue::start_queued(&st, &st.sink()).await });
            }
        }
    }
}

/// Council's own turns (a commit request, a correction, a crash resume, a reviewer's reminder)
/// respect `max_workers`, but go ahead of new work. A turn that finds no free local slot waits
/// (in arrival order), the queue counts it as a reserved slot, and the next slot release runs it
/// before starting anything new (`run_waiting`). Returns the slot to hold until the turn starts,
/// or None to wait.
///
/// Checked and granted under the queue lock (held by a new start from its capacity check to its
/// registration) and the worker registry lock (held by queue registration's eligibility check),
/// so a grant and a new or queued start can't both take the last slot.
pub(super) async fn take_slot(st: &Arc<AppState>, sink: &Sink, t: &Thread) -> Option<Slot> {
    if t.cloud {
        // Cloud turns use no local slot; nothing to reserve.
        return Some(Slot { st: st.clone(), id: String::new() });
    }
    // The queue lock first: a new start checks capacity under it and keeps it until registered.
    let queue = st.queue_lock.lock().await;
    let registry = st.workers.lock().await;
    let max = st.settings().max_workers as usize;
    let running = coordinator::running_workers(st, Some(&t.id));
    let mut b = book(st);
    let granted = b.granted.iter().filter(|id| *id != &t.id).count();
    let ahead = b.waiting.iter().position(|id| id == &t.id).unwrap_or(b.waiting.len());
    if running + granted + ahead < max {
        b.waiting.retain(|id| id != &t.id);
        if !b.granted.contains(&t.id) {
            b.granted.push(t.id.clone());
        }
        return Some(Slot { st: st.clone(), id: t.id.clone() });
    }
    let first = !b.waiting.contains(&t.id);
    if first {
        b.waiting.push(t.id.clone());
    }
    drop(b);
    drop(registry);
    drop(queue);
    if first {
        super::note(st, sink, &t.id, "Every local worker slot is busy (max workers). Council's next step for this worker waits for the next free slot, ahead of new work.");
    }
    None
}

/// Local slots promised to Council turns, waiting or granted. New local work counts them as taken.
pub(crate) fn reserved_slots(st: &AppState) -> usize {
    let b = book(st);
    b.waiting.len() + b.granted.len()
}

/// Run waiting Council turns, oldest first, while local slots are free. Called on every slot
/// release and heartbeat pass, before the queue starts new work.
pub(crate) async fn run_waiting(st: &Arc<AppState>, sink: &Sink) {
    let mut tried = std::collections::HashSet::new();
    loop {
        let max = st.settings().max_workers as usize;
        let next = {
            let b = book(st);
            let busy = b.granted.len();
            b.waiting.iter().enumerate().find(|(_, id)| !tried.contains(*id)).map(|(i, id)| (i + busy, id.clone()))
        };
        let Some((ahead, id)) = next else { return };
        if !enabled(st) {
            let mut b = st.slot_waiters.lock().unwrap_or_else(|p| p.into_inner());
            b.waiting.clear();
            return;
        }
        if coordinator::running_workers(st, None) + ahead >= max {
            return;
        }
        tried.insert(id.clone());
        step(st, sink, &id).await;
        // A slot was free for it. If it's still waiting, its pass no longer needed the turn (or
        // failed for another reason, which the heartbeat reconcile retries): stop reserving.
        let mut b = book(st);
        let busy = b.granted.len();
        if let Some(i) = b.waiting.iter().position(|x| x == &id) {
            if coordinator::running_workers(st, None) + busy + i < max {
                b.waiting.remove(i);
            }
        }
    }
}

#[cfg(test)]
mod slot_tests {
    use super::*;
    use crate::backends::BackendKind;

    /// A granted slot counts until its turn starts, so a second turn (or new work) can't take it
    /// in between; a waiting turn reserves a slot too, oldest first.
    #[tokio::test]
    async fn a_granted_slot_stays_reserved_until_the_turn_starts() {
        let root = tempfile::tempdir().unwrap();
        let h = super::super::autopilot_tests::host(root.path(), &root.path().join("c.db"), &root.path().join("claude"));
        let st = h.st.clone();
        st.settings.write().unwrap().max_workers = 1;
        let account = st.store.add_account(BackendKind::Claude, "a", Some(&root.path().join("acct"))).unwrap();
        let project = st.store.create_project(&crate::store::ProjectInput { name: "P".into(), short: "p".into(), ..Default::default() }).unwrap();
        let idle = |title: &str| {
            let t = st.store.create_thread(&project.id, title, "task", "claude", &account.id, None, "read_only", "user").unwrap();
            st.store.set_thread_status(&t.id, "idle", None).unwrap();
            st.store.thread(&t.id).unwrap()
        };
        let (x, y) = (idle("X"), idle("Y"));
        let sink = st.sink();
        let slot = take_slot(&st, &sink, &x).await.expect("the free slot");
        assert!(take_slot(&st, &sink, &y).await.is_none(), "the slot granted to X is still reserved");
        assert_eq!(reserved_slots(&st), 2, "X granted, Y waiting");
        drop(slot);
        // X's send failed, so its slot is free again; Y is first in line.
        assert_eq!(reserved_slots(&st), 1);
        assert!(take_slot(&st, &sink, &x).await.is_none(), "Y waits ahead of X");
        let slot = take_slot(&st, &sink, &y).await.expect("Y's turn");
        st.store.set_thread_status(&y.id, "working", None).unwrap();
        drop(slot);
        assert_eq!(reserved_slots(&st), 1, "only X waits now; Y counts as running");
        st.store.set_thread_status(&y.id, "done", None).unwrap();
        assert!(take_slot(&st, &sink, &x).await.is_some());
    }

    /// A new start holds the queue lock from its capacity check to its registration. A grant
    /// waits for it, so the two can't both take the last slot.
    #[tokio::test]
    async fn a_grant_waits_for_a_new_start_in_progress() {
        let root = tempfile::tempdir().unwrap();
        let h = super::super::autopilot_tests::host(root.path(), &root.path().join("c.db"), &root.path().join("claude"));
        let st = h.st.clone();
        let account = st.store.add_account(BackendKind::Claude, "a", Some(&root.path().join("acct"))).unwrap();
        let project = st.store.create_project(&crate::store::ProjectInput { name: "P".into(), short: "p".into(), ..Default::default() }).unwrap();
        let x = st.store.create_thread(&project.id, "X", "task", "claude", &account.id, None, "read_only", "user").unwrap();
        st.store.set_thread_status(&x.id, "idle", None).unwrap();
        let x = st.store.thread(&x.id).unwrap();
        let starting = st.queue_lock.lock().await;
        let (st2, x2) = (st.clone(), x.clone());
        let grant = tokio::spawn(async move { take_slot(&st2, &st2.sink(), &x2).await.is_some() });
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(!grant.is_finished(), "no grant while a start holds the queue lock");
        drop(starting);
        assert!(grant.await.unwrap());
    }
}
