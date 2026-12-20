//! The store owns launch identities. A wakeup only requests a fresh planner
//! check. Never reconstruct a task, resume an old run or replay a cloud turn.
use super::{coordinator, dispatch, worker, AppState, Sink, Thread};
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

fn eligible(st: &AppState, t: &Thread) -> bool {
    if !t.cloud && coordinator::running_workers(st, None) >= st.settings().max_workers as usize {
        return false;
    }
    let Some(account) = t.account_id.as_deref() else {
        return false;
    };
    if crate::chats::limits(st)
        .iter()
        .any(|l| l.account_id == account && l.limited)
        || matches!(
            crate::orchestration::has_exhausted_window(&st.store, account),
            Ok(true)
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
    // With heartbeat disabled there is no continuation. Preserve the original
    // startup/release pass in that case.
    let limit = if enabled { PAGE } else { -1 };
    let after = if heartbeat { *cursor } else { None };
    let Ok(page) = st.store.queued_page(after, limit) else {
        return;
    };
    let mut remaining = STARTS;
    *cursor = None;
    let count = page.len();
    for (index, (row, t)) in page.into_iter().enumerate() {
        // Replan after every reservation, including those made by another
        // project. The launch paths revalidate placement, billing and generation.
        if eligible(st, &t) {
            if t.cloud {
                let _ = super::dispatch_cloud_queue(st, sink, &t).await;
            } else {
                start_local(st, sink, &t).await;
            }
            if enabled {
                remaining -= 1;
            }
        }
        if remaining == 0 || (index + 1 == PAGE as usize && enabled) {
            if index + 1 < count || count == PAGE as usize {
                *cursor = Some((t.updated_at.unwrap_or_default(), row));
            }
            break;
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
}
