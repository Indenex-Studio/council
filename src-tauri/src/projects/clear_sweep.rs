//! Pull requests that were open before Council added `cleared` by itself, or that missed it.
//!
//! The user wants these cleared too, so this looks at every worker's open pull request, also ones
//! from before autonomous handoffs were on. Being old earns nothing: the label goes on only while a
//! passing review, with the independent, critical and visual rules, covers the exact commit GitHub
//! has, and its worker was asked for nothing since. For the others the coordinator is told once what is missing, and starts the reviews. Once
//! they pass, the next look clears the pull request.
//!
//! It also clears the commits that had to wait because the repository's robot refuses the label on one
//! that was pushed minutes ago (`autopilot::ClearWait`).
//!
//! A commit is settled once. If somebody takes the label off again, it stays off.
use super::autopilot::ClearWait;
use super::{autopilot, auto_publish, coordinator, git, instructions, note, player_reports, publication, status, web_watch, AppState, Sink};
use crate::github::{self, clearance, publication::Destination};
use crate::store::{now_ms, Item, Thread};
use anyhow::{ensure, Context, Result};
use std::{path::Path, sync::Arc};

/// Pull requests read from GitHub in one heartbeat pass (every 30 seconds).
const PER_PASS: usize = 5;
/// When one that wasn't settled is read again. A new review or sign-off is looked at right away.
const AGAIN_MS: i64 = 30 * 60_000;
/// When a fix that waits for the user's yes is looked at again.
const HELD_MS: i64 = 2 * 60_000;

/// The same for a commit whose wait for the repository's robot is over.
const WAITED_MS: i64 = 2 * 60_000;
/// By then such a commit should have been cleared.
const OVERDUE_MS: i64 = 10 * 60_000;

/// The worker's latest evidence, and the commit of its latest review.
pub(super) fn reviewed(st: &AppState, t: &Thread) -> Result<(String, String)> {
    // Asked about every worker on each pass, so never from the whole timeline.
    let review = st.store.newest_of(&t.id, "review")?;
    let sha = review.as_ref().and_then(|i| i.data.as_ref()).and_then(|d| d["commit"].as_str()).unwrap_or_default();
    let signoff = st.store.newest_of(&t.id, "signoff")?;
    let id = |i: &Option<Item>| i.as_ref().map(|i| i.id.clone()).unwrap_or_default();
    Ok((format!("{}:{}", id(&review), id(&signoff)), sha.to_owned()))
}

/// A worker that was asked for more after its latest review is about to replace that commit, or has
/// just done so. Its older pass no longer says that this commit is what the user wants merged.
pub(super) fn asked_for_more(st: &AppState, t: &Thread) -> Result<()> {
    asked_since(st, t, None)
}

/// `decided`: when it was settled that this commit should merge, if that was later than its review.
fn asked_since(st: &AppState, t: &Thread, decided: Option<i64>) -> Result<()> {
    ensure!(!super::reopen::under_way(st, &t.id)?, "its worker is being opened again for more work.");
    let items = st.store.items(&t.id, None)?;
    let review = items.iter().rposition(|i| i.kind == "review").context("No review yet")?;
    let sent = items[review..].iter().any(|i| i.kind == "user" && i.status.as_deref() != Some("failed") && decided.is_none_or(|at| i.created_at >= at))
        || autopilot::last_message(&st.store, &t.id)?.is_some_and(|at| decided.map_or(at > items[review].created_at, |d| at >= d))
        || instructions::waiting(&st.store, &t.id)?;
    ensure!(!sent, "its worker was sent a message after its latest review, so that review may not cover what was asked for.");
    Ok(())
}

/// A newer thread that replaces or continues this work, and that nobody knew of when they decided to clear it.
fn replaced(st: &AppState, t: &Thread, waited: Option<&ClearWait>) -> Result<Option<Thread>> {
    Ok(web_watch::successor(&st.store, t)?.filter(|next| waited.is_none_or(|w| w.successor.as_ref() != Some(&next.id))))
}

/// Why a commit that waited for the repository's robot isn't cleared by itself after all, for the
/// coordinator's list of workers. `head` is what GitHub has now.
pub(super) fn wait_blocked(st: &AppState, t: &Thread, sha: &str, head: &str, wait: &ClearWait) -> Option<String> {
    if head != sha {
        return Some(format!("the pull request is at another commit now, {head}, which needs its own review"));
    }
    if let Err(e) = asked_since(st, t, Some(wait.at)) {
        return Some(format!("{e:#}"));
    }
    if let Some(why) = auto_publish::held(st, &t.id) {
        return Some(format!("it is on hold ({why})"));
    }
    if wait.unattended && !allowed(st) {
        return Some("Council may no longer change GitHub by itself. Call open_pr if it should merge".into());
    }
    match replaced(st, t, Some(wait)) {
        Ok(None) => {}
        Ok(Some(next)) => return Some(format!("thread {} \"{}\" replaces or continues it. Call open_pr if it should still merge on its own, or hold_pr if not", next.number, next.title)),
        Err(e) => return Some(format!("Council couldn't check for newer work ({e:#})")),
    }
    if !wait.by_user && super::pause::is(st, &t.project_id) {
        return Some("the project is paused. Council adds the label after the resume, without a new review".into());
    }
    if at_work(st, t) {
        return Some("its worker is at work. Council looks again when that ends".into());
    }
    // Something else, such as GitHub being away or a failed check, which that thread tells of.
    (now_ms() - wait.until > OVERDUE_MS).then(|| "the wait is over and it still isn't cleared. Council goes on trying; read that thread's latest notes for the reason".into())
}

/// The worker's checkout, if it is still there, has nothing that isn't at `head`.
pub(super) fn checkout_at(t: &Thread, head: &str) -> Result<()> {
    if t.cloud {
        return Ok(());
    }
    let Some(path) = t.worktree_path.as_deref().map(Path::new) else { return Ok(()) };
    ensure!(path.is_absolute(), "its checkout is on a device, where Council can't see whether it has newer work.");
    // Cleaned up since. A `.git` that can't be read is an error instead.
    if !path.join(".git").try_exists()? {
        return Ok(());
    }
    let local = publication::local_head(t)?;
    ensure!(local == head, "its worker's checkout is at another commit, {local}.");
    ensure!(!git::has_uncommitted_work(path)?, "its worker's checkout has uncommitted changes.");
    Ok(())
}

/// A Claude web session keeps the status `cloud_pending` while it works and after it.
pub(super) fn at_work(st: &AppState, t: &Thread) -> bool {
    t.status == "queued"
        || status::RUNNING.contains(&t.status.as_str())
        || t.status == "cloud_pending" && autopilot::web_session_active(&st.store, t).unwrap_or(true)
}

pub(super) fn due(st: &AppState, key: String) -> bool {
    due_every(st, key, AGAIN_MS)
}

pub(super) fn due_every(st: &AppState, key: String, every: i64) -> bool {
    let now = now_ms();
    let mut polls = st.claude_polls.lock().unwrap_or_else(|p| p.into_inner());
    if polls.get(&key).is_some_and(|at| now - at < every) {
        return false;
    }
    polls.insert(key, now);
    true
}

/// Council's own writes: only with handoffs on and without "Ask before changing GitHub".
pub(super) fn allowed(st: &AppState) -> bool {
    let s = st.settings();
    autopilot::enabled(st) && s.github_enabled && !s.github_confirm_writes
}

pub(super) async fn run(st: &Arc<AppState>, sink: &Sink) {
    if !st.settings().github_enabled {
        return;
    }
    let may_clear = allowed(st);
    let mut read = 0;
    for t in st.store.threads(None).unwrap_or_default() {
        let Some(url) = t.pr_url.as_deref().filter(|_| t.kind == "worker") else { continue };
        let Ok((evidence, sha)) = reviewed(st, &t) else { continue };
        if autopilot::closed(st, &t.id, &sha) {
            continue;
        }
        // A fix that waits for the user's yes doesn't keep the label, also while its worker is busy.
        if player_reports::ensure_may_merge(st, &t).is_err() && due_every(st, format!("uncleared:{}", t.id), HELD_MS) {
            let repo = url.strip_prefix("https://github.com/").and_then(|r| r.split_once("/pull/")).map(|(r, _)| r).unwrap_or_default();
            match player_reports::keep_uncleared(st, sink, &t, repo, url).await {
                Ok(Some(_)) => {}
                Ok(None) => autopilot::close(st, &t.id, &sha),
                Err(e) => eprintln!("council: couldn't check that the pull request of thread {} isn't cleared: {e:#}", t.number),
            }
            read += 1;
            if read == PER_PASS {
                return;
            }
        }
        let waited = autopilot::clear_wait(st, &t.id, &sha);
        if waited.as_ref().is_some_and(|w| now_ms() < w.until) {
            continue;
        }
        if !(may_clear || waited.as_ref().is_some_and(|w| !w.unattended)) || at_work(st, &t) || auto_publish::held(st, &t.id).is_some() || (super::pause::is(st, &t.project_id) && !waited.as_ref().is_some_and(|w| w.by_user)) {
            continue;
        }
        let due = match &waited {
            // Something else may keep it from being cleared for long.
            Some(w) => due_every(st, format!("clear-wait:{}:{sha}", t.id), if now_ms() - w.until < AGAIN_MS { WAITED_MS } else { AGAIN_MS }),
            None => due(st, format!("clear:{}:{evidence}{}", t.id, player_reports::ok_key(st, &t))),
        };
        if !due {
            continue;
        }
        match look(st, sink, &t, waited.as_ref()).await {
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

/// Look at one worker's pull request. True when it was merged or closed. `waited`: its reviewed
/// commit was to be cleared before, and only had to wait for the repository's robot.
async fn look(st: &Arc<AppState>, sink: &Sink, t: &Thread, waited: Option<&ClearWait>) -> Result<bool> {
    let now = now_ms();
    let decided = waited.map(|w| w.at);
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
        // Somebody took the label off. That may have been a hold that has since ended, and nobody
        // else would notice that the pull request waits for good.
        let gone = !pr.labelled && !pr.held && !pr.draft && !autopilot::turned_down(st, &t.id, head) && !crate::orchestration::archive::is_archived(&st.store.conn(), &t.id);
        if gone {
            let text = format!(
                "Somebody took `cleared` off {url} of thread {} \"{}\" after Council had cleared its commit {head}, so GitHub doesn't merge it. That is a hold, so leave it off. Look for the reason in the pull request's comments and pass it on to the user. Only when the comments say that the hold is over, or the user says so, call hold_pr with hold=false for that thread: Council then clears it again without a new review. If there is no comment, ask the user.",
                t.number, t.title,
            );
            autopilot::report_once(st, sink, &t, head, "label-taken-off", &text)?;
        }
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
    // Archiving finished work while it waits doesn't take back that it should merge.
    let missing = if waited.is_none() && crate::orchestration::archive::is_archived(&st.store.conn(), &t.id) {
        Err(anyhow::anyhow!("its worker is archived"))
    } else if destination.former().is_some() {
        Err(anyhow::anyhow!("its repository moved, which the user has to confirm through open_pr"))
    } else {
        checkout_at(&t, head).and_then(|_| publication::published(st, &t, head))
    };
    let lacks = |step: &str, e: anyhow::Error| -> Result<bool> {
        let text = format!(
            "Pull request {url} of thread {} \"{}\" is open without `cleared`, so GitHub doesn't merge it: {e:#} Its current commit is {head}. If it should still merge, settle that: for a review, start one of that commit with spawn_worker and review_of, at most two such reviews at a time. Council adds the label by itself once everything has passed for that commit.",
            t.number, t.title,
        );
        autopilot::report_once(st, sink, &t, head, step, &text)?;
        Ok(false)
    };
    let approved = match missing {
        Ok(a) => a,
        // The label is on already: a merge of the main branch keeps it, or somebody else added it.
        Err(_) if pr.labelled => return Ok(false),
        // Work still under way is told about by its own reviews and corrections.
        Err(_) if t.status != "done" && autopilot::drives(st, &t) => return Ok(false),
        Err(e) => return lacks("not-cleared", e),
    };
    // Handoffs don't review an unchanged commit again, so this is told about for their workers too.
    if let Err(e) = asked_since(st, &t, decided) {
        return if pr.labelled { Ok(false) } else { lacks("not-cleared:asked", e) };
    }
    if let Some(next) = replaced(st, &t, waited)?.filter(|_| !pr.labelled) {
        let text = format!(
            "Pull request {url} of thread {} \"{}\" passed review at {head}, but thread {} \"{}\" replaces or continues it, so Council doesn't clear it for merging by itself. Decide that yourself, without asking the user: call open_pr if it should still merge on its own, or hold_pr if the newer thread covers it.",
            t.number, t.title, next.number, next.title,
        );
        autopilot::report_once(st, sink, &t, head, "replaced", &text)?;
        return Ok(false);
    }
    // A fix for a player's report: the user is asked once for a commit, and their yes brings it back here.
    if player_reports::ensure_may_merge(st, &t).is_err() {
        if pr.labelled {
            player_reports::keep_uncleared(st, sink, &t, repo, &url).await?;
        }
        if let Some(text) = player_reports::hold(st, sink, &t, &url, head, false)? {
            note(st, sink, &t.id, &text);
        }
        return Ok(false);
    }
    let check = || {
        // Turned down meanwhile. If somebody else cleared it meanwhile, the label is right.
        ensure!(!autopilot::turned_down(st, &t.id, head), "it was turned down meanwhile");
        auto_publish::not_held(st, &t.id)?;
        if !waited.is_some_and(|w| w.by_user) {
            super::pause::going(st, &t.project_id)?;
        }
        ensure!(waited.is_none() || replaced(st, &t, waited)?.is_none(), "newer work replaces or continues it");
        asked_since(st, &t, decided)?;
        checkout_at(&t, head)?;
        approved.recheck(st, &t)
    };
    match publication::try_clear(st, &t, repo, &url, head, &check).await {
        Ok(clearance::Clearance::Added) => {
            let text = format!("Added `cleared` to {url}: its earlier review still covers its latest commit {head}. GitHub can merge it once its checks pass.");
            autopilot::settle(st, &t.id, head);
            note(st, sink, &t.id, &text);
            // The coordinator already knows that a commit which only had to wait is cleared in time.
            if waited.is_none() {
                coordinator::note(st, sink, &t.project_id, format!("[Council] Thread {}: {text}", t.number)).await;
            }
            Ok(false)
        }
        Ok(clearance::Clearance::Kept) => {
            autopilot::settle(st, &t.id, head);
            Ok(false)
        }
        Ok(clearance::Clearance::Unused) => Ok(false),
        Ok(clearance::Clearance::Waits { until, minutes }) => {
            match waited {
                // GitHub's log shows the push only now, and later than Council had assumed.
                Some(w) => autopilot::wait_to_clear(st, &t.id, head, &ClearWait { until, ..w.clone() })?,
                None => {
                    let text = publication::clear_later(st, &t, &url, head, minutes, ClearWait { at: now, until, unattended: true, by_user: false, successor: None })?;
                    note(st, sink, &t.id, &text);
                }
            }
            Ok(false)
        }
        Err(e) if autopilot::may_pass(&e) || super::pause::caused(&e) => Err(e),
        Err(e) => {
            autopilot::report_once(st, sink, &t, head, "clear-failed", &format!("Couldn't clear {url} for merging: {e:#}."))?;
            Ok(false)
        }
    }
}
