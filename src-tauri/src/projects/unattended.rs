//! The window grants no capabilities. Reuse existing grants, approval cards and queue.
use super::{coordinator, Thread};
use crate::{
    chats::Sink,
    state::AppState,
    store::{now_ms, Item, Store},
};
use std::sync::Arc;

pub fn active(st: &AppState) -> bool {
    st.store.unattended_at(now_ms()).ok().flatten().is_some()
}

/// Profile integration point. The MCP handler rechecks the same predicate when answering.
pub fn delegated_command(store: &Store, t: &Thread, i: &Item) -> Option<String> {
    if t.kind != "worker"
        || i.thread_id != t.id
        || i.kind != "approval"
        || i.status.as_deref() != Some("open")
        || !store
            .project(&t.project_id)
            .ok()?
            .worker_tools
            .coordinator_approves
    {
        return None;
    }
    if store.unattended_at(now_ms()).ok()?.is_some() {
        match t.profile.as_str() {
            "edit_in_worktree" | "edit_and_push" => (),
            "read_only" => {
                let data = i.data.as_ref()?;
                super::routine::read_only(data["tool"].as_str()?, &data["input"])?;
            }
            _ => return None,
        }
    }
    coordinator::approval_routine(i)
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
                // Different issue numbers do not rule out a dependency.
                && b.project_id != t.project_id
        })
}

pub fn next(store: &Store) -> anyhow::Result<Option<Thread>> {
    let queue = store.queued_threads()?;
    if queue.is_empty() || store.unattended_at(now_ms())?.is_none() {
        return Ok(queue.into_iter().next());
    }
    let decisions = store.open_decisions()?;
    let blocked: Vec<_> = store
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
            if let Some(cmd) = delegated_command(&st.store, &t, &i) {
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
    fn delegation_requires_current_project_policy_and_a_matching_open_request() {
        let s = Store::in_memory().unwrap();
        let mut input = crate::store::ProjectInput {
            name: "Demo".into(),
            short: "demo".into(),
            ..Default::default()
        };
        let p = s.create_project(&input).unwrap();
        let t = s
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
        let now = now_ms();
        s.schedule_window(now, now + 60000, now).unwrap();
        let card = |cmd: &str| {
            s.add_item(
                &t.id,
                "approval",
                "Bash",
                cmd,
                Some(&serde_json::json!({"tool":"Bash","input":{"command":cmd}})),
                Some("open"),
                None,
            )
            .unwrap()
        };
        let mut read = card("git status");
        assert!(delegated_command(&s, &t, &read).is_none());
        input.worker_tools.coordinator_approves = true;
        s.update_project(&p.id, &input).unwrap();
        assert!(delegated_command(&s, &t, &read).is_some());
        assert!(delegated_command(&s, &t, &card("git push")).is_none());
        assert!(delegated_command(&s, &t, &card("cargo test")).is_none());
        read.status = Some("expired".into());
        assert!(delegated_command(&s, &t, &read).is_none());
        read.status = Some("open".into());
        read.thread_id = "another".into();
        assert!(delegated_command(&s, &t, &read).is_none());
    }

    #[test]
    fn skip_a_blocked_project_without_mutating_or_reusing_its_queue() {
        let s = Store::in_memory().unwrap();
        let project = |name: &str| {
            s.create_project(&crate::store::ProjectInput {
                name: name.into(),
                short: name.into(),
                ..Default::default()
            })
            .unwrap()
        };
        let a = project("alpha");
        let b = project("beta");
        let task = |project: &str, title: &str| {
            let t = s
                .create_thread(
                    project,
                    title,
                    title,
                    "claude",
                    "a",
                    None,
                    "read_only",
                    "user",
                )
                .unwrap();
            s.set_thread_worktree(&t.id, &format!("/test/{title}"), None, None)
                .unwrap();
            s.set_thread_kind_status_queued(&t.id).unwrap();
            t.id
        };
        let blocked = task(&a.id, "blocked");
        s.set_thread_status(&blocked, "idle", None).unwrap();
        s.add_decision(&a.id, &blocked, "Worker", "Publish?", &[], None)
            .unwrap();
        let related = task(&a.id, "related");
        let independent = task(&b.id, "independent");
        let now = now_ms();
        s.schedule_window(now, now + 60000, now).unwrap();
        assert_eq!(next(&s).unwrap().unwrap().id, independent);
        assert_eq!(s.thread(&related).unwrap().status, "queued");
        s.set_thread_extra_allow(&independent, &["grant".into()])
            .unwrap();
        assert!(next(&s).unwrap().is_none());
        s.cancel_window(&s.latest_window().unwrap().unwrap().id, now)
            .unwrap();
        assert_eq!(next(&s).unwrap().unwrap().id, related);
    }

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
