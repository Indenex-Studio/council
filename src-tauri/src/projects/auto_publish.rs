//! Reviewed work gets its pull request without anybody asking for it.
//!
//! The coordinator used to be the only one to open pull requests, and asked the user first. With
//! handoffs on and "Ask me before the coordinator changes anything on GitHub" off, the user has
//! already said yes, so Council opens the pull request itself: once the independent, critical and
//! visual rules hold for the worker's current commit and the worker was asked for nothing since. It
//! goes through the same publication step as `open_pr`, with all of its checks. It never merges.
//!
//! What the user wants held stays held: the coordinator records that with `hold_pr`. Workers from
//! before Council did this may have been held in words only, so for those the coordinator is told
//! once, and decides.
use super::{autopilot, clear_sweep, publication, AppState, Sink};
use crate::github::{self, clearance, publication::Destination};
use crate::store::{now_ms, Thread};
use anyhow::{bail, Context, Result};
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};
use std::sync::Arc;

/// Pull requests opened or updated in one heartbeat pass (every 30 seconds).
const PER_PASS: usize = 3;
/// Older unpublished work is most likely settled in some other way.
const RECENT_MS: i64 = 14 * 24 * 60 * 60_000;
const HOLD: &str = "pr-hold";
/// The coordinator closed it because the work isn't needed. Its hold alone doesn't say that.
const NOT_NEEDED: &str = "not-needed";
/// Council found no pull request for the branch and went on to open one for this commit.
const TRIED: &str = "publish-tried";
const SINCE: &str = "publishes_since";

/// Why this worker's pull request is on hold, if it is.
pub(crate) fn held(st: &AppState, thread: &str) -> Option<String> {
    let c = st.store.conn();
    let read = autopilot::init(&c).and_then(|_| {
        Ok(c.query_row("SELECT detail FROM autopilot_actions WHERE thread_id=?1 AND sha='' AND action=?2", params![thread, HOLD], |r| r.get::<_, Option<String>>(0)).optional()?)
    });
    match read {
        Ok(found) => found.map(|why| why.unwrap_or_default()),
        // Better held for no reason than published against the user's wish.
        Err(_) => Some("Council couldn't read whether it is on hold".into()),
    }
}

pub(crate) fn not_held(st: &AppState, thread: &str) -> Result<()> {
    match held(st, thread) {
        Some(why) => bail!("Its pull request is on hold: {why}. When the user lets it go, call hold_pr with hold=false"),
        None => Ok(()),
    }
}

/// End a hold: one recorded here, or one that somebody made by taking `cleared` off on GitHub.
/// False when there was neither.
pub(crate) fn release(st: &AppState, thread: &str) -> Result<bool> {
    let ended = {
        let c = st.store.conn();
        autopilot::init(&c)?;
        c.execute("DELETE FROM autopilot_actions WHERE thread_id=?1 AND (action='clear' OR (sha='' AND action IN (?2,?3)))", params![thread, HOLD, NOT_NEEDED])? > 0
    };
    if ended {
        // Looked at in the next pass rather than half an hour later.
        st.claude_polls.lock().unwrap_or_else(|p| p.into_inner()).retain(|key, _| !key.contains(thread));
    }
    Ok(ended)
}

/// Record that this worker's pull request is not to be opened, updated or cleared.
pub(crate) fn set_aside(st: &AppState, thread: &str, why: &str) -> Result<()> {
    let c = st.store.conn();
    autopilot::init(&c)?;
    c.execute(
        "INSERT INTO autopilot_actions(thread_id,sha,action,detail,created_at,completed) VALUES(?1,'',?2,?3,?4,1)
         ON CONFLICT(thread_id,sha,action) DO UPDATE SET detail=excluded.detail",
        params![thread, HOLD, why, now_ms()],
    )?;
    Ok(())
}

/// Remember that the work of this thread isn't needed any more.
pub(crate) fn set_not_needed(store: &crate::store::Store, thread: &str) -> Result<()> {
    let c = store.conn();
    autopilot::init(&c)?;
    c.execute("INSERT OR IGNORE INTO autopilot_actions(thread_id,sha,action,created_at,completed) VALUES(?1,'',?2,?3,1)", params![thread, NOT_NEEDED, now_ms()])?;
    Ok(())
}

/// It got more work. A hold on its pull request stays until somebody lets it go.
pub(super) fn needed_again(store: &crate::store::Store, thread: &str) -> Result<()> {
    let c = store.conn();
    autopilot::init(&c)?;
    c.execute("DELETE FROM autopilot_actions WHERE thread_id=?1 AND sha='' AND action=?2", params![thread, NOT_NEEDED])?;
    Ok(())
}

pub(crate) fn not_needed(store: &crate::store::Store, thread: &str) -> Result<bool> {
    let c = store.conn();
    autopilot::init(&c)?;
    Ok(c.query_row("SELECT EXISTS(SELECT 1 FROM autopilot_actions WHERE thread_id=?1 AND sha='' AND action=?2)", params![thread, NOT_NEEDED], |r| r.get(0))?)
}

/// Keep this worker's pull request from being opened, updated or cleared. One that GitHub might
/// already merge loses its `cleared` label. Returns what that did, for the coordinator.
pub(crate) async fn hold(st: &AppState, t: &Thread, why: &str) -> Result<String> {
    set_aside(st, &t.id, why)?;
    // Council takes its own label off below, so it may go back on once the hold ends.
    st.store.conn().execute("DELETE FROM autopilot_actions WHERE thread_id=?1 AND action='clear'", [&t.id])?;
    // One may have been opened while this was on its way.
    let now = st.store.thread(&t.id)?;
    let Some(url) = now.pr_url.as_deref().filter(|_| st.settings().github_enabled) else {
        return Ok("It has no pull request, and Council won't open one.".into());
    };
    let repo = url.strip_prefix("https://github.com/").and_then(|r| r.split_once("/pull/")).map(|(r, _)| r).unwrap_or_default();
    let done: Result<String> = async {
        let pr = clearance::look(st, repo, url).await?;
        if pr.merged {
            return Ok(format!("But {url} is already merged: tell the user."));
        }
        if pr.open && pr.labelled {
            clearance::remove(st, repo, url).await?;
            return Ok(format!("Took `{}` off {url}, so GitHub won't merge it by itself.", clearance::LABEL));
        }
        Ok(format!("{url} isn't cleared for merging, and Council won't clear it."))
    }
    .await;
    done.with_context(|| format!("The hold is recorded, but Council couldn't confirm that {url} isn't cleared for merging. Call hold_pr again, or check it with github_pr_view"))
}

/// Whether Council opens pull requests by itself: its own writes, so only with handoffs on and
/// without "Ask before changing GitHub".
fn active(st: &AppState) -> bool {
    let s = st.settings();
    autopilot::enabled(st) && s.github_enabled && !s.github_confirm_writes
}

/// Remember which workers were there when Council began to open pull requests by itself. They may
/// have been held in words. (A thread's start time doesn't tell: every restart moves it.)
fn draw_line(st: &AppState) -> Result<()> {
    let c = st.store.conn();
    autopilot::init(&c)?;
    c.execute(
        "INSERT OR IGNORE INTO autopilot_actions(thread_id,sha,action,detail,created_at,completed)
         SELECT '','',?1,coalesce(max(rowid),0),?2,1 FROM threads",
        params![SINCE, now_ms()],
    )?;
    Ok(())
}

/// Whether this worker is newer than that.
fn automatic(st: &AppState, t: &Thread) -> Result<bool> {
    draw_line(st)?;
    Ok(st.store.conn().query_row(
        "SELECT t.rowid > CAST(a.detail AS INTEGER) FROM threads t, autopilot_actions a WHERE t.id=?1 AND a.thread_id='' AND a.action=?2",
        params![t.id, SINCE],
        |r| r.get(0),
    )?)
}

/// What the coordinator is told about the pull request of work that has just passed.
pub(super) fn outlook(st: &AppState, t: &Thread) -> String {
    if t.pr_url.is_some() || !st.store.project(&t.project_id).is_ok_and(|p| p.github_repo.is_some()) {
        return String::new();
    }
    if let Some(why) = held(st, &t.id) {
        return format!("Its pull request is on hold: {why}.");
    }
    match active(st).then(|| automatic(st, t)) {
        Some(Ok(true)) => "Council opens its pull request by itself in a moment, so don't call open_pr for it and don't ask the user.".into(),
        _ => String::new(),
    }
}

/// The worker's latest review: its commit, whether it passed, and when. Read on its own, because a
/// timeline can be long and this is asked about every worker.
fn latest_review(st: &AppState, thread: &str) -> Result<Option<(String, bool, i64)>> {
    Ok(st.store.conn().query_row(
        "SELECT json_extract(data,'$.commit'), status='passed' AND json_extract(data,'$.passed')=1 AND json_extract(data,'$.invalidated') IS NOT 1, created_at
         FROM thread_items WHERE thread_id=?1 AND kind='review' ORDER BY rowid DESC LIMIT 1",
        [thread],
        |r| Ok((r.get::<_, Option<String>>(0)?.unwrap_or_default(), r.get::<_, Option<bool>>(1)?.unwrap_or(false), r.get(2)?)),
    ).optional()?)
}

/// The open pull requests on GitHub right now, for [`state`]. None when they can't be read.
pub(crate) type Open = Option<std::collections::HashMap<String, clearance::OpenPr>>;

pub(crate) async fn open_now(st: &AppState, project: &str, threads: &[Thread]) -> Open {
    if !st.settings().github_enabled || threads.iter().all(|t| t.pr_url.is_none()) {
        return None;
    }
    let repo = st.store.project(project).ok()?.github_repo?;
    clearance::open_now(st, &repo).await.ok().flatten()
}

/// What the coordinator sees in its list of workers, so that it needn't remember or guess it.
pub(crate) fn state(st: &AppState, t: &Thread, open: &Open) -> Value {
    let review = latest_review(st, &t.id).ok().flatten();
    let cleared = review.as_ref().is_some_and(|(sha, ..)| autopilot::completed_at(st, &t.id, sha, "clear").is_some());
    let on_github = match (t.pr_url.as_deref(), open) {
        (None, _) => "no pull request".to_string(),
        (Some(_), None) => "unknown: Council couldn't read it just now, use github_pr_view".to_string(),
        (Some(url), Some(open)) => match open.get(url) {
            None => "not open: merged or closed".to_string(),
            Some(pr) => {
                let label = match (pr.labelled, cleared) {
                    (true, _) => "open, labelled `cleared`".into(),
                    (false, true) => "open, without `cleared`: somebody took it off after Council had added it, which is a hold. The pull request may say why".into(),
                    (false, false) => match review.as_ref().filter(|(_, passed, _)| *passed).and_then(|(sha, ..)| Some((sha, autopilot::clear_wait(st, &t.id, sha)?))) {
                        // GitHub's own hold is said below.
                        Some((sha, wait)) if !pr.held => match clear_sweep::wait_blocked(st, t, sha, &pr.head, &wait) {
                            None => "open, without `cleared` for a few more minutes: it passed, and Council adds the label by itself once the repository's merge robot accepts a commit this new. It needs no new review".into(),
                            Some(why) => format!("open, without `cleared`: it passed and had to wait for the repository's merge robot, but {why}"),
                        },
                        _ => "open, without `cleared`".to_string(),
                    },
                };
                format!("{label}{}", if pr.held { ", labelled as on hold" } else { "" })
            }
        },
    };
    json!({
        "github_now": on_github,
        "latest_review": review.map(|(commit, passed, at)| json!({"commit": commit, "passed": passed, "at": at})),
        "pr_hold": held(st, &t.id),
    })
}

/// Local evidence only: a passing review of the worker's latest reviewed commit.
fn passed(st: &AppState, t: &Thread, sha: &str) -> bool {
    !sha.is_empty() && publication::published(st, t, sha).is_ok()
}

pub(super) async fn run(st: &Arc<AppState>, sink: &Sink) {
    if !active(st) {
        let c = st.store.conn();
        if autopilot::init(&c).is_ok() {
            let _ = c.execute("DELETE FROM autopilot_actions WHERE thread_id='' AND action=?1", [SINCE]);
        }
        return;
    }
    let ready = draw_line(st);
    crate::repeats::check("publishing", "", &ready, || "couldn't start opening pull requests".into());
    if ready.is_err() {
        return;
    }
    let mut tried = 0;
    for t in st.store.threads(None).unwrap_or_default() {
        if t.kind != "worker" || !matches!(t.profile.as_str(), "edit_in_worktree" | "edit_and_push") || t.branch.is_none()
            // A cloud worker's own push already updated its pull request.
            || (t.cloud && t.pr_url.is_some())
            || !st.store.project(&t.project_id).is_ok_and(|p| p.github_repo.is_some())
            || clear_sweep::at_work(st, &t) || held(st, &t.id).is_some() || super::pause::is(st, &t.project_id)
            || crate::orchestration::archive::is_archived(&st.store.conn(), &t.id)
            // Its folder went because its work is merged.
            || !matches!(super::worktree_cleanup::removed(st, &t), Ok(None))
        {
            continue;
        }
        let Ok(automatic) = automatic(st, &t) else { continue };
        let Ok(Some((sha, true, at))) = latest_review(st, &t.id) else { continue };
        if at < now_ms() - RECENT_MS || autopilot::completed_at(st, &t.id, &sha, if automatic { "published" } else { "unpublished" }).is_some() || !passed(st, &t, &sha) {
            continue;
        }
        let Ok((evidence, _)) = clear_sweep::reviewed(st, &t) else { continue };
        if !automatic {
            if t.pr_url.is_none() {
                if let Err(e) = report_older(st, sink, &t, &sha) {
                    eprintln!("council: couldn't report the unpublished work of thread {}: {e:#}", t.number);
                }
            }
            continue;
        }
        if !clear_sweep::due(st, format!("publish:{}:{evidence}", t.id)) {
            continue;
        }
        if let Err(e) = publish(st, sink, &t, &sha).await {
            eprintln!("council: couldn't publish thread {}: {e:#}", t.number);
            // A failure that may pass is tried again. Any other one is told about, once.
            if !autopilot::may_pass(&e) && !e.is::<publication::Underway>() && !super::pause::caused(&e) && held(st, &t.id).is_none() {
                let text = format!(
                    "Council couldn't open or update the pull request of thread {} \"{}\" by itself, though {} passed review: {e:#}. Settle that yourself, with a new review if this one no longer counts, then call open_pr. Don't ask the user to approve that.",
                    t.number, t.title, &sha[..8.min(sha.len())],
                );
                let _ = autopilot::report_once(st, sink, &t, &sha, "publish-failed", &text);
            }
        }
        tried += 1;
        if tried == PER_PASS {
            return;
        }
    }
}

/// Work that passed before Council opened pull requests by itself.
fn report_older(st: &AppState, sink: &Sink, t: &Thread, sha: &str) -> Result<()> {
    let text = format!(
        "Thread {} \"{}\" passed review at {} and has no pull request. Call open_pr for it now, without asking the user: passing the review is all the approval it needs. Leave it only if the user asked to hold it (then record that with hold_pr), or if it was merged or replaced some other way.",
        t.number, t.title, &sha[..8.min(sha.len())],
    );
    autopilot::report_once(st, sink, t, sha, "unpublished", &text).map(|_| ())
}

/// Keep `found` as this worker's pull request if Council opened it without learning of it: GitHub's
/// answer got lost, or a hold or a message came in between. There was none before Council tried to
/// open one, and it is still at a commit that Council tried that for.
fn adopt(st: &AppState, t: &mut Thread, destination: &Destination, found: &github::publication::Found) -> Result<bool> {
    if found.state != "open" || autopilot::completed_at(st, &t.id, &found.head, TRIED).is_none() {
        return Ok(false);
    }
    let url = destination.draft_url(&found.url)?;
    let n = st.store.conn().execute("UPDATE threads SET pr_url=?2 WHERE id=?1 AND pr_url IS NULL", params![t.id, url])?;
    anyhow::ensure!(n == 1, "Another pull request was recorded meanwhile");
    t.pr_url = Some(url);
    Ok(true)
}

/// For `open_pr`: see [`adopt`]. Asks GitHub only if Council ever tried to open one itself.
pub(crate) async fn find_lost(st: &AppState, t: &mut Thread, destination: &Destination) -> Result<Option<String>> {
    if t.pr_url.is_some() || !autopilot::history(st, &t.id)?.iter().any(|c| c.action == TRIED) {
        return Ok(None);
    }
    let Some(found) = github::publication::latest_pr(st, destination, t.branch.as_deref().unwrap_or_default()).await? else { return Ok(None) };
    Ok(if adopt(st, t, destination, &found)? { t.pr_url.clone() } else { None })
}

/// Open the worker's pull request at the reviewed commit, or bring its open one up to it.
async fn publish(st: &Arc<AppState>, sink: &Sink, t: &Thread, sha: &str) -> Result<()> {
    let mut t = t.clone();
    github::reservation::verify(st, &mut t).await?;
    // It has moved on: its new commit is reviewed in turn.
    if super::current_head(st, &t).await? != sha {
        return Ok(());
    }
    if let Err(e) = clear_sweep::asked_for_more(st, &t) {
        // Handoffs still follow its answer. After that nobody would look again.
        return if t.status != "done" && autopilot::drives(st, &t) { Ok(()) } else { Err(e) };
    }
    clear_sweep::checkout_at(&t, sha)?;
    let mut approved = super::review_gate(st, &t).await?;
    approved.unattended = true;
    let destination = Destination::for_worker(st, &t, &approved.repo).await?;
    if let Some(old) = destination.former() {
        bail!("GitHub now redirects {old} to {}, which the user confirms once through open_pr", destination.canonical());
    }
    let id = t.id.clone();
    let settled = || autopilot::record(st, &id, sha, "published");
    if t.pr_url.is_none() {
        // One that Council didn't open, or doesn't know of any more.
        if let Some(found) = github::publication::latest_pr(st, &destination, t.branch.as_deref().unwrap_or_default()).await? {
            if !adopt(st, &mut t, &destination, &found)? {
                settled();
                let text = format!(
                    "Thread {} \"{}\" passed review at {}, but its branch already has a pull request that Council didn't open: {} ({}). Council opens no second one. Check whether that one covers the work.",
                    t.number, t.title, &sha[..8.min(sha.len())], found.url, found.state,
                );
                return autopilot::report_once(st, sink, &t, sha, "other-pr", &text).map(|_| ());
            }
            let text = format!("[Council] Thread {} \"{}\": Council opened {} for the reviewed commit {}.", t.number, t.title, found.url, &found.head[..8.min(found.head.len())]);
            super::coordinator::note(st, sink, &t.project_id, text).await;
        }
    }
    let existing = match t.pr_url.as_deref() {
        Some(saved) => {
            let url = destination.draft_url(saved)?;
            let pr = clearance::look(st, destination.canonical(), &url).await?;
            // Closed, merged, or held by somebody on GitHub: theirs to decide. At this commit
            // already: `clear_sweep` marks it ready and clears it.
            if !pr.open || pr.head == sha || pr.held || (pr.draft && clearance::put_back_to_draft(st, destination.canonical(), &url).await?) {
                settled();
                return Ok(());
            }
            Some(url)
        }
        None => None,
    };
    if let Some(next) = super::web_watch::successor(&st.store, &t)? {
        let what = existing.as_deref().map_or("open a pull request for it".to_string(), |url| format!("bring {url} up to it"));
        let text = format!(
            "Thread {} \"{}\" passed review at {}, but thread {} \"{}\" replaces or continues it, so Council doesn't {what} by itself. Decide that yourself, without asking the user: call open_pr if this work should still go in on its own, or hold_pr if the newer thread covers it.",
            t.number, t.title, &sha[..8.min(sha.len())], next.number, next.title,
        );
        return autopilot::report_once(st, sink, &t, sha, "replaced", &text).map(|_| ());
    }
    if existing.is_none() {
        autopilot::record(st, &t.id, sha, TRIED);
    }
    let done = publication::publish_reviewed(st, sink, &t, &approved, &destination, "", false, existing.as_deref()).await?;
    settled();
    let what = if existing.is_some() { "updated" } else { "opened" };
    let text = format!("Council {what} {} for the reviewed commit {}. {}", done.url, &sha[..8.min(sha.len())], done.merging);
    super::coordinator::note(st, sink, &t.project_id, format!("[Council] Thread {} \"{}\": {}", t.number, t.title, text.trim_end())).await;
    Ok(())
}
