//! The in-memory transport stops at real worker registration, before grants or CLI startup.
use super::*;
use crate::orchestration::{review_host, review_outbox};

async fn assignment(root: &Path) -> (Arc<AppState>, Thread, Thread) {
    let (st, ids, reviewer) = host(root);
    let (parent, r) = assign(&st, root, &ids[0], &reviewer).await;
    (st, parent, r)
}

async fn assign(st: &Arc<AppState>, root: &Path, project: &String, reviewer: &Account) -> (Thread, Thread) {
    repository(st, root, project);
    let p = st.store.project(project).unwrap();
    let author = st.store.account(p.coordinator_account_id.as_deref().unwrap()).unwrap();
    let t = st.store.create_configured_thread(
        project, "Implement", "Fixture", "codex", &author.id, None, "edit_in_worktree", "user",
        "worker", &json!({}), &json!({}), true, false,
    ).unwrap();
    let work = root.join(format!("implementation-{project}"));
    let repo = Path::new(p.repo_path.as_deref().unwrap());
    st.store.reserve_branch(&t.id, &p, "implementation", "main").unwrap();
    projects::git::add_worktree(repo, &work, "implementation", "main").unwrap();
    st.store.set_thread_worktree(&t.id, work.to_str().unwrap(), Some("implementation"), Some("main")).unwrap();
    st.store.set_thread_kind_status_queued(&t.id).unwrap();
    let t = st.store.thread(&t.id).unwrap();
    admission::stage(st, &t).unwrap();
    assert!(admission::claim(st, &t).unwrap());
    st.store.begin_prepared_run(&t.id, &author.id, 0, None, true).unwrap();
    commit_fixture(&work);
    let parent = st.store.thread(&t.id).unwrap();
    let head = projects::current_head(st, &parent).await.unwrap();
    ipc::set_state(st, json!({"scope":"project","project_id":project,
        "policy":{"role_defaults":{"reviewer":{"effort":"high"}}}})).unwrap();
    let request = projects::NewThread {
        project_id: project.clone(), title: "Review".into(),
        task: format!("Review worker {} at {head}. Inspect this exact commit read-only and report its SHA.", parent.id),
        account_id: reviewer.id.clone(), profile: "read_only".into(), model: None, created_by: "user".into(),
        issue: None, visual: false, cloud: false, device: Some(String::new()), start_from: None,
    };
    let r = projects::start_configured(st.clone(), st.sink(), request, json!({"task":{
        "task_kind":"review","review_of":parent.id,"dependencies":[parent.id],"review_head":head
    }})).await.unwrap();
    assert!(review_host::assigned(&r));
    assert_eq!(r.status, "queued");
    (parent, r)
}

/// Consume the send right, then fail its registration.
async fn strand(st: &Arc<AppState>, parent: &Thread) -> (i64, String) {
    projects::mark_done(st, &st.sink(), &parent.id).await.unwrap();
    st.store.conn().execute_batch(
        "CREATE TEMP TRIGGER reject_receipt BEFORE UPDATE OF receipt ON review_outbox
         BEGIN SELECT RAISE(ABORT,'fixture'); END;").unwrap();
    coordinator::start_queued(st, &st.sink()).await;
    st.store.conn().execute_batch("DROP TRIGGER temp.reject_receipt").unwrap();
    let (id, _, token) = review_outbox::outstanding(&st.store.conn(), 0).unwrap().remove(0);
    (id, token.expect("consumed intent"))
}

fn outbox(st: &AppState, id: i64) -> (String, Option<String>) {
    st.store.conn().query_row("SELECT phase,token FROM review_outbox WHERE id=?", [id],
        |r| Ok((r.get(0)?, r.get(1)?))).unwrap()
}

fn restart(st: &AppState, path: &Path) -> Arc<AppState> {
    st.store.snapshot_to(path).unwrap();
    let store = Store::open(path).unwrap();
    let interrupted = store.mark_threads_interrupted().unwrap();
    let state = Arc::new(AppState::new(st.paths.clone(), store, st.settings()));
    *state.interrupted.lock().unwrap() = interrupted;
    state.settings.write().unwrap().resume_after_restart = true;
    state
}

#[tokio::test]
async fn concurrent_verified_completion_recovers_once_across_restarts() {
    let root = tempfile::tempdir().unwrap();
    let (st, parent, r) = assignment(root.path()).await;
    let proof = completion::verify(&st, &parent).await.unwrap();
    let finish = || st.store.finish_worker(&parent.id, parent.generation, Some(&proof)).unwrap();
    std::thread::scope(|scope| {
        let other = scope.spawn(&finish);
        assert_ne!(finish(), other.join().unwrap());
    });
    // Lose the completion wake. Startup must see one durable source.
    let st = restart(&st, &root.path().join("completed.db"));
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    st.sink_cell.set(Arc::new(move |_, event| {
        if event["kind"] == "process" && event["running"] == true {
            tx.send(event["thread_id"].clone()).unwrap();
        }
    })).ok().unwrap();
    let sink = st.sink();
    tokio::join!(coordinator::start_queued(&st, &sink), coordinator::start_queued(&st, &sink));
    assert_eq!(rx.try_recv().unwrap(), r.id);
    assert!(rx.try_recv().is_err());
    let receipt = review_host::receipt(&st, &st.store.thread(&r.id).unwrap()).unwrap();
    assert_eq!(receipt.source.task, parent.id);
    assert_eq!(receipt.account, r.account_id.unwrap());
    assert!(review_outbox::outstanding(&st.store.conn(), 0).unwrap().is_empty());
    let st = restart(&st, &root.path().join("registered.db"));
    projects::resume_interrupted(&st).await;
    heartbeat::tick(&st, &st.sink(), crate::store::now_ms(), false).await;
    assert_eq!(st.store.thread(&r.id).unwrap().generation, 1);
    assert!(st.workers.lock().await.is_empty());
}

#[tokio::test]
async fn changed_sha_fences_the_verified_source_before_claim() {
    let root = tempfile::tempdir().unwrap();
    let (st, parent, r) = assignment(root.path()).await;
    projects::mark_done(&st, &st.sink(), &parent.id).await.unwrap();
    commit_fixture(Path::new(parent.worktree_path.as_deref().unwrap()));
    coordinator::start_queued(&st, &st.sink()).await;
    let version: i64 = st.store.conn().query_row("SELECT version FROM review_source", [], |r| r.get(0)).unwrap();
    assert_eq!(version, 2);
    assert!(review_outbox::outstanding(&st.store.conn(), 0).unwrap().is_empty());
    assert_eq!(st.store.thread(&r.id).unwrap().generation, 0);
}

#[tokio::test]
async fn failed_registration_rolls_back_the_run_and_never_replays_the_intent() {
    let root = tempfile::tempdir().unwrap();
    let (st, parent, r) = assignment(root.path()).await;
    projects::mark_done(&st, &st.sink(), &parent.id).await.unwrap();
    st.store.conn().execute_batch(
        "CREATE TEMP TRIGGER reject_receipt BEFORE UPDATE OF receipt ON review_outbox
         BEGIN SELECT RAISE(ABORT,'fixture'); END;").unwrap();
    coordinator::start_queued(&st, &st.sink()).await;
    let st = restart(&st, &root.path().join("intent.db"));
    admission::recover(&st).unwrap();
    projects::resume_interrupted(&st).await;
    coordinator::start_queued(&st, &st.sink()).await;
    let pending = review_outbox::outstanding(&st.store.conn(), 0).unwrap();
    assert_eq!(pending.len(), 1);
    assert!(pending[0].2.is_some());
    assert_eq!(st.store.thread(&r.id).unwrap().generation, 0);
    assert!(!st.store.conn().query_row("SELECT EXISTS(SELECT 1 FROM orchestration_runs WHERE id=?)",
        [&r.id], |r| r.get::<_,bool>(0)).unwrap());
    assert!(st.workers.lock().await.is_empty());
}

#[tokio::test]
async fn deleting_a_stranded_review_frees_capacity_for_another_project() {
    // "older" is a deletion from before the fix, repaired by the next pass.
    for how in ["thread", "project", "older"] {
        let root = tempfile::tempdir().unwrap();
        let (st, ids, reviewer) = host(root.path());
        let (parent, r) = assign(&st, root.path(), &ids[0], &reviewer).await;
        let (other, waiting) = assign(&st, root.path(), &ids[1], &reviewer).await;
        let (id, token) = strand(&st, &parent).await;
        st.settings.write().unwrap().max_workers = 1;
        projects::mark_done(&st, &st.sink(), &other.id).await.unwrap();
        coordinator::start_queued(&st, &st.sink()).await;
        assert_eq!(st.store.thread(&waiting.id).unwrap().generation, 0, "{how}");
        assert_eq!(outbox(&st, id), ("intent".into(), Some(token.clone())), "{how}");

        match how {
            "thread" => st.store.delete_thread(&r.id).unwrap(),
            "project" => st.store.delete_project(&ids[0]).unwrap(),
            _ => assert_eq!(st.store.conn().execute("DELETE FROM threads WHERE id=?", [&r.id]).unwrap(), 1),
        }
        let phase = if how == "older" { "intent" } else { "superseded" };
        assert_eq!(outbox(&st, id), (phase.into(), Some(token.clone())), "{how}");
        coordinator::start_queued(&st, &st.sink()).await;
        assert_eq!(outbox(&st, id), ("superseded".into(), Some(token.clone())), "{how}");
        let started = st.store.thread(&waiting.id).unwrap();
        assert_eq!(started.generation, 1, "{how}");
        review_host::receipt(&st, &started).unwrap();

        // Neither a late receipt nor a new claim can use the retired intent.
        let mut db = st.store.conn();
        let tx = db.transaction().unwrap();
        assert!(!review_outbox::reconcile_in(&tx, &token, &waiting.id).unwrap(), "{how}");
        drop(tx);
        drop(db);
        assert!(review_outbox::claim(&st, id, |_| panic!("replayed")).unwrap().is_none(), "{how}");
        // Deleting a registered review keeps its receipt.
        let receipt = || st.store.conn().query_row(
            "SELECT count(*) FROM review_outbox WHERE phase='registered' AND receipt=?",
            [&waiting.id], |r| r.get::<_, i64>(0)).unwrap();
        st.store.delete_thread(&waiting.id).unwrap();
        admission::repair(&st).unwrap();
        assert_eq!(receipt(), 1, "{how}");
    }
}

#[tokio::test]
async fn failed_or_unrelated_deletion_keeps_the_intent() {
    let root = tempfile::tempdir().unwrap();
    let (st, parent, r) = assignment(root.path()).await;
    let (id, token) = strand(&st, &parent).await;
    let held = ("intent".to_string(), Some(token));
    // Fail the row deletion, then the retirement that follows it.
    for event in ["DELETE ON threads", "DELETE ON projects", "UPDATE OF phase ON review_outbox"] {
        st.store.conn().execute_batch(&format!(
            "CREATE TEMP TRIGGER reject BEFORE {event} BEGIN SELECT RAISE(ABORT,'fixture'); END;")).unwrap();
        if event != "DELETE ON projects" {
            assert!(st.store.delete_thread(&r.id).is_err(), "{event}");
        }
        assert!(st.store.delete_project(&r.project_id).is_err(), "{event}");
        st.store.conn().execute_batch("DROP TRIGGER temp.reject").unwrap();
        assert!(st.store.project(&r.project_id).is_ok(), "{event}");
        assert_eq!(st.store.thread(&r.id).unwrap().generation, 0, "{event}");
        assert_eq!(outbox(&st, id), held, "{event}");
    }
    // The review thread still exists, so its delivery stays uncertain.
    st.store.delete_thread(&parent.id).unwrap();
    admission::repair(&st).unwrap();
    assert_eq!(outbox(&st, id), held);
    st.store.delete_thread(&r.id).unwrap();
    assert_eq!(outbox(&st, id).0, "superseded");
}

#[tokio::test]
async fn disabled_or_revoked_assignment_has_no_send_right() {
    let root = tempfile::tempdir().unwrap();
    let (st, parent, r) = assignment(root.path()).await;
    projects::mark_done(&st, &st.sink(), &parent.id).await.unwrap();
    st.settings.write().unwrap().heartbeat_minutes = 0;
    let before = st.store.change_count();
    heartbeat::tick(&st, &st.sink(), crate::store::now_ms(), false).await;
    coordinator::start_queued(&st, &st.sink()).await;
    assert_eq!(st.store.change_count(), before);
    st.settings.write().unwrap().heartbeat_minutes = 5;
    st.store.set_run_status(&r.id, 0, "stopped", None).unwrap();
    coordinator::start_queued(&st, &st.sink()).await;
    assert!(review_outbox::outstanding(&st.store.conn(), 0).unwrap().is_empty());
    assert_eq!(st.store.thread(&r.id).unwrap().generation, 0);
    assert!(st.workers.lock().await.is_empty());
}

#[tokio::test]
async fn ordinary_request_does_not_install_review_tables() {
    let root = tempfile::tempdir().unwrap();
    let (st, projects, account) = host(root.path());
    let blocked = worker_row(&st, &projects[0], &account);
    dependent(&st, &blocked).await;
    assert!(!st.store.conn().query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name IN ('review_source','review_outbox'))",
        [], |r| r.get::<_,bool>(0)).unwrap());
}
