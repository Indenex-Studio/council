//! More work for a finished cloud worker: a message opens it again, in its own session and on its
//! own branch, so a correction that comes late reaches the one who knows the work.
//!
//! Only the coordinator, a lead or the user does this by writing to it. Council's own messages
//! never open anything. The next commit is reviewed and finished like any other.
//!
//! The commit it had finished may be the very thing that is wrong, so its pull request loses
//! `cleared` first. The step [`STEP`] is written together with the new status and stays pending
//! until the message is out. Nothing finishes or clears the worker while it is pending. One that was
//! cut off, by an exit or a dropped call, is closed by the next pass, which tells the coordinator.
use super::{autopilot, auto_publish, claude_cloud, coordinator, delivery, note, status_changed, throughput, Sink};
use crate::{github::clearance, state::AppState, store::{now_ms, Thread}};
use anyhow::{bail, ensure, Context, Result};
use rusqlite::params;
use serde_json::json;
use std::sync::Arc;

const STEP: &str = "reopened";

/// Whether this message is new work for a finished cloud worker, as opposed to one that
/// [`super::send`] refuses or has already delivered.
pub(super) fn wanted(st: &AppState, t: &Thread, from: &str, text: &str, images: &[String], account: Option<&str>, send_id: Option<&str>) -> Result<bool> {
    if t.status != "done" || t.kind != "worker" || !t.cloud || t.profile == "read_only" || from == "Council"
        || text.trim().is_empty() || !images.is_empty() || account.is_some_and(|a| t.account_id.as_deref() != Some(a)) {
        return Ok(false);
    }
    // Refused here, before anything is opened for it.
    crate::chats::validate_prompt(text)?;
    // A repeated request for a message that went out before the worker finished.
    let Some(id) = send_id else { return Ok(true) };
    Ok(st.store.item_by_ref(&t.id, "user", &crate::outgoing::reference(id)?)?.is_none_or(|i| i.status.as_deref() == Some("failed")))
}

/// Held until the message is out, or until the call that sends it goes away.
pub(super) struct Opening<'a>(&'a AppState, String);

impl<'a> Opening<'a> {
    fn start(st: &'a AppState, t: &Thread) -> Result<Self> {
        ensure!(st.reopening.lock().unwrap_or_else(|p| p.into_inner()).insert(t.id.clone()),
            "Thread {} is being opened again by another message right now. Send this one again in a minute", t.number);
        Ok(Self(st, t.id.clone()))
    }
}

impl Drop for Opening<'_> {
    fn drop(&mut self) {
        self.0.reopening.lock().unwrap_or_else(|p| p.into_inner()).remove(&self.1);
    }
}

/// Open it again. Everything that can refuse the message for good is checked first, so a refused
/// one leaves the worker finished.
pub(super) async fn open<'a>(st: &'a Arc<AppState>, sink: &Sink, t: &Thread) -> Result<Opening<'a>> {
    let opening = Opening::start(st, t)?;
    // From here on no new publication or sweep gets past its last check. One may be at work already.
    ensure!(!st.publishing.lock().unwrap_or_else(|p| p.into_inner()).contains(&t.id), "Thread {}'s work is being published right now. Send this again in a minute", t.number);
    let t = &st.store.thread(&t.id)?;
    if let Some(p) = delivery::part(&st.store, &t.id)? {
        bail!("Thread {} is a finished part of thread {}'s work. Send this to thread {1} instead", t.number, st.store.thread(&p.owner_id)?.number);
    }
    let mut seen = t.clone();
    crate::github::reservation::verify(st, &mut seen).await?;
    st.store.require_cloud_session(&seen).with_context(|| instead(t))?;
    let merged = || format!("Thread {}'s work is already merged. Start a new worker with spawn_worker for what is left", t.number);
    let pr = match t.pr_url.as_deref() {
        Some(url) => {
            let repo = url.strip_prefix("https://github.com/").and_then(|r| r.split_once("/pull/")).map(|(r, _)| r).unwrap_or_default();
            let pr = clearance::look(st, repo, url).await.with_context(|| uncertain(t, url))?;
            ensure!(!pr.merged, "{}", merged());
            Some((repo, url, pr))
        }
        None => None,
    };
    if st.settings().github_enabled && (pr.is_some() || autopilot::head_read(&st.store, &t.id)?.is_some()) {
        let project = st.store.project(&t.project_id)?;
        let repo = project.github_repo.as_deref().context("Missing cloud repository")?;
        ensure!(crate::github::branch_head(st, repo, t.branch.as_deref().context("Missing cloud branch")?).await?.is_some(),
            "Thread {}'s work is no longer on its branch, most likely because it was merged. Start a new worker with spawn_worker for what is left", t.number);
    }
    let claude = claude_cloud::applies(t);
    if claude {
        // Codex keeps a message until there is room. A web session would only refuse it.
        let mut next = seen.clone();
        next.status = "cloud_pending".into();
        crate::orchestration::dispatch::require_ready(st, &next).with_context(|| format!("Thread {} stays finished for now, and the message wasn't sent. Send it again later", t.number))?;
    }
    // GitHub mustn't merge what is being corrected. Last of all, so a refusal above changes nothing.
    // This only holds a merge back, so it doesn't wait for "Ask before changing GitHub".
    let mut uncleared = "";
    if let Some((repo, url, pr)) = pr.filter(|(.., pr)| pr.open) {
        if pr.labelled {
            // Council takes its own label off, so it isn't a hold: it goes back on after the next pass.
            st.store.conn().execute("DELETE FROM autopilot_actions WHERE thread_id=?1 AND action='clear'", [&t.id])?;
            clearance::remove(st, repo, url).await.with_context(|| uncertain(t, url))?;
            uncleared = " Its pull request lost `cleared`, so GitHub doesn't merge it meanwhile.";
        }
        let now = clearance::look(st, repo, url).await.with_context(|| uncertain(t, url))?;
        ensure!(!now.merged, "{}", merged());
        ensure!(!now.labelled, "{}", uncertain(t, url));
    }
    let status = if claude { "cloud_pending" } else { "idle" };
    ensure!(st.store.reopen_worker(t, status)?, "Thread {} changed meanwhile. Read it before you send this again", t.number);
    auto_publish::needed_again(&st.store, &t.id)?;
    super::issue_claim::started(st, sink, t);
    super::emit(sink, &t.id, "status", json!({"status": status, "generation": t.generation, "project_id": t.project_id}));
    // The status loop would take "idle" for the end of a turn.
    if claude { status_changed(st, &t.id, "done", status) } else { throughput::observe(st, t, "done", status) }
    delivery::log(&st.store, &t.id, "reopened", None, json!({}));
    note(st, sink, &t.id, &format!("Opened again for more work, on its own branch `{}`.{uncleared}", t.branch.as_deref().unwrap_or_default()));
    Ok(opening)
}

fn instead(t: &Thread) -> String {
    format!("Thread {} can't be opened again. Start a new worker with spawn_worker and start_from_branch \"{}\" instead", t.number, t.branch.as_deref().unwrap_or_default())
}

fn uncertain(t: &Thread, url: &str) -> String {
    format!("Council couldn't confirm that {url} isn't cleared for merging, so thread {} stays finished and the message wasn't sent. Send it again once GitHub answers", t.number)
}

/// The step that goes with the new status, in the same transaction.
pub(crate) fn begin(c: &rusqlite::Connection, thread: &str) -> Result<()> {
    autopilot::init(c)?;
    c.execute("INSERT OR REPLACE INTO autopilot_actions(thread_id,sha,action,created_at,completed) VALUES(?1,'',?2,?3,0)", params![thread, STEP, now_ms()])?;
    Ok(())
}

/// The message went out, or it didn't. Either way the worker may finish again, also at the commit
/// it had finished before. Not earlier: Council could close it before the message counts.
pub(super) fn settled(st: &AppState, thread: &str) {
    let done = || -> Result<()> {
        let mut c = st.store.conn();
        let tx = c.transaction()?;
        tx.execute("DELETE FROM autopilot_actions WHERE thread_id=?1 AND sha<>'' AND action='done'", [thread])?;
        tx.execute("UPDATE autopilot_actions SET completed=1 WHERE thread_id=?1 AND sha='' AND action=?2", params![thread, STEP])?;
        Ok(tx.commit()?)
    };
    if let Err(e) = done() {
        // Still pending, so the next pass does it.
        eprintln!("council: couldn't settle the reopening of thread {thread}: {e:#}");
    }
}

fn opening(st: &AppState, thread: &str) -> bool {
    st.reopening.lock().unwrap_or_else(|p| p.into_inner()).contains(thread)
}

fn pending(st: &AppState, thread: &str) -> Result<bool> {
    let c = st.store.conn();
    autopilot::init(&c)?;
    Ok(c.query_row("SELECT EXISTS(SELECT 1 FROM autopilot_actions WHERE thread_id=?1 AND sha='' AND action=?2 AND completed=0)", params![thread, STEP], |r| r.get(0))?)
}

/// Being opened again, with its message not out yet.
pub(super) fn under_way(st: &AppState, thread: &str) -> Result<bool> {
    Ok(opening(st, thread) || pending(st, thread)?)
}

/// Whether a pass has to leave this worker alone. One whose message was cut off is settled here.
pub(super) async fn waits(st: &Arc<AppState>, sink: &Sink, t: &Thread) -> bool {
    if opening(st, &t.id) {
        return true;
    }
    match pending(st, &t.id) {
        Ok(false) => return false,
        // Settled between the two reads, by a call that has just ended.
        Ok(true) if opening(st, &t.id) => return true,
        Ok(true) => {}
        Err(e) => {
            eprintln!("council: couldn't read whether thread {} is being opened again: {e:#}", t.number);
            return true;
        }
    }
    settled(st, &t.id);
    if pending(st, &t.id).unwrap_or(true) {
        return true;
    }
    let text = format!("Thread {} \"{}\" was opened again for more work, but Council was cut off while it sent the message, so the message may not have arrived. Look for it with read_worker, and send it again if it isn't there.", t.number, t.title);
    note(st, sink, &t.id, &text);
    coordinator::note(st, sink, &t.project_id, format!("[Council] {text}")).await;
    true
}

/// When it was last opened again, going by its steps.
pub(super) fn since(steps: &[autopilot::Claimed]) -> Option<i64> {
    steps.iter().find(|c| c.sha.is_empty() && c.action == STEP).map(|c| c.created_at)
}

/// It was opened again after `head` was last judged: nothing says that the commit answers what it
/// was asked for since.
pub(super) fn unanswered(st: &AppState, t: &Thread, head: &str) -> Result<bool> {
    let Some(at) = since(&autopilot::history(st, &t.id)?) else { return Ok(false) };
    Ok(!st.store.items_of(&t.id, "review")?.iter().any(|i| i.kind == "review" && i.created_at > at
        && i.data.as_ref().is_some_and(|d| d["commit"] == head)))
}
