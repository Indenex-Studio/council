//! A live ask belongs to one worker. Registration, interruption and routing
//! use the same lock. Only the still-registered waiter can end the wait.
use crate::state::AppState;
use anyhow::Result;
use tokio::sync::oneshot;

pub(crate) struct Waiter {
    thread: String,
    sender: Option<oneshot::Sender<String>>,
}

pub async fn register(
    st: &AppState,
    thread: &str,
    id: &str,
) -> Result<Option<(String, oneshot::Receiver<String>)>> {
    let mut waits = st.decision_waiters.lock().await;
    let before = st.store.thread(thread)?.status;
    if st.store.delivery_paused(thread)?
        || !super::status::RUNNING.contains(&before.as_str())
        || waits.contains_key(id)
        || st.store.decision(id)?.answer.is_some()
    {
        return Ok(None);
    }
    st.store
        .set_thread_status(thread, "waiting_for_you", None)?;
    let (tx, rx) = oneshot::channel();
    waits.insert(
        id.into(),
        Waiter {
            thread: thread.into(),
            sender: Some(tx),
        },
    );
    Ok(Some((before, rx)))
}

pub async fn cancel(st: &AppState, thread: &str, pause: bool) -> Result<()> {
    let mut waits = st.decision_waiters.lock().await;
    if pause {
        st.store.set_delivery_paused(thread, true)?;
    }
    waits.retain(|_, w| w.thread != thread);
    Ok(())
}

pub async fn deliver(st: &AppState, thread: &str, id: &str, text: &str) -> Result<bool> {
    let mut waits = st.decision_waiters.lock().await;
    if st.store.delivery_paused(thread)? || st.store.thread(thread)?.status != "waiting_for_you" {
        return Ok(false);
    }
    Ok(waits
        .get_mut(id)
        .filter(|w| w.thread == thread)
        .and_then(|w| w.sender.take())
        .is_some_and(|tx| tx.send(text.into()).is_ok()))
}

pub async fn finish(st: &AppState, thread: &str, id: &str) -> Result<bool> {
    let mut waits = st.decision_waiters.lock().await;
    if waits.remove(id).is_none() || waits.values().any(|w| w.thread == thread) {
        return Ok(false);
    }
    st.store.finish_decision_wait(thread)
}
