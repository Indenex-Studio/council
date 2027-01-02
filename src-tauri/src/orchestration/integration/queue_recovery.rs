//! Real MCP admission and supervisor hooks, with the repository's fake stdio transport.
use super::*;
use crate::mcp::{Grant, Owner};
use crate::optimization::{admission, completion, notices};
use crate::projects::{coordinator, heartbeat, StatusChange};
use std::time::Instant;

mod delivery_receipts;
mod hold_acknowledgement;
mod leftovers;

mod prerequisites;
mod reservation_release;
mod throughput;
mod review_delivery;

fn host(root: &Path) -> (Arc<AppState>, [String; 2], Account) {
    let (mut st, mut config, first, _, account) = fixture();
    let state = Arc::get_mut(&mut st).unwrap();
    state.paths = Paths::under(root);
    state.paths.ensure().unwrap();
    let settings = state.settings.get_mut().unwrap();
    settings.notifications = false;
    settings.parking_auto = false;
    settings.index_auto = false;
    // These tests count store writes per heartbeat; handoffs (on by default) record when they
    // were turned on at the first one.
    settings.autonomous_handoffs = false;
    config.name = "Second".into();
    config.short = "sc".into();
    let second = state.store.create_project(&config).unwrap();
    (st, [first, second.id], account)
}

fn repository(st: &AppState, root: &Path, project: &str) {
    let path = root.join(project);
    std::fs::create_dir_all(&path).unwrap();
    projects::git::git(&path, &["init", "-b", "main"]).unwrap();
    commit_fixture(&path);
    let mut config = projects::project_input(&st.store.project(project).unwrap());
    config.repo_path = Some(path.to_str().unwrap().into());
    config.base_branch = Some("main".into());
    st.store.update_project(project, &config).unwrap();
}

fn commit_fixture(path: &Path) {
    projects::git::git(
        path,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "--allow-empty",
            "-m",
            "synthetic result",
        ],
    )
    .unwrap();
}

async fn dependent(st: &Arc<AppState>, parent: &Thread) -> String {
    let child = submit(st, parent).await;
    assert_eq!(child["status"], "queued");
    child["id"].as_str().unwrap().into()
}

async fn submit(st: &Arc<AppState>, parent: &Thread) -> Value {
    let grant = Grant {
        owner: Owner::Coordinator,
        project_id: parent.project_id.clone(),
        thread_id: "caller".into(),
    };
    spawn_via_mcp(
        st,
        &grant,
        json!({"title":"Dependent","task":"probe","provider":"claude",
            "model":"fixture-claude","effort":"medium","cloud":false,
            "dependencies":[parent.id]}),
    )
    .await
    .unwrap()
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
    for full in [false, true, false] {
        heartbeat::tick(&st, &st.sink(), crate::store::now_ms(), full).await;
    }
    assert_eq!(st.store.queued_threads().unwrap().len(), 2);
    assert_eq!(st.store.change_count(), initial);
    assert!(starts.try_recv().is_err());
    st.settings.write().unwrap().heartbeat_minutes = 5;
    assert!(st.pending_notes.lock().unwrap().is_empty());
    let start = Instant::now();
    heartbeat::tick(&st, &st.sink(), crate::store::now_ms(), false).await;
    for id in &children {
        let (dispatched, at) = starts.try_recv().unwrap();
        assert_eq!(&dispatched, id, "global FIFO");
        eprintln!("heartbeat to registration {:?}", at.duration_since(start));
    }
    for _ in 0..2 {
        heartbeat::tick(&st, &st.sink(), crate::store::now_ms(), false).await;
    }
    assert!(starts.try_recv().is_err(), "duplicate registration");
    eprintln!(
        "{} expected registrations, 0 duplicates over three ticks",
        children.len()
    );
    for id in children {
        wait_session(&st, &id, "claude-session").await;
        assert_eq!(st.store.thread(&id).unwrap().generation, 1);
        projects::stop(&st, &id).await.unwrap();
    }
}

#[tokio::test]
async fn two_projects_replay_committed_done_once_across_two_restarts() {
    let root = tempfile::tempdir().unwrap();
    let (st, projects, account) = host(root.path());
    let mut expected = Vec::new();
    for project in &projects {
        repository(&st, root.path(), project);
        let first = worker_row(&st, project, &account);
        let parent = dependent(&st, &first).await;
        let child = dependent(&st, &st.store.thread(&parent).unwrap()).await;
        st.store.mark_worker_done(&first.id, 0).unwrap();
        let selected = st.store.thread(&parent).unwrap();
        assert!(admission::claim(&st, &selected).unwrap());
        st.store
            .begin_prepared_run(&parent, &account.id, 0, None, true)
            .unwrap();
        assert!(
            !admission::claim(&st, &selected).unwrap(),
            "stale selection"
        );
        let t = st.store.thread(&parent).unwrap();
        commit_fixture(Path::new(t.worktree_path.as_deref().unwrap()));
        let head = projects::current_head(&st, &t).await.unwrap();
        let proof = completion::verify(&st, &t).await.unwrap();
        // Crash after the atomic completion write, before status_changed.
        assert!(st.store.finish_worker(&parent, 1, Some(&proof)).unwrap());
        let (revision, sha): (String, String) = st
            .store
            .conn()
            .query_row(
                "SELECT revision,sha FROM optimization_result WHERE id=?",
                [&parent],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(sha, head);
        assert_eq!(revision.len(), 64);
        assert_ne!(revision, sha);
        let phase: String = st
            .store
            .conn()
            .query_row(
                "SELECT phase FROM optimization_work_queue WHERE id=?",
                [&parent],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(phase, "done");
        expected.push((parent, child));
    }
    let paths = st.paths.clone();
    let settings = st.settings();
    let first = root.path().join("committed.sqlite");
    let second = root.path().join("registered.sqlite");
    st.store.snapshot_to(&first).unwrap();
    drop(st);
    let (tx, mut starts) = tokio::sync::mpsc::unbounded_channel();
    for (index, path) in [&first, &second].into_iter().enumerate() {
        let store = Store::open(path).unwrap();
        store.mark_threads_interrupted().unwrap();
        let st = Arc::new(AppState::new(paths.clone(), store, settings.clone()));
        let tx = tx.clone();
        st.sink_cell
            .set(Arc::new(move |_, event| {
                if event["kind"] == "process" && event["running"] == true {
                    tx.send(event["thread_id"].clone()).unwrap();
                }
            }))
            .ok()
            .unwrap();
        admission::recover(&st).unwrap();
        for (parent, _) in &expected {
            let phase: String = st
                .store
                .conn()
                .query_row(
                    "SELECT phase FROM optimization_work_queue WHERE id=?",
                    [parent],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(phase, "done");
        }
        coordinator::start_queued(&st, &st.sink()).await;
        notices::startup(&st).unwrap();
        for _ in 0..3 {
            heartbeat::tick(&st, &st.sink(), crate::store::now_ms(), true).await;
        }
        for (_, child) in &expected {
            if index == 0 {
                assert_eq!(starts.try_recv().unwrap(), *child);
                wait_session(&st, child, "claude-session").await;
            }
            assert_eq!(st.store.thread(child).unwrap().generation, 1);
        }
        assert!(starts.try_recv().is_err(), "duplicate after restart");
        if index == 0 {
            st.store.snapshot_to(&second).unwrap();
            for (_, child) in &expected {
                projects::stop(&st, child).await.unwrap();
            }
        }
    }
    eprintln!("two projects, two restarts, one registration per project, 0 duplicates");
}

#[tokio::test]
async fn proof_guard_rolls_back_result_and_rejects_changed_input() {
    let root = tempfile::tempdir().unwrap();
    let (st, projects, account) = host(root.path());
    repository(&st, root.path(), &projects[0]);
    let c = seat(&st, &projects[0]);
    st.store.set_run_status(&c.id, 0, "idle", None).unwrap();
    let first = worker_row(&st, &projects[0], &account);
    let parent = dependent(&st, &first).await;
    let child = dependent(&st, &st.store.thread(&parent).unwrap()).await;
    st.store.mark_worker_done(&first.id, 0).unwrap();
    assert!(admission::claim(&st, &st.store.thread(&parent).unwrap()).unwrap());
    st.store
        .begin_prepared_run(&parent, &account.id, 0, None, true)
        .unwrap();
    let t = st.store.thread(&parent).unwrap();
    commit_fixture(Path::new(t.worktree_path.as_deref().unwrap()));
    let proof = completion::verify(&st, &t).await.unwrap();
    st.store
        .conn()
        .execute_batch(
            "CREATE TEMP TRIGGER reject_result BEFORE INSERT ON optimization_result
        BEGIN SELECT RAISE(ABORT,'fixture'); END;",
        )
        .unwrap();
    assert!(st.store.finish_worker(&parent, 1, Some(&proof)).is_err());
    assert_eq!(st.store.thread(&parent).unwrap(), t);
    let state = || {
        st.store.conn().query_row(
        "SELECT phase,(SELECT COUNT(*) FROM optimization_result) FROM optimization_work_queue WHERE id=?",
        [&parent],|r|Ok((r.get::<_,String>(0)?,r.get::<_,i64>(1)?))).unwrap()
    };
    assert_eq!(state(), ("uncertain".into(), 0));
    st.store
        .conn()
        .execute_batch("DROP TRIGGER temp.reject_result")
        .unwrap();
    // Change only the planner facts. The worker and output still match.
    st.store
        .conn()
        .execute(
            "UPDATE orchestration_tasks SET body=json_set(body,'$.priority',13) WHERE id=?",
            [&parent],
        )
        .unwrap();
    assert!(!st.store.finish_worker(&parent, 1, Some(&proof)).unwrap());
    assert_eq!(state(), ("uncertain".into(), 0));
    assert!(notices::take(&st, &st.sink(), &c)
        .unwrap()
        .prompt
        .contains("output verification"));
    // Even an immediately submitted worker must see the outstanding hold.
    let later = dependent(&st, &st.store.thread(&parent).unwrap()).await;
    admission::recover(&st).unwrap();
    coordinator::start_queued(&st, &st.sink()).await;
    for id in [child, later] {
        assert_eq!(st.store.thread(&id).unwrap().status, "queued");
    }
}

#[tokio::test]
async fn heartbeat_continues_past_held_page() {
    let root = tempfile::tempdir().unwrap();
    let (st, projects, account) = host(root.path());
    let quiet = seat(&st, &projects[0]);
    st.store
        .set_thread_session(&quiet.id, Some("codex-session"))
        .unwrap();
    st.store
        .set_thread_worktree(&quiet.id, root.path().to_str().unwrap(), None, None)
        .unwrap();
    st.store
        .set_run_status(&quiet.id, quiet.generation, "stopped", None)
        .unwrap();
    let blocked = worker_row(&st, &projects[0], &account);
    for _ in 0..64 {
        dependent(&st, &blocked).await;
    }
    let parent = worker_row(&st, &projects[1], &account);
    let id = dependent(&st, &parent).await;
    st.store
        .mark_worker_done(&parent.id, parent.generation)
        .unwrap();
    // No notifications. Each tick should visit only one page, even though
    // two projects exist and the first has a resumable coordinator.
    assert!(st.pending_notes.lock().unwrap().is_empty());
    assert!(!notices::pending(&st, &quiet.project_id));
    let initial = st.store.change_count();
    for _ in 0..2 {
        heartbeat::tick(&st, &st.sink(), crate::store::now_ms(), false).await;
        assert_eq!(st.store.thread(&id).unwrap().status, "queued");
        assert_eq!(st.store.change_count(), initial);
        assert!(
            st.codex_probes.load(std::sync::atomic::Ordering::Relaxed) == 0,
            "idle provider probe"
        );
        assert!(st.workers.lock().await.is_empty());
    }
    // An ordinary release starts from the oldest waiters and reads on past
    // held pages, so ready work never waits for the heartbeat cursor.
    coordinator::start_queued(&st, &st.sink()).await;
    wait_session(&st, &id, "claude-session").await;
    assert_eq!(st.store.queued_threads().unwrap().len(), 64);
    assert!(st.codex_probes.load(std::sync::atomic::Ordering::Relaxed) == 0);
    projects::stop(&st, &id).await.unwrap();
}

#[tokio::test]
async fn dispatch_health_probe_never_reserves_or_starts_ready_work() {
    let root = tempfile::tempdir().unwrap();
    let (st, projects, account) = host(root.path());
    let parent = worker_row(&st, &projects[0], &account);
    let ready = dependent(&st, &parent).await;
    st.store.mark_worker_done(&parent.id, 0).unwrap();
    let blocked = worker_row(&st, &projects[1], &account);
    let held = dependent(&st, &blocked).await;
    let page = admission::page(&st.store, Default::default(), true).unwrap();
    assert_eq!(page.len(), 2);
    let mut evidence = projects::queue_health::Evidence::new();
    projects::queue::probe(&st, page, &mut evidence).await;
    assert_eq!(evidence.len(), 2);
    assert_eq!(evidence[&(projects[0].clone(), ready.clone(), 0)], Some(true));
    assert_eq!(evidence[&(projects[1].clone(), held, 0)], Some(false));
    let untouched: bool = st
        .store
        .conn()
        .query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM optimization_dispatch) AND NOT EXISTS(
                SELECT 1 FROM optimization_work_queue WHERE phase<>'queued' OR generation<>0)",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(untouched);
    assert!(st.workers.lock().await.is_empty());
    assert_eq!(st.store.thread(&ready).unwrap().status, "queued");
    // The probe must leave the real claim available.
    assert!(admission::claim(&st, &st.store.thread(&ready).unwrap()).unwrap());
}

#[tokio::test]
async fn heartbeat_samples_holds_and_wakes_without_consuming_them() {
    let root = tempfile::tempdir().unwrap();
    let (st, projects, account) = host(root.path());
    // A seat that is still starting. It cannot take a note yet.
    let c = seat(&st, &projects[0]);
    let blocked = worker_row(&st, &projects[0], &account);
    dependent(&st, &blocked).await;
    let failed = worker_row(&st, &projects[0], &account);
    st.store
        .set_turn_status(&failed.id, 0, "failed", None, Some("turn"))
        .unwrap();
    let initial = st.store.change_count();
    heartbeat::tick(&st, &st.sink(), crate::store::now_ms(), false).await;
    assert_eq!(st.store.change_count(), initial);
    assert!(notices::pending(&st, &projects[0]));
    assert!(st.store.items(&c.id, None).unwrap().is_empty());
    assert!(st.pending_notes.lock().unwrap().is_empty());
    {
        let state = st.dispatch_health.lock().unwrap();
        let expected = crate::optimization::dispatch_health::DispatchHealth {
            held_tasks: 1,
            unacknowledged_wakes: 1,
            held_wakes: 1,
            ..Default::default()
        };
        assert_eq!(state.last(&projects[0]), Some(&expected));
        assert_eq!(state.last(&projects[1]), Some(&Default::default()));
    }
    st.settings.write().unwrap().heartbeat_minutes = 0;
    heartbeat::tick(&st, &st.sink(), crate::store::now_ms(), false).await;
    let state = st.dispatch_health.lock().unwrap();
    assert!(state.last(&projects[0]).is_none(), "switched off");
}

#[tokio::test]
async fn dispatch_health_stays_quiet_after_one_cycle_of_45_held_tasks() {
    let root = tempfile::tempdir().unwrap();
    let (st, projects, account) = host(root.path());
    let blocked = [
        worker_row(&st, &projects[0], &account),
        worker_row(&st, &projects[1], &account),
    ];
    for i in 0..45 {
        dependent(&st, &blocked[i % 2]).await;
    }
    let initial = st.store.change_count();
    // Two bounded passes cover the queue. Logging starts with the second.
    for (tick, expected) in [0, 2, 2, 2, 2, 2, 2].into_iter().enumerate() {
        heartbeat::tick(&st, &st.sink(), crate::store::now_ms(), false).await;
        let state = st.dispatch_health.lock().unwrap();
        assert_eq!(state.lines.len(), expected, "tick {tick}: {:?}", state.lines);
    }
    {
        let state = st.dispatch_health.lock().unwrap();
        for (project, held) in projects.iter().zip([23, 22]) {
            let health = state.last(project).unwrap();
            assert_eq!((health.held_tasks, health.unknown_tasks), (held, 0));
        }
        assert!(state.lines.iter().all(|l| l.contains("\"not_visited\":0")));
    }
    assert_eq!(st.store.change_count(), initial);
    assert!(st.workers.lock().await.is_empty());
}

#[tokio::test]
async fn mixed_queue_resumes_after_partial_and_full_fifo_pages() {
    let root = tempfile::tempdir().unwrap();
    let (st, projects, account) = host(root.path());
    let blocked = worker_row(&st, &projects[0], &account);
    let mut expected = Vec::new();
    for i in 0..41 {
        // Assignments created with recovery disabled retain their native guards.
        st.settings.write().unwrap().heartbeat_minutes = if i % 3 == 0 { 0 } else { 5 };
        expected.push(dependent(&st, &blocked).await);
    }
    st.settings.write().unwrap().heartbeat_minutes = 5;
    // Exercise the row ID tiebreaker and the eight-start continuation.
    st.store
        .conn()
        .execute("UPDATE threads SET updated_at=1 WHERE status='queued'", [])
        .unwrap();
    let mut cursor = Default::default();
    let mut seen = Vec::new();
    for (size, consumed) in [(32, 8), (32, 32), (1, 1), (0, 0)] {
        let page = admission::page(&st.store, cursor, true).unwrap();
        assert_eq!(page.len(), size);
        for selection in page.into_iter().take(consumed) {
            cursor = selection.after;
            assert_eq!(selection.entry.is_some(), seen.len() % 3 != 0);
            seen.push(selection.worker.unwrap().id);
        }
    }
    assert_eq!(seen, expected);
}

#[tokio::test]
async fn recovery_pages_past_held_history_before_classifying_uncertain_delivery() {
    let root = tempfile::tempdir().unwrap();
    let (st, projects, account) = host(root.path());
    let blocked = worker_row(&st, &projects[0], &account);
    for _ in 0..admission::PAGE_SIZE {
        dependent(&st, &blocked).await;
    }
    let parent = worker_row(&st, &projects[1], &account);
    let child = dependent(&st, &parent).await;
    st.store.mark_worker_done(&parent.id, 0).unwrap();
    assert!(admission::claim(&st, &st.store.thread(&child).unwrap()).unwrap());
    for expected in ["uncertain", "launch_unknown", "launch_unknown"] {
        heartbeat::tick(&st, &st.sink(), crate::store::now_ms(), false).await;
        let phase: String = st
            .store
            .conn()
            .query_row(
                "SELECT phase FROM optimization_work_queue WHERE id=?",
                [&child],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(phase, expected);
        assert_eq!(st.store.thread(&child).unwrap().generation, 0);
        assert!(st.workers.lock().await.is_empty());
    }
}

#[tokio::test]
async fn changed_worker_or_binding_abandons_only_the_unsent_attempt() {
    for table in ["threads", "optimization_dispatch"] {
        let root = tempfile::tempdir().unwrap();
        let (st, projects, account) = host(root.path());
        let parent = worker_row(&st, &projects[0], &account);
        let child = dependent(&st, &parent).await;
        let later = dependent(&st, &parent).await;
        st.store.mark_worker_done(&parent.id, 0).unwrap();
        let page = admission::page(&st.store, Default::default(), true).unwrap();
        let selected = &page[0];
        let t = selected.worker.as_ref().unwrap();
        assert_eq!(t.id, child);
        st.store
            .conn()
            .execute_batch(&format!(
                "CREATE TEMP TRIGGER change_generation AFTER INSERT ON optimization_dispatch
             BEGIN UPDATE {table} SET generation=generation+1 WHERE id=NEW.id; END;"
            ))
            .unwrap();
        assert!(admission::claim_selected(&st, t, selected.entry.as_ref()).is_err());
        let phase: (String, i64) = st
            .store
            .conn()
            .query_row(
                "SELECT phase,generation FROM optimization_work_queue WHERE id=?",
                [&child],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(phase, ("queued".into(), 1));
        assert!(!admission::claim_selected(&st, t, selected.entry.as_ref()).unwrap());
        let next = admission::page(&st.store, Default::default(), true).unwrap();
        assert_eq!(
            next[0].worker.as_ref().unwrap().id,
            later,
            "requeue at tail"
        );
        assert!(st.workers.lock().await.is_empty());
    }
}

#[tokio::test]
async fn candidate_counts_once_at_the_256_entry_limit_and_refuses_overflow() {
    let root = tempfile::tempdir().unwrap();
    let (st, projects, account) = host(root.path());
    let t = queued_web(&st, &projects[0], &account, "fixture/limit");
    // No provider or live workers. Populate independent reservation evidence.
    st.store
        .conn()
        .execute(
            "WITH RECURSIVE rows(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM rows WHERE n<256)
         INSERT INTO optimization_work_queue(project,id,definition,generation,phase,starts)
         SELECT ?1,'held-'||n,json_set(q.definition,'$.id','held-'||n,'$.project',?1),1,'running',1
         FROM rows CROSS JOIN optimization_work_queue q WHERE q.id=?2",
            [&projects[1], &t.id],
        )
        .unwrap();
    let error = admission::claim(&st, &t).unwrap_err();
    assert!(error.is::<admission::ContextLimit>() && error.to_string().contains("256"));
    let unchanged: bool = st.store.conn().query_row(
        "SELECT phase='queued' AND generation=0 AND NOT EXISTS(SELECT 1 FROM optimization_dispatch)
         FROM optimization_work_queue WHERE id=?", [&t.id], |r| r.get(0)).unwrap();
    assert!(unchanged);
    st.store
        .conn()
        .execute(
            "DELETE FROM optimization_work_queue WHERE id='held-256'",
            [],
        )
        .unwrap();
    assert!(admission::claim(&st, &t).unwrap());
    assert!(!admission::claim(&st, &t).unwrap());
}

#[tokio::test]
async fn committed_done_reaches_dispatch_without_a_coordinator_reply() {
    let root = tempfile::tempdir().unwrap();
    let (st, projects, account) = host(root.path());
    repository(&st, root.path(), &projects[0]);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let (done, mut commits) = tokio::sync::mpsc::unbounded_channel();
    st.sink_cell
        .set(Arc::new(move |_, event| {
            // mark_done emits this after commit and before status_changed.
            if event["kind"] == "status" && event["status"] == "done" {
                done.send((event["thread_id"].clone(), Instant::now()))
                    .unwrap();
            }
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
    projects::mark_done(&st, &st.sink(), &first.id)
        .await
        .unwrap();
    let (parent, start) = commits.try_recv().unwrap();
    assert_eq!(parent, first.id);
    let (who, when) = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(who, id);
    eprintln!(
        "committed done to registration {:?}",
        when.duration_since(start)
    );
    wait_session(&st, &id, "claude-session").await;
    assert_eq!(st.store.thread(&next).unwrap().status, "queued");
    commit_fixture(Path::new(
        st.store
            .thread(&id)
            .unwrap()
            .worktree_path
            .as_deref()
            .unwrap(),
    ));
    projects::mark_done(&st, &st.sink(), &id).await.unwrap();
    let (parent, start) = commits.try_recv().unwrap();
    assert_eq!(parent, id);
    let (who, when) = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(who, next);
    eprintln!(
        "committed done to registration {:?}",
        when.duration_since(start)
    );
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
async fn saved_attempt_precedes_send_and_failed_authorization_never_dispatches() {
    let root = tempfile::tempdir().unwrap();
    let (st, projects, account) = host(root.path());
    let parent = worker_row(&st, &projects[0], &account);
    let child = dependent(&st, &parent).await;
    st.store.mark_worker_done(&parent.id, 0).unwrap();
    // Abort only when the original attempt was already bound at begin_launch.
    // The claim must survive this rollback, but no worker may be registered.
    st.store.conn().execute_batch(
        "CREATE TEMP TRIGGER reject_bound_send BEFORE UPDATE OF phase ON optimization_work_queue
         WHEN OLD.phase='unsent' AND NEW.phase='uncertain' AND EXISTS(
           SELECT 1 FROM optimization_dispatch d WHERE d.id=OLD.id AND d.project=OLD.project
           AND d.revision=json_extract(OLD.definition,'$.input_revision')
           AND d.attempt=OLD.generation AND d.generation=1)
         BEGIN SELECT RAISE(ABORT,'fixture'); END;").unwrap();
    coordinator::start_queued(&st, &st.sink()).await;
    let binding = || {
        st.store
            .conn()
            .query_row(
                "SELECT d.attempt,q.generation,q.phase FROM optimization_dispatch d
         JOIN optimization_work_queue q ON q.project=d.project AND q.id=d.id WHERE d.id=?",
                [&child],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                },
            )
            .unwrap()
    };
    assert_eq!(binding(), (1, 1, "queued".into()));
    assert_eq!(st.store.thread(&child).unwrap().generation, 0);
    assert!(!projects::is_running(&st, &child).await);
    st.store
        .conn()
        .execute_batch("DROP TRIGGER temp.reject_bound_send")
        .unwrap();
    coordinator::start_queued(&st, &st.sink()).await;
    wait_session(&st, &child, "claude-session").await;
    assert_eq!(binding(), (2, 2, "uncertain".into()));
    assert_eq!(st.store.thread(&child).unwrap().generation, 1);
    projects::stop(&st, &child).await.unwrap();
}

#[tokio::test]
async fn crash_after_send_right_is_never_a_retry() {
    let root = tempfile::tempdir().unwrap();
    let (st, projects, account) = host(root.path());
    let c = seat(&st, &projects[0]);
    st.store.set_run_status(&c.id, 0, "idle", None).unwrap();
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
    admission::recover(&restarted).unwrap();
    let batch = notices::take(&restarted, &restarted.sink(), &c).unwrap();
    assert!(batch.prompt.contains("uncertain delivery"));
    assert!(!notices::pending(&restarted, &projects[0]));
    subscription::set(
        &restarted.store,
        &json!({"account_id":account.id,"provider":"claude",
        "model":"fixture-claude","action":"revoke","transport":"local"}),
    )
    .unwrap();
    coordinator::start_queued(&restarted, &restarted.sink()).await;
    heartbeat::tick(&restarted, &restarted.sink(), crate::store::now_ms(), true).await;
    restarted.settings.write().unwrap().heartbeat_minutes = 0;
    coordinator::start_queued(&restarted, &restarted.sink()).await;
    assert_eq!(restarted.store.thread(&id).unwrap().generation, 0);
    assert_eq!(restarted.store.thread(&id).unwrap().status, "queued");
    assert!(!notices::pending(&restarted, &projects[0]));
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
                request: None,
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
    st.store.set_thread_session(&c.id, Some("used-before")).unwrap();
    // Every account is out, so none can take over (see `projects::seat_move`).
    for a in st.store.accounts().unwrap() {
        crate::chats::set_limit(&st, &st.sink(), &a.id, true, None);
    }
    coordinator::wake(&st, &st.sink(), &c).await;
    assert!(messages.try_recv().is_err());
    assert!(notices::pending(&st, &projects[0]));
    st.limits.lock().unwrap().clear();
    notices::startup(&st).unwrap();
    notices::startup(&st).unwrap();
    let Some(worker::Cmd::Send(batch)) =
        tokio::time::timeout(Duration::from_secs(2), messages.recv())
            .await
            .unwrap()
    else {
        panic!("expected one notification")
    };
    let batch = batch.text;
    assert!(
        batch.contains("Thread 1 finished") && batch.contains("Thread 2 failed"),
        "{batch}"
    );
    assert!(
        !batch.contains("Thread 3") && !batch.contains("Thread 4") && !batch.contains("private")
    );
    coordinator::wake(&st, &st.sink(), &c).await;
    assert!(messages.try_recv().is_err());
    let items = st.store.items(&c.id, None).unwrap();
    assert_eq!(items.iter().map(|i| i.kind.as_str()).collect::<Vec<_>>(), ["system", "note"], "told that it is out of usage, then the batch");
    assert!(st.store.items(&other.id, None).unwrap().is_empty());
    assert!(!notices::pending(&st, &projects[0]));
    // A second report for the same failed turn can carry more detail.
    st.store
        .set_turn_status(&failed.id, 0, "failed", Some("detail"), Some("turn-2"))
        .unwrap();
    assert!(!notices::pending(&st, &projects[0]));
}

#[tokio::test]
async fn disabled_from_start_is_inert() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::in_memory().unwrap();
    let initial = store.change_count();
    let st = Arc::new(AppState::new(
        Paths::under(root.path()),
        store,
        Settings {
            heartbeat_minutes: 0,
            ..Default::default()
        },
    ));
    admission::recover(&st).unwrap();
    notices::startup(&st).unwrap();
    heartbeat::tick(&st, &st.sink(), crate::store::now_ms(), false).await;
    heartbeat::tick(&st, &st.sink(), crate::store::now_ms(), true).await;
    assert_eq!(st.store.change_count(), initial);
    assert_eq!(
        st.store
            .conn()
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE name LIKE 'optimization_%'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        0
    );
}

#[tokio::test]
async fn failed_stage_cannot_dispatch_as_legacy_work() {
    let root = tempfile::tempdir().unwrap();
    let (st, projects, account) = host(root.path());
    let parent = worker_row(&st, &projects[0], &account);
    st.store.conn().execute_batch(
        "CREATE TRIGGER reject_queue BEFORE INSERT ON optimization_work_queue BEGIN SELECT RAISE(ABORT,'fixture'); END;").unwrap();
    let t = submit(&st, &parent).await;
    assert_eq!(t["status"], "failed");
    st.store.mark_worker_done(&parent.id, 0).unwrap();
    coordinator::start_queued(&st, &st.sink()).await;
    let current = st.store.thread(t["id"].as_str().unwrap()).unwrap();
    assert_eq!(current.status, "failed");
    assert_eq!(current.generation, 0);
}

/// Every cloud review that ended was announced as "blocked" to its coordinator.
#[tokio::test]
async fn a_finished_cloud_review_is_not_called_blocked() {
    // Backend, status, whether it reviews a worker, and what the coordinator is told.
    let cases = [
        ("codex", "idle", true, "finished its review turn. Council records the verdict"),
        ("codex", "failed", true, "Current remote status unknown"),
        ("claude", "failed", true, "stopped before it finished"),
        // An investigation has no verdict that Council could record: its result needs a reader.
        ("claude", "idle", false, "finished a turn. Check its result with read_worker"),
    ];
    for (backend, status, review, expected) in cases {
        let root = tempfile::tempdir().unwrap();
        let (st, projects, account) = host(root.path());
        let c = seat(&st, &projects[0]);
        st.store.set_run_status(&c.id, 0, "idle", None).unwrap();
        let t = worker_row(&st, &projects[0], &account);
        let facts = if review { json!({"review_of":"reviewed"}) } else { json!({}) };
        let origin = if review { "cloud-review" } else { "coordinator" };
        st.store.conn().execute("UPDATE threads SET cloud=1,profile='read_only',backend=?2,created_by=?3 WHERE id=?1", [t.id.as_str(), backend, origin]).unwrap();
        st.store.conn().execute("INSERT OR REPLACE INTO orchestration_tasks(id,body) VALUES(?1,?2)", [&t.id, &facts.to_string()]).unwrap();
        st.store.set_turn_status(&t.id, 0, status, None, Some("fixture-turn")).unwrap();
        assert!(notices::take(&st, &st.sink(), &c).is_some(), "{backend} {status} {review}");
        let notes: String = st.store.items(&c.id, None).unwrap().into_iter().map(|i| i.text).collect();
        assert!(notes.contains(expected), "{backend} {status} {review}: {notes}");
        assert!(!notes.contains("blocked"), "{notes}");
    }
}

#[tokio::test]
async fn journal_ack_is_bounded_and_rolls_back_with_the_coordinator_note() {
    let root = tempfile::tempdir().unwrap();
    let (st, projects, account) = host(root.path());
    let c = seat(&st, &projects[0]);
    let other = st.store.account(c.account_id.as_deref().unwrap()).unwrap();
    st.store.set_run_status(&c.id, 0, "idle", None).unwrap();
    for i in 0..33 {
        let t = worker_row(
            &st,
            &projects[0],
            if i % 2 == 0 { &account } else { &other },
        );
        st.store
            .set_turn_status(&t.id, 0, "failed", None, Some("fixture-turn"))
            .unwrap();
    }
    let consumed = || {
        st.store
            .conn()
            .query_row(
                "SELECT SUM(consumed) FROM optimization_cursor WHERE project=?",
                [&projects[0]],
                |r| r.get::<_, i64>(0),
            )
            .unwrap()
    };
    st.store
        .conn()
        .execute_batch(
            "CREATE TEMP TRIGGER reject_batch BEFORE INSERT ON thread_items WHEN NEW.kind='note'
         BEGIN SELECT RAISE(ABORT,'fixture'); END;",
        )
        .unwrap();
    assert!(notices::take(&st, &st.sink(), &c).is_none());
    assert_eq!(consumed(), 0);
    assert!(notices::pending(&st, &projects[0]));
    st.store
        .conn()
        .execute_batch("DROP TRIGGER temp.reject_batch")
        .unwrap();
    // A newer pending token between the read and acknowledgment must block
    // both the stale cursor update and the corresponding timeline write.
    st.store.conn().execute_batch("CREATE TEMP TRIGGER newer_wake AFTER INSERT ON thread_items
        WHEN NEW.kind='note' BEGIN UPDATE optimization_cursor SET high=high+1,wake_through=high+1; END;").unwrap();
    assert!(notices::take(&st, &st.sink(), &c).is_none());
    assert_eq!(consumed(), 0);
    assert!(st.store.items(&c.id, None).unwrap().is_empty());
    st.store
        .conn()
        .execute_batch("DROP TRIGGER temp.newer_wake")
        .unwrap();
    for (size, through) in [(32, 32), (1, 33)] {
        let note = notices::take(&st, &st.sink(), &c).unwrap();
        assert_eq!(note.prompt.matches("failed").count(), size);
        assert_eq!(consumed(), through);
        let pending: i64 = st
            .store
            .conn()
            .query_row(
                "SELECT COUNT(*) FROM optimization_cursor WHERE wake_through IS NOT NULL",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(pending, i64::from(through == 32));
    }
    assert!(notices::take(&st, &st.sink(), &c).is_none());
    assert!(!notices::pending(&st, &projects[0]));
    assert_eq!(st.store.items(&c.id, None).unwrap().len(), 2);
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
    repository(&st, root.path(), &projects[0]);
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
    commit_fixture(Path::new(resumed.worktree_path.as_deref().unwrap()));
    projects::mark_done(&st, &st.sink(), &parent).await.unwrap();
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

fn queued_web(st: &AppState, project: &str, account: &Account, branch: &str) -> Thread {
    let mut config = projects::project_input(&st.store.project(project).unwrap());
    config.github_repo = Some("fixture/repo".into());
    let p = st.store.update_project(project, &config).unwrap();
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
        .queue_cloud_launch(&web, &p, branch, "main", None, "fixture")
        .unwrap();
    let t = st.store.thread(&web.id).unwrap();
    admission::stage(st, &t).unwrap();
    t
}

#[tokio::test]
async fn interrupted_cloud_keeps_conflicting_work_reserved() {
    let root = tempfile::tempdir().unwrap();
    let (st, projects, account) = host(root.path());
    let c = seat(&st, &projects[0]);
    st.store.set_run_status(&c.id, 0, "idle", None).unwrap();
    let first = queued_web(&st, &projects[0], &account, "fixture/first");
    let conflict = queued_web(&st, &projects[0], &account, "fixture/second");
    assert!(admission::claim(&st, &first).unwrap());
    st.store.claim_cloud_queue(&first.id).unwrap().unwrap();
    st.store
        .set_thread_cloud(
            &first.id,
            Some("fixture/repo@aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
            "fixture/first",
            "main",
        )
        .unwrap();
    st.store.begin_cloud_dispatch(&first.id).unwrap();
    st.store.mark_threads_interrupted().unwrap();
    assert_eq!(st.store.thread(&first.id).unwrap().status, "failed");
    assert!(!matches!(admission::claim(&st, &conflict), Ok(true)));
    admission::recover(&st).unwrap();
    admission::recover(&st).unwrap();
    assert!(!matches!(admission::claim(&st, &conflict), Ok(true)));
    let batch = notices::take(&st, &st.sink(), &c).unwrap();
    assert_eq!(batch.prompt.matches("failed").count(), 1);
    assert!(!notices::pending(&st, &projects[0]));
    assert_eq!(st.store.thread(&conflict.id).unwrap().status, "queued");
}

#[tokio::test]
async fn claude_checkout_receipt_does_not_replace_the_input_digest() {
    let root = tempfile::tempdir().unwrap();
    let (st, projects, account) = host(root.path());
    let t = queued_web(&st, &projects[0], &account, "fixture/web");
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
    // Even explicit closure cannot turn a checkout receipt into output.
    st.store.mark_worker_done(&t.id, 0).unwrap();
    coordinator::start_queued(&st, &st.sink()).await;
    assert_eq!(st.store.thread(&child).unwrap().status, "queued");
    assert!(dispatch::hold(&st, &st.store.thread(&child).unwrap())
        .unwrap()
        .is_some());
}

/// Marked done after the user had its folder removed: work that depends on it can start, unless its branch moved.
#[tokio::test]
async fn a_worker_without_its_folder_completes() {
    for (gone, moved) in [(false, false), (true, false), (true, true)] {
        let root = tempfile::tempdir().unwrap();
        let (st, projects, account) = host(root.path());
        repository(&st, root.path(), &projects[0]);
        let first = worker_row(&st, &projects[0], &account);
        let id = dependent(&st, &first).await;
        st.store.mark_worker_done(&first.id, 0).unwrap();
        assert!(admission::claim(&st, &st.store.thread(&id).unwrap()).unwrap());
        st.store.begin_prepared_run(&id, &account.id, 0, None, true).unwrap();
        st.store.set_run_status(&id, 1, "idle", None).unwrap();
        let t = st.store.thread(&id).unwrap();
        let repo = st.store.project(&t.project_id).unwrap().repo_path.unwrap();
        if gone {
            let wt = Path::new(t.worktree_path.as_deref().unwrap());
            let head = projects::git::git(wt, &["rev-parse", "HEAD"]).unwrap();
            st.store.conn().execute("INSERT INTO removed_worktrees VALUES(?1,?2,0,0)", [id.as_str(), head.trim()]).unwrap();
            projects::git::remove_worktree(Path::new(&repo), wt, true).unwrap();
        }
        if moved {
            commit_fixture(Path::new(&repo));
            projects::git::git(Path::new(&repo), &["branch", "-f", t.branch.as_deref().unwrap(), "main"]).unwrap();
        }
        let proof = completion::verify(&st, &t).await;
        st.store.finish_worker(&id, 1, proof.as_ref()).unwrap();
        let t = st.store.thread(&id).unwrap();
        assert_eq!((t.status.as_str(), completion::satisfied(&st.store, &t).unwrap()), ("done", !moved), "gone={gone}");
    }
}
