//! What a worker was told about failed reviews, and what it still has to be told.
//!
//! One correction goes out per commit (`correct` in `autopilot_actions`) and names in its detail what
//! it was for ([`Cause`]) and what it carried. A finding that is recorded afterwards gets a step of its own, `correct:<finding>` at the
//! commit it was found at, so it reaches the owner exactly once and is no correction of its own. A
//! failure that arrives when the work is already done opens nothing: the coordinator and the user
//! hear of it once.
use super::{autopilot::{self, Claimed}, coordinator, delivery, git, Sink};
use crate::{state::AppState, store::{now_ms, Thread}};
use anyhow::{Context, Result};
use rusqlite::{params, Connection};
use serde_json::json;
use std::{path::Path, sync::Arc};

const LATE: &str = "correct:";
const AFTER_DONE: &str = "failed-after-done:";

/// A finding the worker has to correct: a numbered one for work with one owner, otherwise a failed review.
#[derive(Debug, Clone)]
pub(super) struct Found {
    pub id: String,
    pub sha: String,
    pub text: String,
    at: i64,
    /// Found in a recheck, though no correction caused it.
    missed: bool,
}

/// Why a correction goes out. Only a round that corrects reported findings uses up the limit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Cause {
    /// Reported findings, or what a correction broke.
    Finding,
    /// Only defects that the earlier reviews didn't see.
    Missed,
    /// The commit differs from the one corrected last only by taking in the base branch.
    Base,
}

impl Cause {
    pub fn word(self) -> &'static str {
        match self { Cause::Finding => "finding", Cause::Missed => "missed", Cause::Base => "base" }
    }

    /// What this correction was for. One that an older version sent says nothing and counts.
    pub fn of(step: &Claimed) -> Self {
        Self::written(step).unwrap_or(Cause::Finding)
    }

    fn written(step: &Claimed) -> Option<Self> {
        let (word, _) = step.detail.as_deref()?.split_once(": ")?;
        [Cause::Finding, Cause::Missed, Cause::Base].into_iter().find(|c| c.word() == word)
    }
}

/// What the next correction of this commit is for. One that was claimed and cut off goes out for the
/// reason that is written down with it.
pub(super) async fn cause(st: &AppState, t: &Thread, head: &str) -> Result<Cause> {
    let done = autopilot::history(st, &t.id)?;
    if let Some(cause) = done.iter().find(|c| c.action == "correct" && c.sha == head).and_then(Cause::written) {
        return Ok(cause);
    }
    let since = super::reopen::since(&done).unwrap_or(0);
    let Some(last) = done.iter().filter(|c| c.action == "correct" && c.completed && c.sha != head && c.created_at > since).max_by_key(|c| c.created_at) else {
        return Ok(Cause::Finding);
    };
    if only_took_in_base(st, t, &last.sha, head).await? {
        return Ok(Cause::Base);
    }
    let found = open(st, t, head)?;
    // Once the owner was told of it, it is a reported finding like any other.
    let sent = |f: &Found| done.iter().any(|c| c.action == "correct" && c.sha != head && carried(c, f) || c.action.strip_prefix(LATE) == Some(f.id.as_str()));
    Ok(if !found.is_empty() && found.iter().all(|f| f.missed && !sent(f)) { Cause::Missed } else { Cause::Finding })
}

/// Merges that are followed back from the head. More than these, and the round simply counts.
const MERGES: usize = 5;

/// Whether everything from `from` to `head` is a merge of the base branch. What can't be read counts
/// as a correction, but while GitHub is away nobody knows yet: that is an error, and the next pass looks again.
async fn only_took_in_base(st: &AppState, t: &Thread, from: &str, head: &str) -> Result<bool> {
    let mut at = head.to_string();
    for _ in 0..MERGES {
        let parents = match parents(st, t, &at).await {
            Ok(parents) => parents,
            Err(e) if t.cloud && autopilot::may_pass(&e) => return Err(e),
            Err(_) => return Ok(false),
        };
        let [first, others @ ..] = parents.as_slice() else { return Ok(false) };
        if others.is_empty() {
            return Ok(false);
        }
        for other in others {
            if !in_base(st, t, other).await? {
                return Ok(false);
            }
        }
        if first == from {
            return Ok(true);
        }
        at = first.clone();
    }
    Ok(false)
}

async fn parents(st: &AppState, t: &Thread, sha: &str) -> Result<Vec<String>> {
    let text = if t.cloud {
        let repo = st.store.project(&t.project_id)?.github_repo.context("Missing cloud repository")?;
        crate::github::gh(st, &["api", &format!("repos/{repo}/commits/{sha}"), "-q", "[.parents[].sha] | join(\" \")"].map(String::from)).await?
    } else {
        let wt = t.worktree_path.clone().context("Missing worktree")?;
        git::git(Path::new(&wt), &["show", "-s", "--format=%P", sha])?
    };
    Ok(text.split_whitespace().map(String::from).collect())
}

async fn in_base(st: &AppState, t: &Thread, sha: &str) -> Result<bool> {
    let Some(base) = t.base.as_deref() else { return Ok(false) };
    if t.cloud {
        let Ok(Some(repo)) = st.store.project(&t.project_id).map(|p| p.github_repo) else { return Ok(false) };
        let ahead = crate::github::gh(st, &["api", &format!("repos/{repo}/compare/{base}...{sha}"), "-q", ".ahead_by"].map(String::from)).await;
        return match ahead {
            Ok(n) => Ok(n.trim() == "0"),
            Err(e) if autopilot::may_pass(&e) => Err(e),
            Err(_) => Ok(false),
        };
    }
    let Some(wt) = t.worktree_path.as_deref() else { return Ok(false) };
    let branch = st.store.project(&t.project_id).ok().and_then(|p| p.base_branch).unwrap_or_else(|| "main".into());
    Ok([base.to_string(), branch.clone(), format!("origin/{branch}")].iter()
        .any(|b| git::git(Path::new(wt), &["merge-base", "--is-ancestor", sha, b]).is_ok()))
}

impl Found {
    /// One of the work's F numbers rather than a whole review.
    pub(super) fn numbered(&self) -> bool {
        self.id.starts_with('F')
    }
}

/// What failed this work and isn't settled.
pub(super) fn open(st: &AppState, t: &Thread, sha: &str) -> Result<Vec<Found>> {
    if delivery::enrolled(&st.store, &t.id)? {
        let at = delivery::found_at(&st.store, &t.id)?;
        let numbered: Vec<Found> = delivery::findings(&st.store, &t.id)?.into_iter().filter(|f| f.open())
            .map(|f| Found { id: f.id(), missed: matches!(f.origin.as_str(), "missed" | "gate"), text: f.text(), at: at.get(&f.number).copied().unwrap_or(0), sha: f.sha }).collect();
        if !numbered.is_empty() {
            return Ok(numbered);
        }
    }
    let mut latest: Vec<(String, bool, Found)> = vec![];
    for i in st.store.items_of(&t.id, "review")? {
        let Some(v) = autopilot::verdict(&i).filter(|v| v.sha == sha) else { continue };
        latest.retain(|(by, ..)| *by != v.by_thread);
        latest.push((v.by_thread, v.passed, Found { id: format!("review-{}", &i.id[..8.min(i.id.len())]), sha: v.sha, text: v.summary, at: i.created_at, missed: false }));
    }
    Ok(latest.into_iter().filter(|(_, passed, _)| !passed).map(|(.., f)| f).collect())
}

/// What a correction is for and what it carries, as its step's detail.
pub(super) fn carries(cause: Cause, found: &[Found]) -> String {
    format!("{}: {}", cause.word(), found.iter().map(|f| f.id.as_str()).collect::<Vec<_>>().join(", "))
}

fn carried(step: &Claimed, f: &Found) -> bool {
    match &step.detail {
        Some(d) => d.split(|c: char| !c.is_ascii_alphanumeric() && c != '-').any(|id| id == f.id),
        // Sent by an older version, which didn't write down what it sent.
        None => f.at <= step.created_at,
    }
}

/// Findings recorded after the correction for their commit went out, which nobody has sent since.
/// `settled`: no review of `head` is at work and none has given a verdict on it. Otherwise that
/// review answers what was found before, and its own correction carries what is left.
pub(super) fn late(st: &AppState, t: &Thread, head: &str, settled: bool) -> Result<Vec<Found>> {
    let done = autopilot::history(st, &t.id)?;
    let since = super::reopen::since(&done).unwrap_or(0);
    let now = now_ms();
    let at_head = done.iter().find(|c| c.action == "correct" && c.sha == head && c.completed);
    let last = || done.iter().filter(|c| c.action == "correct" && c.completed && c.created_at > since).max_by_key(|c| c.created_at);
    let Some(sent) = at_head.or_else(|| settled.then(last).flatten()) else { return Ok(vec![]) };
    Ok(open(st, t, &sent.sha)?.into_iter()
        .filter(|f| f.sha == sent.sha && !carried(sent, f))
        .filter(|f| !done.iter().any(|c| c.sha == f.sha && c.action.strip_prefix(LATE) == Some(f.id.as_str()) && c.live(now)))
        .collect())
}

/// When the worker was last told what is wrong with this commit.
pub(super) fn told_at(st: &AppState, thread: &str, head: &str) -> Option<i64> {
    autopilot::history(st, thread).ok()?.iter()
        .filter(|c| c.completed && c.sha == head && (c.action == "correct" || c.action.starts_with(LATE)))
        .map(|c| c.created_at).max()
}

/// Send them to the owner. True when this pass has nothing else to do for the worker.
pub(super) async fn send_late(st: &Arc<AppState>, sink: &Sink, t: &Thread, head: &str, settled: bool) -> Result<bool> {
    if late(st, t, head, settled)?.is_empty() {
        return Ok(false);
    }
    if let Err(e) = autopilot::correction_route(st, t) {
        autopilot::escalate(st, sink, t, head, &format!("findings that came after its correction can't be sent: {e:#}")).await?;
        return Ok(true);
    }
    let Some(_slot) = autopilot::take_slot(st, sink, t).await else { return Ok(true) };
    // Each finding is claimed by itself: another pass may be sending some of them right now.
    let mut mine = vec![];
    for f in late(st, t, head, settled)? {
        if autopilot::claim(st, &t.id, &f.sha, &format!("{LATE}{}", f.id), None)? {
            // Taken over from a pass that an exit cut off after its message was stored.
            if already_sent(st, t, &f)? {
                autopilot::complete(st, &t.id, &f.sha, &format!("{LATE}{}", f.id));
            } else {
                mine.push(f);
            }
        }
    }
    let Some(first) = mine.first() else { return Ok(true) };
    let short = &first.sha[..8.min(first.sha.len())];
    let mut text = format!("{LATE_WORDS} {short}, after you were sent the correction for it. This belongs to the same correction. Fix the cause of each finding below and show its acceptance test passing, unless your newest commit already does, and change nothing else. Then hand in as before.\n");
    for f in &mine {
        text.push_str(&format!("\n- {}", f.text));
    }
    let each = |f: fn(&AppState, &str, &str, &str)| mine.iter().for_each(|m| f(st, &t.id, &m.sha, &format!("{LATE}{}", m.id)));
    autopilot::send_step(st, sink, &t.id, &text, || each(autopilot::release)).await?;
    each(autopilot::complete);
    delivery::log(&st.store, &t.id, "supplement", Some(&first.sha), json!({"findings": mine.iter().map(|f| &f.id).collect::<Vec<_>>()}));
    coordinator::note(st, sink, &t.project_id, format!("[Council] Another review failed thread {} \"{}\" at {short} after its correction had gone out. Council sent the owner what it found.", t.number, t.title)).await;
    Ok(true)
}

const LATE_WORDS: &str = "Another independent review failed your commit";

fn already_sent(st: &AppState, t: &Thread, f: &Found) -> Result<bool> {
    Ok(st.store.items(&t.id, None)?.iter().any(|i| i.kind == "user" && i.label == "Council" && i.text.starts_with(LATE_WORDS) && i.text.contains(&f.text)
        && !matches!(i.status.as_deref(), Some("failed" | "cloud_rejected"))))
}

/// A failed verdict is being stored: when its work is done, leave the step that tells somebody in
/// the same transaction. Every pass looks for it ([`report_after_done`]), also after a restart.
pub(crate) fn mark_after_done(c: &Connection, thread: &str, sha: &str, item: &str) -> Result<()> {
    autopilot::init(c)?;
    c.execute(
        "INSERT OR IGNORE INTO autopilot_actions(thread_id,sha,action,created_at,completed)
         SELECT id,?2,?3,?4,0 FROM threads WHERE id=?1 AND status='done'",
        params![thread, sha, format!("{AFTER_DONE}{item}"), now_ms()],
    )?;
    Ok(())
}

/// Failures of work that was already done: nothing starts for that by itself, so the coordinator and
/// the user hear of each once. Work that was opened again meanwhile gets an ordinary correction.
pub(crate) fn report_after_done(st: &AppState, sink: &Sink) {
    if let Err(e) = report(st, sink) {
        // The step stays, so the next pass says it.
        eprintln!("council: couldn't report a failed review of finished work: {e:#}");
    }
}

fn report(st: &AppState, sink: &Sink) -> Result<()> {
    let waiting: Vec<(String, String, String)> = {
        let c = st.store.conn();
        autopilot::init(&c)?;
        let mut q = c.prepare("SELECT thread_id,sha,action FROM autopilot_actions WHERE completed=0 AND action LIKE 'failed-after-done:%' ORDER BY rowid")?;
        let rows = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<_>>()?;
        rows
    };
    for (thread, sha, action) in waiting {
        // Deleted since: nobody has to decide anything about it, and it mustn't hold up the rest.
        let Ok(t) = st.store.thread(&thread) else { continue };
        if super::pause::is(st, &t.project_id) {
            continue;
        }
        if t.status == "done" {
            let Ok(i) = st.store.item(action.trim_start_matches(AFTER_DONE)) else { continue };
            let how = if t.cloud { "message_worker opens it again on its own branch" } else { "start a worker on its branch with spawn_worker and start_from_branch" };
            let text = format!("{} failed thread {} \"{}\" at {} after the work was done, so nobody is correcting it. It isn't published while that failure stands. Decide how to go on: to correct it, {how}. The review said: {}", i.label, t.number, t.title, &sha[..8.min(sha.len())], i.text);
            if autopilot::report_once(st, sink, &t, &sha, &format!("after-done:{}", i.id), &text)? {
                coordinator::notify_desktop(st, "Finished work failed a review", &text);
            }
        }
        autopilot::complete(st, &t.id, &sha, &action);
    }
    Ok(())
}

/// Whether somebody has to decide about a failure that came after the work was done.
pub(super) fn failed_after_done(steps: &[Claimed]) -> bool {
    let since = super::reopen::since(steps).unwrap_or(0);
    steps.iter().any(|c| c.action.starts_with(AFTER_DONE) && c.created_at > since)
}
