//! Pull requests that were open before Council added `cleared` by itself, or that missed it.
//!
//! The user wants these cleared too, so this looks at every worker's open pull request, also ones
//! from before autonomous handoffs were on. Being old earns nothing: the label goes on only while a
//! passing review, with the independent, critical and visual rules, covers the exact commit GitHub
//! has. For the others the coordinator is told once what is missing, and starts the reviews. Once
//! they pass, the next look clears the pull request.
//!
//! A commit is settled once. If somebody takes the label off again, it stays off.
use super::{autopilot, coordinator, note, publication, status, AppState, Sink};
use crate::github::{self, clearance, publication::Destination};
use crate::store::{now_ms, Thread};
use anyhow::{ensure, Context, Result};
use std::sync::Arc;

/// Pull requests read from GitHub in one heartbeat pass (every 30 seconds).
const PER_PASS: usize = 5;
/// When one that wasn't settled is read again. A new review is looked at right away.
const AGAIN_MS: i64 = 30 * 60_000;

/// The commit of the worker's latest review, or nothing.
fn reviewed(st: &AppState, t: &Thread) -> Result<String> {
    let items = st.store.items(&t.id, None)?;
    let review = items.iter().rev().find(|i| i.kind == "review");
    Ok(review.and_then(|i| i.data.as_ref()).and_then(|d| d["commit"].as_str()).unwrap_or_default().to_owned())
}

fn due(st: &AppState, key: String) -> bool {
    let now = now_ms();
    let mut polls = st.claude_polls.lock().unwrap_or_else(|p| p.into_inner());
    if polls.get(&key).is_some_and(|at| now - at < AGAIN_MS) {
        return false;
    }
    polls.insert(key, now);
    true
}

pub(super) async fn run(st: &Arc<AppState>, sink: &Sink) {
    let s = st.settings();
    // Council's own writes: only with handoffs on and without "Ask before changing GitHub".
    if !autopilot::enabled(st) || !s.github_enabled || s.github_confirm_writes {
        return;
    }
    let mut read = 0;
    for t in st.store.threads(None).unwrap_or_default() {
        if t.kind != "worker" || t.pr_url.is_none() || t.status == "queued" || status::RUNNING.contains(&t.status.as_str()) {
            continue;
        }
        let Ok(sha) = reviewed(st, &t) else { continue };
        if autopilot::closed(st, &t.id, &sha) || !due(st, format!("clear:{}:{sha}", t.id)) {
            continue;
        }
        match look(st, sink, &t).await {
            Ok(true) => autopilot::close(st, &t.id, &sha),
            Ok(false) => {}
            Err(e) => eprintln!("council: couldn't check the pull request of thread {} for `cleared`: {e:#}", t.number),
        }
        read += 1;
        if read == PER_PASS {
            return;
        }
    }
}

/// Look at one worker's pull request. True when it was merged or closed.
async fn look(st: &Arc<AppState>, sink: &Sink, t: &Thread) -> Result<bool> {
    let mut t = t.clone();
    github::reservation::verify(st, &mut t).await?;
    let repo = st.store.project(&t.project_id)?.github_repo.context("The project isn't on GitHub")?;
    let destination = Destination::for_worker(st, &t, &repo).await?;
    let url = destination.draft_url(t.pr_url.as_deref().unwrap_or_default())?;
    let repo = destination.canonical();
    let pr = clearance::look(st, repo, &url).await?;
    if !pr.open {
        return Ok(true);
    }
    let head = pr.head.as_str();
    // Settled for this commit only: one pushed later still needs its own review.
    if autopilot::settled(st, &t.id, head) {
        return Ok(false);
    }
    // Looked at again later: a repository can start to use the label, and a hold can end.
    if pr.held || !clearance::used(st, repo).await? {
        return Ok(false);
    }
    // Older versions of Council left their pull requests as drafts. One that somebody turned back
    // into a draft is on hold.
    if pr.draft && clearance::put_back_to_draft(st, repo, &url).await? {
        return Ok(false);
    }
    let missing = if crate::orchestration::archive::is_archived(&st.store.conn(), &t.id) {
        Err(anyhow::anyhow!("its worker is archived"))
    } else if destination.former().is_some() {
        Err(anyhow::anyhow!("its repository moved, which the user has to confirm through open_pr"))
    } else {
        publication::published(st, &t, head)
    };
    let approved = match missing {
        Ok(a) => a,
        // The label is on already: a merge of the main branch keeps it, or somebody else added it.
        Err(_) if pr.labelled => return Ok(false),
        // Work still under way is told about by its own reviews and corrections.
        Err(_) if t.status != "done" && autopilot::drives(st, &t) => return Ok(false),
        Err(e) => {
            let text = format!(
                "Pull request {url} of thread {} \"{}\" is open without `cleared`, so GitHub doesn't merge it: {e:#} Its current commit is {head}. If it should still merge, settle that: for a review, start one of that commit with spawn_worker and review_of, at most two such reviews at a time. Council adds the label by itself once everything has passed for that commit.",
                t.number, t.title,
            );
            autopilot::report_once(st, sink, &t, head, "not-cleared", &text)?;
            return Ok(false);
        }
    };
    let check = || {
        // Settled meanwhile: it was turned down, or somebody else cleared it.
        ensure!(!autopilot::settled(st, &t.id, head), "it was turned down meanwhile");
        approved.recheck(st, &t)
    };
    match publication::try_clear(st, &t, repo, &url, head, &check).await {
        Ok(clearance::Clearance::Added) => {
            let text = format!("Added `cleared` to {url}: its earlier review still covers its latest commit {head}. GitHub can merge it once its checks pass.");
            autopilot::settle(st, &t.id, head);
            note(st, sink, &t.id, &text);
            coordinator::note(st, sink, &t.project_id, format!("[Council] Thread {}: {text}", t.number)).await;
            Ok(false)
        }
        Ok(clearance::Clearance::Kept) => {
            autopilot::settle(st, &t.id, head);
            Ok(false)
        }
        Ok(clearance::Clearance::Unused) => Ok(false),
        Err(e) if autopilot::may_pass(&e) => Err(e),
        Err(e) => {
            autopilot::report_once(st, sink, &t, head, "clear-failed", &format!("Couldn't clear {url} for merging: {e:#}."))?;
            Ok(false)
        }
    }
}
