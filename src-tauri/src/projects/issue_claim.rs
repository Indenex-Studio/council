//! An issue on GitHub is claimed while somebody works on it, and no longer.
//!
//! Council used to claim an issue when it created the worker. One that then waited in the queue, or
//! was replaced before its turn, left an issue that looked taken with nothing behind it. Now the
//! claim goes out once the worker has started, and is taken back when the worker is removed, or
//! marked as not needed, without a pull request.
use super::{note, AppState, Sink, Thread};
use crate::github;
use crate::store::{now_ms, Item};
use anyhow::{Context, Result};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// Of the worker's notes, these say where its claim stands. Older versions wrote the first and the
/// third ones too, so their claims are known as well.
const CLAIMED: &str = "Claimed issue #";
const FAILED: &str = "Couldn't claim issue #";
const BY_USER: &str = "Released issue #";
/// Unlike the user's release, this one ends when the worker starts again.
const BY_COUNCIL: &str = "Council released issue #";

/// Goes with a thread that may be gone already, so it is kept apart from the thread.
const LEAVING: &str = "issue-release";
/// GitHub couldn't be asked all this time: somebody has long noticed the issue.
const GIVE_UP_MS: i64 = 7 * 24 * 60 * 60_000;

/// One claim or release at a time: a release must see a claim that is on its way.
static WRITES: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(Debug, Serialize, Deserialize)]
struct Leaving {
    project: String,
    repo: String,
    issue: i64,
    branch: String,
    backend: String,
    why: String,
    /// The claim broke off, so its labels may be there without its comment.
    partly: bool,
}

/// The newest of those notes.
fn standing(st: &AppState, thread: &str) -> Result<Option<Item>> {
    Ok(st.store.items_of(thread, "system")?.into_iter().rev()
        .find(|i| [CLAIMED, FAILED, BY_USER, BY_COUNCIL].iter().any(|p| i.text.starts_with(p))))
}

fn says(at: &Option<Item>, what: &str) -> bool {
    at.as_ref().is_some_and(|i| i.text.starts_with(what))
}

/// The worker has started: claim its issue, unless it did so before or the user released it.
pub(super) fn started(st: &Arc<AppState>, sink: &Sink, t: &Thread) {
    let (Some(issue), Some(_), true) = (t.issue, &t.branch, t.kind == "worker" && st.settings().github_enabled) else { return };
    let (st, sink, id) = (st.clone(), sink.clone(), t.id.clone());
    tokio::spawn(async move {
        if let Err(e) = claim(&st, &sink, &id, issue).await {
            eprintln!("council: couldn't claim issue #{issue}: {e:#}");
        }
    });
}

async fn claim(st: &Arc<AppState>, sink: &Sink, id: &str, issue: i64) -> Result<()> {
    let _one = WRITES.lock().await;
    // As it is now: it may be gone, or have been claimed by an earlier start.
    let t = st.store.thread(id)?;
    // Its work goes on, whatever was to be taken back.
    forget(st, id)?;
    let before = standing(st, id)?;
    if says(&before, CLAIMED) || says(&before, BY_USER) {
        return Ok(());
    }
    let Some(repo) = st.store.project(&t.project_id)?.github_repo else { return Ok(()) };
    let branch = t.branch.as_deref().context("Missing branch")?;
    let done = github::claim(st, &repo, issue, &t.backend, branch, &t.title, || st.store.check_worker_target(&t, Some(&repo))).await;
    if done.is_err() && st.store.thread(id).is_err() {
        // Removed in the middle of it, which its removal couldn't know.
        return leave(st, &t, &repo, issue, "Its worker was removed.", true);
    }
    note(st, sink, id, &match done {
        Ok(()) => format!("{CLAIMED}{issue} on GitHub (labels claimed and lane: {}, assigned to you, CLAIM comment).", t.backend),
        Err(e) => format!("{FAILED}{issue} on GitHub: {e:#}"),
    });
    Ok(())
}

/// What [`released`] needs to know, read while the worker's record and checkout still exist.
pub(super) fn held(st: &AppState, t: &Thread) -> Result<Option<(String, i64, bool)>> {
    let (Some(issue), None, true) = (t.issue, &t.pr_url, t.kind == "worker" && st.settings().github_enabled) else { return Ok(None) };
    let now = standing(st, &t.id)?;
    let partly = says(&now, FAILED);
    // One that started and whose claim is still on its way has no note yet.
    if !partly && !says(&now, CLAIMED) && (now.is_some() || t.generation == 0) {
        return Ok(None);
    }
    Ok(st.store.project(&t.project_id)?.github_repo.map(|repo| (repo, issue, partly)))
}

/// The worker on a claimed issue is gone for good, with no pull request: take the claim back. The
/// heartbeat does so, and tries again while GitHub can't be reached.
pub(super) fn released(st: &AppState, t: &Thread, held: Option<(String, i64, bool)>, why: &str) -> Result<()> {
    match held {
        Some((repo, issue, partly)) => leave(st, t, &repo, issue, why, partly),
        None => Ok(()),
    }
}

/// The same for a worker that stays on record because its work isn't needed any more.
pub(crate) fn not_needed(st: &AppState, t: &Thread) -> Result<()> {
    released(st, t, held(st, t)?, "This work isn't needed any more.")
}

fn leave(st: &AppState, t: &Thread, repo: &str, issue: i64, why: &str, partly: bool) -> Result<()> {
    let left = Leaving {
        project: t.project_id.clone(), repo: repo.into(), issue, branch: t.branch.clone().unwrap_or_default(),
        backend: t.backend.clone(), why: why.into(), partly,
    };
    let c = st.store.conn();
    super::autopilot::init(&c)?;
    c.execute(
        "INSERT OR REPLACE INTO autopilot_actions(thread_id,sha,action,detail,created_at,completed) VALUES(?1,'',?2,?3,?4,1)",
        params![t.id, LEAVING, serde_json::to_string(&left)?, now_ms()],
    )?;
    Ok(())
}

fn forget(st: &AppState, thread: &str) -> Result<()> {
    let c = st.store.conn();
    super::autopilot::init(&c)?;
    c.execute("DELETE FROM autopilot_actions WHERE thread_id=?1 AND sha='' AND action=?2", params![thread, LEAVING])?;
    Ok(())
}

fn leaving(st: &AppState) -> Result<Vec<(String, Leaving, i64)>> {
    let c = st.store.conn();
    super::autopilot::init(&c)?;
    let mut q = c.prepare("SELECT thread_id,detail,created_at FROM autopilot_actions WHERE sha='' AND action=?1 ORDER BY rowid")?;
    let rows = q.query_map([LEAVING], |r| Ok((r.get(0)?, r.get::<_, String>(1)?, r.get(2)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows.into_iter().filter_map(|(id, detail, at)| Some((id, serde_json::from_str(&detail).ok()?, at))).collect())
}

/// Whose the issue is, by the newest claim or release among its comments.
fn claimant(issue: &github::Issue) -> Option<&str> {
    let last = issue.comments.iter().rev().map(|c| c.body.trim_start()).find(|b| b.starts_with("CLAIM ") || b.starts_with("RELEASE "))?;
    last.strip_prefix("CLAIM ")?.split_whitespace().find_map(|w| w.strip_prefix("branch:"))
}

pub(super) async fn run(st: &Arc<AppState>, sink: &Sink) {
    if !st.settings().github_enabled {
        return;
    }
    for (id, left, at) in leaving(st).unwrap_or_default() {
        if super::pause::is(st, &left.project) || !super::clear_sweep::due(st, format!("release:{id}:{at}")) {
            continue;
        }
        let _one = WRITES.lock().await;
        // Started again meanwhile, which needs the claim.
        if !leaving(st).is_ok_and(|l| l.iter().any(|(other, _, when)| *other == id && *when == at)) {
            continue;
        }
        match take_back(st, &left).await {
            Ok(done) => {
                if done && st.store.thread(&id).is_ok() {
                    note(st, sink, &id, &format!("{BY_COUNCIL}{} on GitHub. {}", left.issue, left.why));
                }
            }
            Err(e) if now_ms() - at < GIVE_UP_MS => {
                eprintln!("council: couldn't release issue #{}: {e:#}", left.issue);
                continue;
            }
            Err(e) => eprintln!("council: gave up releasing issue #{}: {e:#}", left.issue),
        }
        if let Err(e) = forget(st, &id) {
            eprintln!("council: couldn't settle the release of issue #{}: {e:#}", left.issue);
        }
    }
}

/// Whether there was a claim of this worker to take back. Anybody else's stays.
async fn take_back(st: &AppState, left: &Leaving) -> Result<bool> {
    let issue = github::issue(st, &left.repo, left.issue).await?;
    if !issue.state.eq_ignore_ascii_case("open") {
        return Ok(false);
    }
    let has = |label: &str| issue.labels.iter().any(|l| l.eq_ignore_ascii_case(label));
    let own = match claimant(&issue) {
        Some(branch) => branch == left.branch,
        None => left.partly && has("claimed") && has(&github::lane_label(&left.backend)),
    };
    if !own {
        return Ok(false);
    }
    github::release(st, &left.repo, left.issue, &left.backend, &left.why, || github::enabled(st)).await?;
    Ok(true)
}
