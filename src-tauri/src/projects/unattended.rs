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

/// Both automatic notice sources fail closed on a decision lookup error.
/// Check before claiming a finding so it can be delivered after resolution.
pub fn may_prompt(store: &Store, thread: &str) -> bool {
    if store.delivery_paused(thread).unwrap_or(true) {
        return false;
    }
    store
        .open_decisions()
        .is_ok_and(|ds| !ds.iter().any(|d| d.blocks_worker(thread)))
}

pub fn next(store: &Store) -> anyhow::Result<Option<Thread>> {
    let queue = store.queued_threads()?;
    if queue.is_empty() {
        return Ok(None);
    }
    let active = store.unattended_at(now_ms())?.is_some();
    let decisions = store.open_decisions()?;
    // An interrupted approval holds its whole project even after expiry, and
    // even if the original thread was removed. Keep other projects eligible.
    let mut cleared = Vec::new();
    for t in queue {
        if !store.project_held(&t.project_id)? && !store.delivery_paused(&t.id)? {
            cleared.push(t);
        }
    }
    let mut candidates = cleared.into_iter();
    if !active {
        return Ok(candidates.next());
    }
    let blocked: Vec<_> = store
        .threads(None)?
        .into_iter()
        .filter(|t| {
            t.status == "waiting_for_you" || decisions.iter().any(|d| d.blocks_worker(&t.id))
        })
        .collect();
    Ok(candidates.find(|t| eligible(t, &blocked)))
}

/// The scheduler derives its action from SQLite on every tick, including startup.
/// Only the tick that commits the report may request a notification.
#[derive(Debug, PartialEq)]
enum Tick {
    Idle,
    Monitor,
    Report,
}

fn poll(store: &Store, now: i64) -> anyhow::Result<Tick> {
    if store.finish_window(now)? {
        Ok(Tick::Report)
    } else if store.unattended_at(now)?.is_some() {
        Ok(Tick::Monitor)
    } else {
        Ok(Tick::Idle)
    }
}

pub async fn monitor(st: &Arc<AppState>, sink: &Sink) -> anyhow::Result<()> {
    match poll(&st.store, now_ms())? {
        Tick::Idle => return Ok(()),
        Tick::Report => {
            coordinator::notify_desktop(
                st,
                "Council morning report",
                "Open Settings → Workers for activity and pending decisions.",
            );
            coordinator::start_queued(st, sink).await;
            return Ok(());
        }
        Tick::Monitor => {}
    }
    for t in st
        .store
        .threads(None)?
        .into_iter()
        .filter(|t| t.status == "waiting_for_you")
    {
        for i in st.store.items(&t.id, None)? {
            if let Some(cmd) = delegated_command(&st.store, &t, &i) {
                let text = format!("[Council] Thread {} asks to run `{cmd}`. Only if its task needs it, use approve_worker_request with worker {} and request {}. Leave other decisions for the owner.", t.number,t.number,i.id);
                if let Some(item) = st.store.queue_heartbeat(
                    &t.id,
                    &format!("delegate:{}", i.id),
                    &text,
                    now_ms(),
                )? {
                    super::worker::emit_item(sink, &item);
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
    use crate::store::unattended::MAX_DATE_MS;

    #[test]
    fn scheduler_reopens_before_start_and_catches_up_once_after_offline_expiry() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("schedule.db");
        let open = || Store::open(&path).unwrap();
        let s = open();
        s.schedule_window(100, 200, 50).unwrap();
        let id = s.latest_window().unwrap().unwrap().id;
        drop(s);

        let s = open();
        assert_eq!(poll(&s, 99).unwrap(), Tick::Idle);
        assert_eq!(poll(&s, 100).unwrap(), Tick::Monitor);
        drop(s);
        let s = open();
        assert_eq!(poll(&s, 199).unwrap(), Tick::Monitor);
        assert_eq!(s.unattended_at(199).unwrap().as_deref(), Some(id.as_str()));
        assert!(s.latest_window().unwrap().unwrap().report.is_none());
        drop(s);

        // Council was closed at 200. Startup must catch up without reactivating work.
        let s = open();
        assert!(s.unattended_at(200).unwrap().is_none());
        assert!(s.cancel_window(&id, 200).is_err());
        assert_eq!(poll(&s, 350).unwrap(), Tick::Report);
        let report = s.latest_window().unwrap().unwrap().report.unwrap();
        assert!(!report.is_empty());
        assert_eq!(poll(&s, 350).unwrap(), Tick::Idle);
        drop(s);

        let s = open();
        assert_eq!(poll(&s, 351).unwrap(), Tick::Idle);
        let window = s.latest_window().unwrap().unwrap();
        assert_eq!(window.id, id);
        assert_eq!(window.report.unwrap(), report);
    }

    #[test]
    fn cancelled_windows_stay_idle_across_restart_and_expiry() {
        for cancel_at in [90, 150] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("cancel.db");
            let s = Store::open(&path).unwrap();
            s.schedule_window(100, 200, 50).unwrap();
            let id = s.latest_window().unwrap().unwrap().id;
            s.cancel_window(&id, cancel_at).unwrap();
            drop(s);

            let s = Store::open(&path).unwrap();
            assert_eq!(poll(&s, 151).unwrap(), Tick::Idle);
            assert!(!s.record_finding(151, "worker", "stall", "late").unwrap());
            assert_eq!(poll(&s, 200).unwrap(), Tick::Idle);
            let window = s.latest_window().unwrap().unwrap();
            assert_eq!(window.cancelled, Some(cancel_at));
            assert!(window.report.is_none());
        }
    }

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
        s.schedule_window(0, MAX_DATE_MS, 0).unwrap();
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
    fn direct_and_queued_starts_share_project_hold() {
        let s = Store::in_memory().unwrap();
        let p = s
            .create_project(&crate::store::ProjectInput {
                name: "Held".into(),
                short: "held".into(),
                ..Default::default()
            })
            .unwrap();
        let t = s
            .create_thread(
                &p.id,
                "Task",
                "Task",
                "codex",
                "a",
                None,
                "read_only",
                "coordinator",
            )
            .unwrap();
        s.set_thread_kind_status_queued(&t.id).unwrap();
        let d = s
            .add_decision(&p.id, &t.id, "Worker", "Proceed?", &[], None)
            .unwrap();
        assert!(s.require_spawn_clear(&p.id).is_err());
        assert!(next(&s).unwrap().is_none());
        s.answer_decision(&d.id, "Proceed").unwrap();
        s.require_spawn_clear(&p.id).unwrap();
        assert_eq!(next(&s).unwrap().unwrap().id, t.id);
    }

    #[test]
    fn restart_skips_a_blocked_project_without_mutating_or_reusing_its_queue() {
        restart_queue_case(false, false);
    }

    #[test]
    fn expired_cli_holds_project_until_review_across_restarts() {
        restart_queue_case(true, false);
    }

    #[test]
    fn cli_exit_before_restart_does_not_lose_or_duplicate_review() {
        restart_queue_case(true, true);
    }

    fn restart_queue_case(cli: bool, exit_first: bool) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("queue.db");
        let s = Store::open(&path).unwrap();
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
        // Cover any fixture creation time without a timing deadline.
        s.schedule_window(0, MAX_DATE_MS, 0).unwrap();
        let blocked = task(&a.id, "blocked");
        s.set_thread_status(&blocked, "working", None).unwrap();
        let mut cards = vec![];
        if cli {
            s.set_thread_status(&blocked, "waiting_for_you", None)
                .unwrap();
            for cmd in ["Publish?", "Install?"] {
                cards.push(
                    s.add_item(&blocked, "approval", "Bash", cmd, None, Some("open"), None)
                        .unwrap(),
                );
            }
        } else {
            s.add_decision(&a.id, &blocked, "Worker", "Publish?", &[], None)
                .unwrap();
        }
        if exit_first {
            assert!(
                s.close_open_approvals(&blocked)
                    .unwrap()
                    .unwrap()
                    .owner_review
            );
            assert!(s.close_open_approvals(&blocked).unwrap().is_none());
            s.set_thread_status(&blocked, "stopped", None).unwrap();
        }
        let related = task(&a.id, "related");
        let independent = task(&b.id, "independent");
        drop(s);
        let s = Store::open(&path).unwrap();
        assert!(s.mark_threads_interrupted().unwrap().is_empty());
        assert_eq!(s.thread(&blocked).unwrap().status, "stopped");
        assert_eq!(poll(&s, 150).unwrap(), Tick::Monitor);
        assert_eq!(next(&s).unwrap().unwrap().id, independent);
        assert_eq!(s.thread(&related).unwrap().status, "queued");
        if cli {
            let review = s.open_decisions().unwrap().pop().unwrap();
            assert!(review.owner_review && review.blocks_worker(&blocked));
            assert!(s.answer_decision(&review.id, "Allow").is_err());
            drop(s);
            let s = Store::open(&path).unwrap();
            assert!(s.mark_threads_interrupted().unwrap().is_empty());
            assert_eq!(s.open_decisions().unwrap(), [review.clone()]);
            assert!(!may_prompt(&s, &blocked));
            assert_eq!(next(&s).unwrap().unwrap().id, independent);
            if !exit_first {
                assert!(s.finish_window(MAX_DATE_MS).unwrap());
                assert_eq!(next(&s).unwrap().unwrap().id, independent);
            }
            s.answer_decision(&review.id, "Reviewed").unwrap();
            assert!(s.answer_decision(&review.id, "Reviewed").is_err());
            drop(s);
            let s = Store::open(&path).unwrap();
            assert!(s.mark_threads_interrupted().unwrap().is_empty());
            assert!(s.open_decisions().unwrap().is_empty());
            assert!(!may_prompt(&s, &blocked));
            assert_eq!(next(&s).unwrap().unwrap().id, related);
            assert_eq!(s.thread(&blocked).unwrap().status, "stopped");
            for card in cards {
                assert_eq!(s.item(&card.id).unwrap().status.as_deref(), Some("expired"));
            }
            return;
        }
        s.set_thread_extra_allow(&independent, &["grant".into()])
            .unwrap();
        assert!(next(&s).unwrap().is_none());
        s.cancel_window(&s.latest_window().unwrap().unwrap().id, now_ms())
            .unwrap();
        assert_eq!(next(&s).unwrap().unwrap().id, independent);
        s.answer_decision(&s.open_decisions().unwrap()[0].id, "Proceed")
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
