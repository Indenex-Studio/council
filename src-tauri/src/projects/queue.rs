//! The store owns launch identities. A wakeup only requests a fresh planner
//! check. Never reconstruct a task, resume an old run or replay a cloud turn.
use super::{coordinator, dispatch, worker, AppState, Sink, Thread};
use crate::optimization::admission;
use serde_json::json;
use std::sync::Arc;

const PAGE: i64 = 32;
const STARTS: usize = 8;

/// Startup and slot releases always start with the oldest waiter.
pub async fn start_queued(st: &Arc<AppState>, sink: &Sink) {
    drain(st, sink, false).await;
}

pub(super) async fn catch_up(st: &Arc<AppState>, sink: &Sink) {
    drain(st, sink, true).await;
}

pub(super) fn stage(st: &AppState, sink: &Sink, t: &Thread) -> anyhow::Result<bool> {
    // Never let a rejected new assignment fall through to legacy admission.
    // Return the saved thread to MCP even on failure so it keeps its identity.
    if admission::stage(st, t).is_ok() {
        return Ok(true);
    }
    let msg = "Could not validate this queue entry. Check the task and its prerequisites.";
    if st.store.fail_queued_setup(&t.id, msg)? {
        super::status_changed(st, &t.id, "queued", "failed");
        worker::emit(
            sink,
            &t.id,
            "status",
            json!({"status":"failed","error":msg,"generation":0,"project_id":t.project_id}),
        );
    }
    Ok(false)
}

pub(crate) fn eligible(st: &AppState, t: &Thread) -> bool {
    if !t.cloud && coordinator::running_workers(st, None) >= st.settings().max_workers as usize {
        return false;
    }
    let Some(account) = t.account_id.as_deref() else {
        return false;
    };
    if crate::chats::limits(st)
        .iter()
        .any(|l| l.account_id == account && l.limited)
        || !matches!(
            crate::orchestration::has_exhausted_window(&st.store, account),
            Ok(false)
        )
    {
        return false;
    }
    matches!(dispatch::hold(st, t), Ok(None))
}

async fn drain(st: &Arc<AppState>, sink: &Sink, heartbeat: bool) {
    let mut cursor = st.queue_lock.lock().await;
    let enabled = st.settings().heartbeat_minutes > 0;
    if heartbeat && !enabled {
        return;
    }
    if heartbeat && admission::recover(st).is_err() {
        return;
    }
    // With heartbeat disabled there is no continuation. Preserve the original
    // startup/release pass in that case.
    let limit = if enabled { PAGE } else { -1 };
    let after = if heartbeat { *cursor } else { None };
    let Ok(page) = st.store.queued_page(after, limit) else {
        return;
    };
    let mut remaining = STARTS;
    // Ordinary release scans revisit the head for FIFO, but must not erase
    // the heartbeat's progress through a long prefix of held assignments.
    let advance = heartbeat || cursor.is_none();
    if advance {
        *cursor = None;
    }
    let has_more = page.len() == PAGE as usize;
    for (row, t) in page {
        if advance && enabled && has_more {
            *cursor = Some((t.updated_at.unwrap_or_default(), row));
        }
        // Replan after every reservation, including those made by another
        // project. The launch paths revalidate placement, billing and generation.
        if eligible(st, &t) {
            // Preserve T208's definitive local preflight failure path. No
            // external launch is possible on a rejected route.
            if !t.cloud && enabled {
                if !matches!(admission::can_preflight(st, &t), Ok(true)) {
                    continue;
                }
                let Some(a) = t
                    .account_id
                    .as_deref()
                    .and_then(|id| st.store.account(id).ok())
                else {
                    continue;
                };
                if let Err(e) = crate::orchestration::launch(
                    &st.store,
                    &st.settings(),
                    &a,
                    Some(&t.project_id),
                    Some(&t.id),
                    t.model.as_deref(),
                    None,
                ) {
                    failed(st, sink, &t, &e);
                    continue;
                }
            }
            {
                let registry = st.workers.lock().await;
                if registry.contains_key(&t.id) || !matches!(admission::claim(st, &t), Ok(true)) {
                    continue;
                }
            }
            if t.cloud {
                let _ = super::dispatch_cloud_queue(st, sink, &t).await;
            } else {
                start_local(st, sink, &t).await;
            }
            remaining = remaining.saturating_sub(1);
            if enabled && remaining == 0 {
                // New capacity could make an older skipped row eligible.
                if advance {
                    *cursor = None;
                }
                break;
            }
        }
    }
}

async fn start_local(st: &Arc<AppState>, sink: &Sink, t: &Thread) {
    let started = async {
        let spec = super::worker_spec(st, t).await?;
        worker::spawn_queued(st.clone(), sink.clone(), t, spec).await
    }
    .await;
    if let Err(e) = started {
        failed(st, sink, t, &e);
    }
}

fn failed(st: &AppState, sink: &Sink, t: &Thread, e: &anyhow::Error) {
    let msg = format!("Couldn't start from the queue: {e:#}");
    if st.store.fail_local_start(t, &msg).unwrap_or(false) {
        super::status_changed(st, &t.id, "queued", "failed");
        worker::emit(
            sink,
            &t.id,
            "status",
            json!({"status":"failed","error":msg,"generation":t.generation,"project_id":t.project_id}),
        );
    }
}
