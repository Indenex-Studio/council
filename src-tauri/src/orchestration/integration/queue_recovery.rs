//! Real MCP admission and supervisor hooks, with the repository's fake stdio transport.
use super::*;
use crate::mcp::{Grant, Owner};
use crate::optimization::{admission, notices};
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
async fn committed_done_reaches_dispatch_without_a_coordinator_reply() {
    let root = tempfile::tempdir().unwrap();
    let (st, projects, account) = host(root.path());
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    st.sink_cell
        .set(Arc::new(move |_, event| {
            if event["kind"] == "process" && event["running"] == true {
                tx.send((event["thread_id"].clone(), Instant::now()))
                    .unwrap();
            }
        }))
        .ok()
        .unwrap();
    let first = worker_row(&st, &projects[0], &account);
    let id = dependent(&st, &first).await;
    let next = dependent(&st, &st.store.thread(&id).unwrap()).await;
    projects::start_supervisor(st.clone());
    let start = Instant::now();
    projects::mark_done(&st, &st.sink(), &first.id)
        .await
        .unwrap();
    let (who, when) = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(who, id);
    eprintln!("done to registration {:?}", when.duration_since(start));
    wait_session(&st, &id, "claude-session").await;
    assert_eq!(st.store.thread(&next).unwrap().status, "queued");
    projects::mark_done(&st, &st.sink(), &id).await.unwrap();
    let (who, _) = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(who, next);
    wait_session(&st, &next, "claude-session").await;
    coordinator::start_queued(&st, &st.sink()).await;
    assert!(rx.try_recv().is_err());
    let phase: String = st
        .store
        .conn()
        .query_row(
            "SELECT phase FROM optimization_work_queue WHERE id=?",
            [&id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(phase, "done");
    projects::stop(&st, &next).await.unwrap();
}

#[tokio::test]
async fn crash_after_send_right_is_never_a_retry() {
    let root = tempfile::tempdir().unwrap();
    let (st, projects, account) = host(root.path());
    let parent = worker_row(&st, &projects[0], &account);
    let id = dependent(&st, &parent).await;
    st.store
        .mark_worker_done(&parent.id, parent.generation)
        .unwrap();
    let t = st.store.thread(&id).unwrap();
    assert!(admission::claim(&st, &t).unwrap());
    let path = root.path().join("restart.sqlite");
    st.store.snapshot_to(&path).unwrap();
    let restarted = Arc::new(AppState::new(
        st.paths.clone(),
        Store::open(&path).unwrap(),
        st.settings(),
    ));
    drop(st);
    restarted.store.mark_threads_interrupted().unwrap();
    admission::recover(&restarted).unwrap();
    coordinator::start_queued(&restarted, &restarted.sink()).await;
    heartbeat::tick(&restarted, &restarted.sink(), crate::store::now_ms(), true).await;
    restarted.settings.write().unwrap().heartbeat_minutes = 0;
    coordinator::start_queued(&restarted, &restarted.sink()).await;
    assert_eq!(restarted.store.thread(&id).unwrap().generation, 0);
    assert!(!projects::is_running(&restarted, &id).await);
    let phase: String = restarted
        .store
        .conn()
        .query_row(
            "SELECT phase FROM optimization_work_queue WHERE id=?",
            [&id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(phase, "launch_unknown");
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

fn seat(st: &AppState, project: &str) -> Thread {
    let p = st.store.project(project).unwrap();
    st.store
        .create_thread_kind(
            project,
            "Seat",
            "fixture",
            "codex",
            p.coordinator_account_id.as_deref().unwrap(),
            None,
            "read_only",
            "user",
            "coordinator",
        )
        .unwrap()
}

async fn register_seat(
    st: &AppState,
    c: &Thread,
) -> tokio::sync::mpsc::UnboundedReceiver<worker::Cmd> {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    st.workers.lock().await.insert(
        c.id.clone(),
        worker::Registration::fixture(c.generation, tx),
    );
    rx
}

#[tokio::test]
async fn busy_coordinator_recovers_a_single_batch_after_restart() {
    let root = tempfile::tempdir().unwrap();
    let (st, projects, account) = host(root.path());
    let c = seat(&st, &projects[0]);
    let other = seat(&st, &projects[1]);
    let successful = worker_row(&st, &projects[0], &account);
    let failed = worker_row(&st, &projects[0], &account);
    let passive = worker_row(&st, &projects[0], &account);
    let stale = worker_row(&st, &projects[0], &account);
    st.store
        .set_turn_status(&successful.id, 0, "idle", None, Some("turn-1"))
        .unwrap();
    st.store
        .set_turn_status(
            &failed.id,
            0,
            "failed",
            Some("private diagnosis"),
            Some("turn-2"),
        )
        .unwrap();
    st.store
        .set_run_status(&passive.id, 0, "idle", None)
        .unwrap();
    st.store
        .set_turn_status(&stale.id, 0, "idle", None, Some("old-turn"))
        .unwrap();
    st.store
        .set_run_status(&stale.id, 0, "working", None)
        .unwrap();
    assert!(!st
        .store
        .set_turn_status(&stale.id, 1, "failed", None, Some("stale"))
        .unwrap());
    assert!(notices::pending(&st, &projects[0]));
    assert!(!notices::pending(&st, &projects[1]));
    assert!(notices::take(&st, &st.sink(), &c).is_none(), "busy");
    let path = root.path().join("pending.sqlite");
    st.store.snapshot_to(&path).unwrap();
    let st = Arc::new(AppState::new(
        st.paths.clone(),
        Store::open(&path).unwrap(),
        st.settings(),
    ));
    st.store.mark_threads_interrupted().unwrap();
    let mut messages = register_seat(&st, &c).await;
    st.store
        .set_run_status(&c.id, c.generation, "idle", None)
        .unwrap();
    notices::startup(&st).unwrap();
    notices::startup(&st).unwrap();
    let Some(worker::Cmd::Send(batch)) =
        tokio::time::timeout(Duration::from_secs(2), messages.recv())
            .await
            .unwrap()
    else {
        panic!("expected one notification")
    };
    assert!(
        batch.contains("Thread 1 finished") && batch.contains("Thread 2 failed"),
        "{batch}"
    );
    assert!(
        !batch.contains("Thread 3") && !batch.contains("Thread 4") && !batch.contains("private")
    );
    coordinator::wake(&st, &st.sink(), &c).await;
    assert!(messages.try_recv().is_err());
    assert_eq!(st.store.items(&c.id, None).unwrap().len(), 1);
    assert!(st.store.items(&other.id, None).unwrap().is_empty());
    assert!(!notices::pending(&st, &projects[0]));
}

#[tokio::test]
async fn claim_and_notice_writes_are_atomic() {
    let root = tempfile::tempdir().unwrap();
    let (st, projects, account) = host(root.path());
    let c = seat(&st, &projects[0]);
    let parent = worker_row(&st, &projects[0], &account);
    let id = dependent(&st, &parent).await;
    st.store.conn().execute_batch(
        "CREATE TRIGGER reject_notice BEFORE INSERT ON optimization_notice BEGIN SELECT RAISE(ABORT,'fixture'); END;
         CREATE TRIGGER reject_binding BEFORE INSERT ON optimization_dispatch BEGIN SELECT RAISE(ABORT,'fixture'); END;").unwrap();
    assert!(st
        .store
        .set_turn_status(&parent.id, 0, "idle", None, Some("turn"))
        .is_err());
    assert_eq!(st.store.thread(&parent.id).unwrap().status, "starting");
    assert!(!notices::pending(&st, &c.project_id));
    st.store.mark_worker_done(&parent.id, 0).unwrap();
    assert!(admission::claim(&st, &st.store.thread(&id).unwrap()).is_err());
    let phase: String = st
        .store
        .conn()
        .query_row(
            "SELECT phase FROM optimization_work_queue WHERE id=?",
            [&id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(phase, "queued");
}

#[tokio::test]
async fn failure_releases_other_project_while_its_dependent_stays_held() {
    let root = tempfile::tempdir().unwrap();
    let (st, projects, account) = host(root.path());
    st.settings.write().unwrap().max_workers = 1;
    let c = seat(&st, &projects[0]);
    let mut messages = register_seat(&st, &c).await;
    let failed = worker_row(&st, &projects[0], &account);
    let blocked = dependent(&st, &failed).await;
    let parent = worker_row(&st, &projects[1], &account);
    let ready = dependent(&st, &parent).await;
    st.store.mark_worker_done(&parent.id, 0).unwrap();
    coordinator::start_queued(&st, &st.sink()).await;
    assert_eq!(st.store.thread(&ready).unwrap().generation, 0);
    projects::start_supervisor(st.clone());
    assert!(st
        .store
        .set_turn_status(&failed.id, 0, "failed", None, Some("failure"))
        .unwrap());
    projects::status_changed(&st, &failed.id, "starting", "failed");
    wait_session(&st, &ready, "claude-session").await;
    assert_eq!(st.store.thread(&blocked).unwrap().generation, 0);
    assert!(
        messages.try_recv().is_err(),
        "busy coordinator must not be interrupted"
    );
    assert!(notices::pending(&st, &projects[0]));
    st.store.set_run_status(&c.id, 0, "idle", None).unwrap();
    projects::status_changed(&st, &c.id, "starting", "idle");
    let msg = tokio::time::timeout(Duration::from_secs(2), messages.recv())
        .await
        .unwrap();
    assert!(matches!(msg, Some(worker::Cmd::Send(_))));
    projects::stop(&st, &ready).await.unwrap();
}

#[tokio::test]
async fn same_session_reconnect_keeps_the_original_attempt() {
    let root = tempfile::tempdir().unwrap();
    let (st, projects, account) = host(root.path());
    let first = worker_row(&st, &projects[0], &account);
    let parent = dependent(&st, &first).await;
    let child = dependent(&st, &st.store.thread(&parent).unwrap()).await;
    st.store.mark_worker_done(&first.id, 0).unwrap();
    assert!(admission::claim(&st, &st.store.thread(&parent).unwrap()).unwrap());
    st.store
        .begin_prepared_run(&parent, &account.id, 0, None, true)
        .unwrap();
    st.store
        .set_thread_session(&parent, Some("synthetic"))
        .unwrap();
    st.store
        .set_turn_status(&parent, 1, "failed", None, Some("first"))
        .unwrap();
    admission::observe(&st, &st.store.thread(&parent).unwrap()).unwrap();
    coordinator::start_queued(&st, &st.sink()).await;
    assert_eq!(st.store.thread(&child).unwrap().status, "queued");
    let resumed = st.store.begin_local_run(&parent, &account.id, 1).unwrap();
    assert_eq!(resumed.generation, 2);
    assert!(st.store.mark_worker_done(&parent, 1).is_err());
    st.store.mark_worker_done(&parent, 2).unwrap();
    let saved: (i64, i64) = st
        .store
        .conn()
        .query_row(
            "SELECT attempt,generation FROM optimization_dispatch WHERE id=?",
            [&parent],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(saved, (1, 2));
    heartbeat::tick(&st, &st.sink(), crate::store::now_ms(), true).await;
    wait_session(&st, &child, "claude-session").await;
    projects::stop(&st, &child).await.unwrap();
}

#[tokio::test]
async fn claude_checkout_receipt_does_not_replace_the_input_digest() {
    let root = tempfile::tempdir().unwrap();
    let (st, projects, account) = host(root.path());
    let mut config = projects::project_input(&st.store.project(&projects[0]).unwrap());
    config.github_repo = Some("fixture/repo".into());
    let p = st.store.update_project(&projects[0], &config).unwrap();
    let web = st
        .store
        .insert_thread(
            &p.id,
            "web",
            "probe",
            "claude",
            &account.id,
            None,
            "edit_in_worktree",
            "user",
            "worker",
            true,
        )
        .unwrap();
    st.store
        .queue_cloud_launch(&web, &p, "fixture/web", "main", None, "fixture")
        .unwrap();
    let t = st.store.thread(&web.id).unwrap();
    admission::stage(&st, &t).unwrap();
    let child = dependent(&st, &t).await;
    assert!(admission::claim(&st, &t).unwrap());
    st.store.claim_cloud_queue(&t.id).unwrap().unwrap();
    st.store
        .set_thread_cloud(
            &t.id,
            Some("fixture/repo@aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
            "fixture/web",
            "main",
        )
        .unwrap();
    st.store.begin_cloud_dispatch(&t.id).unwrap();
    st.store
        .save_cloud_receipt(&t.id, "fixture-session")
        .unwrap();
    st.store
        .finish_cloud_launch(&t.id, Some("fixture-session"), None)
        .unwrap();
    coordinator::start_queued(&st, &st.sink()).await;
    assert_eq!(st.store.thread(&child).unwrap().status, "queued");
    st.store.mark_worker_done(&t.id, 0).unwrap();
    coordinator::start_queued(&st, &st.sink()).await;
    wait_session(&st, &child, "claude-session").await;
    projects::stop(&st, &child).await.unwrap();
}
