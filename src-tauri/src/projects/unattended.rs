//! The window grants no capabilities. Reuse existing grants, approval cards and queue.
use super::{coordinator, Thread};
use crate::{
    chats::Sink,
    state::AppState,
    store::{now_ms, Item},
};
use std::sync::Arc;

pub fn active(st: &AppState) -> bool {
    st.store.unattended_at(now_ms()).ok().flatten().is_some()
}

/// Profile integration point. The MCP handler rechecks the same predicate when answering.
pub fn delegated_command(st: &AppState, t: &Thread, i: &Item) -> Option<String> {
    if t.kind != "worker"
        || i.thread_id != t.id
        || i.kind != "approval"
        || i.status.as_deref() != Some("open")
        || !st
            .store
            .project(&t.project_id)
            .ok()?
            .worker_tools
            .coordinator_approves
    {
        return None;
    }
    if active(st) && t.profile == "read_only" {
        let data = i.data.as_ref()?;
        return super::routine::read_only(data["tool"].as_str()?, &data["input"])
            .and_then(|_| coordinator::approval_routine(i));
    }
    coordinator::approval_routine(i)
}

pub fn blocked_after_restart(st: &AppState, t: &Thread) -> bool {
    if !active(st) {
        return false;
    }
    // CLI request ids are tied to the dead process. Never replay them.
    if st.store.items(&t.id, None).map_or(true, |items| {
        items
            .iter()
            .any(|i| i.kind == "approval" && i.status.as_deref() == Some("open"))
    }) {
        let _ = st.store.record_finding(
            now_ms(),
            &t.id,
            "interrupted",
            "Approval expired on restart. Review before resuming.",
        );
        let _ = st.store.close_open_approvals(&t.id);
        return true;
    }
    st.store.open_decisions().map_or(true, |ds| {
        ds.iter()
            .any(|d| d.thread_id == t.id || d.signoff_for.as_ref() == Some(&t.id))
    })
}

/// Only previously queued, fresh local tasks. Never transplant a CLI session or an
/// extra allowance. A different worktree alone doesn't prove task independence.
pub fn eligible(t: &Thread, blocked: &[Thread]) -> bool {
    t.kind == "worker"
        && t.status == "queued"
        && !t.cloud
        && !t.visual
        && t.created_by == "user"
        && t.session_id.is_none()
        && t.extra_allow.is_empty()
        && matches!(t.profile.as_str(), "read_only" | "edit_in_worktree")
        && t.worktree_path
            .as_deref()
            .is_some_and(|p| !p.is_empty() && crate::devices::split(p).is_none())
        && blocked.iter().all(|b| {
            b.id != t.id
                && b.worktree_path != t.worktree_path
                && (b.project_id != t.project_id
                    || (t.issue.is_some() && b.issue.is_some() && b.issue != t.issue))
        })
}

pub fn next(st: &AppState) -> anyhow::Result<Option<Thread>> {
    let queue = st.store.queued_threads()?;
    if queue.is_empty() || st.store.unattended_at(now_ms())?.is_none() {
        return Ok(queue.into_iter().next());
    }
    let decisions = st.store.open_decisions()?;
    let blocked: Vec<_> = st
        .store
        .threads(None)?
        .into_iter()
        .filter(|t| {
            t.status == "waiting_for_you"
                || decisions
                    .iter()
                    .any(|d| d.thread_id == t.id || d.signoff_for.as_ref() == Some(&t.id))
        })
        .collect();
    Ok(queue.into_iter().find(|t| eligible(t, &blocked)))
}

pub fn finish(st: &AppState) -> anyhow::Result<bool> {
    let finished = st.store.finish_window(now_ms())?;
    if finished {
        coordinator::notify_desktop(
            st,
            "Council morning report",
            "Open Settings → Workers for activity and pending decisions.",
        );
    }
    Ok(finished)
}

pub async fn monitor(st: &Arc<AppState>, sink: &Sink) -> anyhow::Result<()> {
    if finish(st)? {
        coordinator::start_queued(st, sink).await;
    }
    if !active(st) {
        return Ok(());
    }
    for t in st
        .store
        .threads(None)?
        .into_iter()
        .filter(|t| t.status == "waiting_for_you")
    {
        for i in st.store.items(&t.id, None)? {
            if let Some(cmd) = delegated_command(st, &t, &i) {
                if st.store.record_finding(
                    now_ms(),
                    &t.id,
                    &format!("delegate:{}", i.id),
                    "Routine request",
                )? {
                    coordinator::note(st,sink,&t.project_id,format!("[Council] Thread {} asks to run `{cmd}`. Only if its task needs it, use approve_worker_request with worker {} and request {}. Leave other decisions for the owner.",t.number,t.number,i.id)).await;
                }
            }
        }
    }
    if active(st) {
        coordinator::start_queued(st, sink).await
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn replacement_is_fresh_and_independent() {
        let s = crate::store::Store::in_memory().unwrap();
        let p = s
            .create_project(&crate::store::ProjectInput {
                name: "Demo".into(),
                short: "demo".into(),
                ..Default::default()
            })
            .unwrap();
        let mut t = s
            .create_thread(
                &p.id,
                "Docs",
                "Write docs",
                "claude",
                "a",
                None,
                "read_only",
                "user",
            )
            .unwrap();
        t.worktree_path = Some("/test/docs".into());
        t.status = "queued".into();
        let mut other = t.clone();
        other.id = "blocked".into();
        other.worktree_path = Some("/test/blocked".into());
        let allowed = |t: &Thread| eligible(t, std::slice::from_ref(&other));
        assert!(!allowed(&t));
        other.project_id = "another".into();
        let allowed = |t: &Thread| eligible(t, std::slice::from_ref(&other));
        assert!(allowed(&t));
        t.session_id = Some("old".into());
        assert!(!allowed(&t));
        t.session_id = None;
        t.extra_allow.push("grant".into());
        assert!(!allowed(&t));
        t.extra_allow.clear();
        t.profile = "edit_and_push".into();
        assert!(!allowed(&t));
        t.profile = "read_only".into();
        t.worktree_path = other.worktree_path.clone();
        assert!(!allowed(&t));
    }
}
