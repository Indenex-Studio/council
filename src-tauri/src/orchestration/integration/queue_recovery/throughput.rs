//! A slot release must reach ready work behind a full page of held work.
use super::*;
use crate::projects::throughput;

#[tokio::test]
async fn release_starts_ready_work_behind_a_page_of_held_work() {
    let root = tempfile::tempdir().unwrap();
    let (st, projects, account) = host(root.path());
    let (tx, mut starts) = tokio::sync::mpsc::unbounded_channel();
    st.sink_cell
        .set(Arc::new(move |_, e| {
            if e["kind"] == "process" && e["running"] == true {
                tx.send(e["thread_id"].clone()).unwrap();
            }
        }))
        .ok()
        .unwrap();
    let blocked = worker_row(&st, &projects[0], &account);
    // Two full pages of held dependents ahead of the ready one.
    for _ in 0..2 * admission::PAGE_SIZE {
        dependent(&st, &blocked).await;
    }
    let parent = worker_row(&st, &projects[1], &account);
    let ready = dependent(&st, &parent).await;
    st.store.mark_worker_done(&parent.id, parent.generation).unwrap();
    // A release pass starts at the head, never from a heartbeat cursor.
    coordinator::start_queued(&st, &st.sink()).await;
    assert_eq!(starts.try_recv().unwrap(), json!(ready));
    assert!(starts.try_recv().is_err());
    // Every enrolled worker recorded its queue entry for wait measurements.
    let events = throughput::events(&st.store.conn(), i64::MAX).unwrap();
    let queued = events.iter().filter(|e| e.kind == throughput::Kind::Queued).count();
    assert_eq!(queued, 2 * admission::PAGE_SIZE + 1);
}
