//! More work for a finished cloud worker: a message opens it again, in its own session and on its
//! own branch, so a correction that comes late reaches the one who knows the work.
//!
//! Only the coordinator, a lead or the user does this by writing to it. Council's own messages
//! never open anything. The next commit is reviewed and finished like any other.
use super::{autopilot, auto_publish, claude_cloud, delivery, note, status_changed, throughput, Sink};
use crate::{state::AppState, store::Thread};
use anyhow::{bail, ensure, Context, Result};
use serde_json::json;
use std::sync::Arc;

/// Whether this message is new work for a finished cloud worker, as opposed to one that
/// [`super::send`] refuses or has already delivered.
pub(super) fn wanted(st: &AppState, t: &Thread, from: &str, text: &str, images: &[String], account: Option<&str>, send_id: Option<&str>) -> Result<bool> {
    if t.status != "done" || t.kind != "worker" || !t.cloud || t.profile == "read_only" || from == "Council"
        || text.trim().is_empty() || !images.is_empty() || account.is_some_and(|a| t.account_id.as_deref() != Some(a)) {
        return Ok(false);
    }
    // A repeated request for a message that went out before the worker finished.
    let Some(id) = send_id else { return Ok(true) };
    Ok(st.store.item_by_ref(&t.id, "user", &format!("send-{id}"))?.is_none_or(|i| i.status.as_deref() == Some("failed")))
}

/// Open it again. Everything that can refuse the message for good is checked first, so a refused
/// one leaves the worker finished.
pub(super) async fn open(st: &Arc<AppState>, sink: &Sink, t: &Thread) -> Result<()> {
    if let Some(p) = delivery::part(&st.store, &t.id)? {
        bail!("Thread {} is a finished part of thread {}'s work. Send this to thread {1} instead", t.number, st.store.thread(&p.owner_id)?.number);
    }
    let mut seen = t.clone();
    crate::github::reservation::verify(st, &mut seen).await?;
    st.store.require_cloud_session(&seen).with_context(|| instead(t))?;
    let project = st.store.project(&t.project_id)?;
    let repo = project.github_repo.as_deref().context("Missing cloud repository")?;
    if st.settings().github_enabled {
        let merged = match &t.pr_url {
            Some(url) => crate::github::clearance::look(st, repo, url).await?.merged,
            None => false,
        };
        let pushed = t.pr_url.is_some() || autopilot::head_read(&st.store, &t.id)?.is_some();
        let gone = !merged && pushed && crate::github::branch_head(st, repo, t.branch.as_deref().context("Missing cloud branch")?).await?.is_none();
        ensure!(!merged && !gone, "Thread {}'s work is {}. Start a new worker with spawn_worker for what is left", t.number,
            if merged { "already merged" } else { "no longer on its branch, most likely because it was merged" });
    }
    let claude = claude_cloud::applies(t);
    if claude {
        // Codex keeps a message until there is room. A web session would only refuse it.
        let mut next = seen.clone();
        next.status = "cloud_pending".into();
        crate::orchestration::dispatch::require_ready(st, &next).with_context(|| format!("Thread {} stays finished for now, and the message wasn't sent. Send it again later", t.number))?;
    }
    let status = if claude { "cloud_pending" } else { "idle" };
    ensure!(st.store.reopen_worker(t, status)?, "Thread {} changed meanwhile. Read it before you send this again", t.number);
    auto_publish::needed_again(&st.store, &t.id)?;
    super::emit(sink, &t.id, "status", json!({"status": status, "generation": t.generation, "project_id": t.project_id}));
    // The status loop would take "idle" for the end of a turn.
    if claude { status_changed(st, &t.id, "done", status) } else { throughput::observe(st, t, "done", status) }
    delivery::log(&st.store, &t.id, "reopened", None, json!({}));
    note(st, sink, &t.id, &format!("Opened again for more work, on its own branch `{}`.", t.branch.as_deref().unwrap_or_default()));
    Ok(())
}

/// The message went out, or it didn't. Either way the worker may finish again, also at the commit
/// it had finished before. Not earlier: Council could close it before the message counts.
pub(super) fn settled(st: &AppState, t: &Thread) {
    autopilot::may_finish_again(st, &t.id);
}

fn instead(t: &Thread) -> String {
    format!("Thread {} can't be opened again. Start a new worker with spawn_worker and start_from_branch \"{}\" instead", t.number, t.branch.as_deref().unwrap_or_default())
}
