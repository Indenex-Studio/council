//! Real MCP admission and supervisor hooks, with the repository's fake stdio transport.
use super::*;
use crate::mcp::{Grant, Owner};
use crate::projects::{coordinator, heartbeat, StatusChange};
use std::time::Instant;

fn host(root: &Path) -> (Arc<AppState>, [String; 2], Account) {
    let (mut st, mut config, first, _, account) = fixture();
    let state = Arc::get_mut(&mut st).unwrap();
    state.paths = Paths::under(root);
    state.paths.ensure().unwrap();
    let settings = state.settings.get_mut().unwrap();
    settings.notifications = false;
    settings.parking_auto = false;
    settings.index_auto = false;
    config.name = "Second".into();
    config.short = "sc".into();
    let second = state.store.create_project(&config).unwrap();
    (st, [first, second.id], account)
}

async fn dependent(st: &Arc<AppState>, parent: &Thread) -> String {
    let grant = Grant {
        owner: Owner::Coordinator,
        project_id: parent.project_id.clone(),
        thread_id: "caller".into(),
    };
    let child = spawn_via_mcp(
        st,
        &grant,
        json!({"title":"Dependent","task":"probe","provider":"claude",
            "model":"fixture-claude","effort":"medium","cloud":false,
            "dependencies":[parent.id]}),
    )
    .await
    .unwrap();
    assert_eq!(child["status"], "queued");
    child["id"].as_str().unwrap().into()
}

#[tokio::test]
async fn missed_wakeup_without_a_coordinator() {
    let root = tempfile::tempdir().unwrap();
    let (st, projects, account) = host(root.path());
    let (tx, mut starts) = tokio::sync::mpsc::unbounded_channel();
    st.sink_cell
        .set(Arc::new(move |_, e| {
            if e["kind"] == "process" && e["running"] == true {
                tx.send((e["thread_id"].clone(), Instant::now())).unwrap();
            }
        }))
        .ok()
        .unwrap();
    let mut children = vec![];
    for project in projects {
        let parent = worker_row(&st, &project, &account);
        let id = dependent(&st, &parent).await;
        // Commit but deliberately lose the in-memory StatusChange.
        st.store
            .mark_worker_done(&parent.id, parent.generation)
            .unwrap();
        let child = st.store.thread(&id).unwrap();
        assert!(dispatch::hold(&st, &child).unwrap().is_none());
        children.push(id);
    }
    let initial = st.store.change_count();
    st.settings.write().unwrap().heartbeat_minutes = 0;
    for _ in 0..3 {
        heartbeat::tick(&st, &st.sink(), crate::store::now_ms(), true).await;
    }
    assert_eq!(st.store.queued_threads().unwrap().len(), 2);
    assert_eq!(st.store.change_count(), initial);
    assert!(starts.try_recv().is_err());
    st.settings.write().unwrap().heartbeat_minutes = 1;
    let start = Instant::now();
    for _ in 0..3 {
        heartbeat::tick(&st, &st.sink(), crate::store::now_ms(), true).await;
    }
    for id in &children {
        let (dispatched, at) = starts.try_recv().unwrap();
        assert_eq!(&dispatched, id, "global FIFO");
        eprintln!("heartbeat to registration {:?}", at.duration_since(start));
    }
    assert!(starts.try_recv().is_err(), "duplicate registration");
    for id in children {
        wait_session(&st, &id, "claude-session").await;
        assert_eq!(st.store.thread(&id).unwrap().generation, 1);
        projects::stop(&st, &id).await.unwrap();
    }
}

#[tokio::test]
async fn heartbeat_continues_past_held_page() {
    let root = tempfile::tempdir().unwrap();
    let (st, projects, account) = host(root.path());
    let blocked = worker_row(&st, &projects[0], &account);
    for _ in 0..32 {
        dependent(&st, &blocked).await;
    }
    let parent = worker_row(&st, &projects[1], &account);
    let id = dependent(&st, &parent).await;
    st.store
        .mark_worker_done(&parent.id, parent.generation)
        .unwrap();
    coordinator::start_queued(&st, &st.sink()).await;
    assert_eq!(st.store.thread(&id).unwrap().status, "queued");
    heartbeat::tick(&st, &st.sink(), crate::store::now_ms(), true).await;
    wait_session(&st, &id, "claude-session").await;
    assert_eq!(st.store.queued_threads().unwrap().len(), 32);
    projects::stop(&st, &id).await.unwrap();
}

#[tokio::test]
async fn failed_or_idle_is_not_dependency_approval() {
    let root = tempfile::tempdir().unwrap();
    let (st, projects, account) = host(root.path());
    for (project, status) in projects.iter().zip(["idle", "failed"]) {
        let parent = worker_row(&st, project, &account);
        let id = dependent(&st, &parent).await;
        st.store
            .set_run_status(&parent.id, parent.generation, status, None)
            .unwrap();
        coordinator::on_status(
            &st,
            &st.sink(),
            &StatusChange {
                thread_id: parent.id.clone(),
                old: "working".into(),
                new: status.into(),
            },
        )
        .await;
        assert_eq!(st.store.thread(&id).unwrap().status, "queued");
    }
}

#[tokio::test]
async fn stale_local_claim_and_failure_preserve_the_owner_decision() {
    let root = tempfile::tempdir().unwrap();
    let (st, projects, account) = host(root.path());
    let parent = worker_row(&st, &projects[0], &account);
    let id = dependent(&st, &parent).await;
    let selected = st.store.thread(&id).unwrap();
    st.store.mark_worker_done(&id, selected.generation).unwrap();
    assert!(st
        .store
        .begin_prepared_run(&id, &account.id, 0, None, true)
        .is_err());
    assert!(!st.store.fail_local_start(&selected, "stale").unwrap());
    let current = st.store.thread(&id).unwrap();
    assert_eq!(current.status, "done");
    assert_eq!(current.generation, 0);
    assert!(current.error.is_none());
}

#[tokio::test]
async fn failed_queue_admission_signals_after_commit_and_never_retries() {
    let root = tempfile::tempdir().unwrap();
    let (st, projects, account) = host(root.path());
    let parent = worker_row(&st, &projects[0], &account);
    let id = dependent(&st, &parent).await;
    st.store
        .mark_worker_done(&parent.id, parent.generation)
        .unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    *st.status_tx.lock().unwrap() = Some(tx);
    subscription::set(
        &st.store,
        &json!({"account_id":account.id,"provider":"claude",
        "model":"fixture-claude","action":"revoke","transport":"local"}),
    )
    .unwrap();
    coordinator::start_queued(&st, &st.sink()).await;
    let event = rx.try_recv().unwrap();
    assert_eq!(event.thread_id, id);
    assert_eq!(event.new, "failed");
    assert_eq!(st.store.thread(&id).unwrap().status, "failed");
    coordinator::on_status(&st, &st.sink(), &event).await;
    assert_eq!(st.store.thread(&id).unwrap().generation, 0);
    assert!(rx.try_recv().is_err());
}
