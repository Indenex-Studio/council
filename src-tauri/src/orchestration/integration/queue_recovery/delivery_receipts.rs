//! Exercise Git observation, the shared receipt and the live-seat send boundary.
//! All workers are rows in a synthetic store. Only a fixture channel receives prompts.
use super::*;
use tokio::sync::mpsc::UnboundedReceiver;

fn dirty_worker(st: &AppState, root: &Path, project: &str, owner: &Account) -> Thread {
    let t = worker_row(st, project, owner);
    let wt = root.join(&t.id);
    std::fs::create_dir(&wt).unwrap();
    projects::git::git(&wt, &["init", "-b", "main"]).unwrap();
    commit_fixture(&wt);
    projects::git::git(&wt, &["checkout", "-b", "task"]).unwrap();
    std::fs::write(wt.join("private-name"), "private content").unwrap();
    st.store.conn().execute(
        "UPDATE threads SET branch='task',base='main',worktree_path=?2,status='stopped' WHERE id=?1",
        params![t.id, wt.to_str().unwrap()],
    ).unwrap();
    st.store.thread(&t.id).unwrap()
}

async fn tick(st: &Arc<AppState>, full: bool) {
    heartbeat::tick(st, &st.sink(), crate::store::now_ms(), full).await;
}

fn restart(st: &AppState, path: &Path) -> Arc<AppState> {
    st.store.snapshot_to(path).unwrap();
    let next = Arc::new(AppState::new(
        st.paths.clone(),
        Store::open(path).unwrap(),
        st.settings(),
    ));
    next.store.mark_threads_interrupted().unwrap();
    next
}

async fn ready(st: &AppState, c: &Thread) -> UnboundedReceiver<worker::Cmd> {
    let messages = register_seat(st, c).await;
    st.store.set_run_status(&c.id, c.generation, "idle", None).unwrap();
    messages
}

fn one_prompt(messages: &mut UnboundedReceiver<worker::Cmd>) -> String {
    let Ok(worker::Cmd::Send(prompt)) = messages.try_recv() else {
        panic!("expected one coordinator message");
    };
    assert!(messages.try_recv().is_err());
    prompt.text
}

fn cursor(st: &AppState) -> (i64, i64, Option<i64>) {
    st.store.conn().query_row(
        "SELECT high,consumed,wake_through FROM optimization_cursor", [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    ).unwrap()
}

#[tokio::test]
async fn six_repeated_findings_busy_restart_and_quiet_tick() {
    let root = tempfile::tempdir().unwrap();
    let (st, projects, account) = host(root.path());
    let c = seat(&st, &projects[0]);
    let other = seat(&st, &projects[1]);
    let mut busy = register_seat(&st, &c).await;
    let workers: Vec<_> = (0..6)
        .map(|_| dirty_worker(&st, root.path(), &projects[0], &account))
        .collect();
    st.settings.write().unwrap().heartbeat_minutes = 0;
    tick(&st, true).await;
    st.settings.write().unwrap().heartbeat_minutes = 5;
    tick(&st, false).await;
    assert!(!notices::pending(&st, &projects[0]));
    for _ in 0..3 {
        tick(&st, true).await;
        assert_eq!(cursor(&st), (6, 0, Some(6)));
    }
    assert!(busy.try_recv().is_err());
    assert!(st.store.items(&c.id, None).unwrap().is_empty());
    assert!(!notices::pending(&st, &projects[1]));

    let st = restart(&st, &root.path().join("busy.sqlite"));
    let mut messages = ready(&st, &c).await;
    tick(&st, false).await;
    let prompt = one_prompt(&mut messages);
    assert!(prompt.contains("6 workers"));
    assert!(!prompt.contains("private"));
    for t in &workers {
        assert_eq!(prompt.matches(&format!("T{} (stopped)", t.number)).count(), 1);
    }
    assert_eq!(cursor(&st), (6, 6, None));
    assert_eq!(st.store.items(&c.id, None).unwrap().len(), 1);
    assert!(st.store.items(&other.id, None).unwrap().is_empty());

    let st = restart(&st, &root.path().join("offered.sqlite"));
    let mut messages = ready(&st, &c).await;
    for full in [false, true, true] {
        tick(&st, full).await;
    }
    assert!(messages.try_recv().is_err());
    assert_eq!(cursor(&st), (6, 6, None));
    assert_eq!(st.store.items(&c.id, None).unwrap().len(), 1);
}

#[tokio::test]
async fn failed_pre_send_reuses_receipt_without_replaying_worker_outcome() {
    let root = tempfile::tempdir().unwrap();
    let (st, projects, account) = host(root.path());
    let c = seat(&st, &projects[0]);
    let t = dirty_worker(&st, root.path(), &projects[0], &account);
    tick(&st, true).await;
    st.store.set_turn_status(&t.id, 0, "failed", None, Some("turn")).unwrap();
    coordinator::note(&st, &st.sink(), &c.project_id, "ordinary".into()).await;
    let receiver = std::sync::Mutex::new(Some(ready(&st, &c).await));
    // Fail precisely between the committed receipt and channel acceptance.
    let sink: crate::chats::Sink = Arc::new(move |_, event| {
        if event["kind"] == "item" {
            drop(receiver.lock().unwrap().take());
        }
    });
    coordinator::wake(&st, &sink, &c).await;
    assert_eq!(cursor(&st), (3, 2, Some(3)));
    let items = st.store.items(&c.id, None).unwrap();
    assert_eq!(items.len(), 1);
    assert!(items[0].text.contains("failed") && items[0].text.contains("unpublished"));
    let mut messages = ready(&st, &c).await;
    tick(&st, false).await;
    let retry = one_prompt(&mut messages);
    assert_eq!(retry.matches("ordinary").count(), 1);
    assert_eq!(retry.matches("unpublished").count(), 1);
    assert!(!retry.contains("Thread 1 failed"));
    assert_eq!(cursor(&st), (3, 3, None));
    tick(&st, true).await;
    assert!(messages.try_recv().is_err());
    let items = st.store.items(&c.id, None).unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items.iter().filter(|i| i.text.contains("unpublished")).count(), 1);
}

#[tokio::test]
async fn mixed_notices_share_an_offer_and_ambiguous_acceptance_never_replays() {
    let root = tempfile::tempdir().unwrap();
    let (st, projects, account) = host(root.path());
    let c = seat(&st, &projects[0]);
    let t = dirty_worker(&st, root.path(), &projects[0], &account);
    st.store.set_turn_status(&t.id, 0, "failed", None, Some("turn")).unwrap();
    st.store.add_followup(&c.project_id, 0, "ordinary one").unwrap();
    st.store.add_followup(&c.project_id, 0, "ordinary two").unwrap();
    let mut messages = ready(&st, &c).await;
    tick(&st, true).await;
    let prompt = one_prompt(&mut messages);
    for phrase in ["ordinary one", "ordinary two", "Thread 1 failed", "unpublished"] {
        assert_eq!(prompt.matches(phrase).count(), 1, "{prompt}");
    }
    // Accepted, but the process disappears without reporting a turn.
    drop(messages);
    let st = restart(&st, &root.path().join("ambiguous.sqlite"));
    let mut messages = ready(&st, &c).await;
    tick(&st, false).await;
    tick(&st, true).await;
    assert!(messages.try_recv().is_err());
    assert_eq!(cursor(&st), (2, 2, None));
    assert_eq!(st.store.items(&c.id, None).unwrap().len(), 3);
}

#[tokio::test]
async fn stale_ack_rolls_back_delivery_binding_timeline_and_cursor() {
    let root = tempfile::tempdir().unwrap();
    let (st, projects, account) = host(root.path());
    let c = seat(&st, &projects[0]);
    let t = dirty_worker(&st, root.path(), &projects[0], &account);
    let mut messages = ready(&st, &c).await;
    st.store.conn().execute_batch(
        "CREATE TEMP TRIGGER stale AFTER UPDATE OF offered ON optimization_delivery
         WHEN NEW.offered=1 BEGIN
             UPDATE optimization_cursor SET high=high+1,wake_through=high+1;
         END;",
    ).unwrap();
    tick(&st, true).await;
    assert!(messages.try_recv().is_err());
    assert_eq!(cursor(&st), (1, 0, Some(1)));
    assert!(st.store.items(&c.id, None).unwrap().is_empty());
    assert!(st.store.conn().query_row(
        "SELECT offered=0 AND receipt IS NULL AND length(snapshot)=64
         FROM optimization_delivery WHERE worker=?", [&t.id], |r| r.get::<_, bool>(0),
    ).unwrap());
    st.store.conn().execute_batch("DROP TRIGGER temp.stale").unwrap();
    tick(&st, false).await;
    assert!(one_prompt(&mut messages).contains("unpublished"));
    assert_eq!(cursor(&st), (1, 1, None));
    assert_eq!(st.store.items(&c.id, None).unwrap().len(), 1);
}

#[tokio::test]
async fn git_failure_preserves_suppression_and_verified_change_rearms() {
    let root = tempfile::tempdir().unwrap();
    let (st, projects, account) = host(root.path());
    let c = seat(&st, &projects[0]);
    let t = dirty_worker(&st, root.path(), &projects[0], &account);
    let mut messages = ready(&st, &c).await;
    tick(&st, true).await;
    let first = one_prompt(&mut messages);
    let wt = root.path().join(&t.id);
    let missing = root.path().join("missing");
    std::fs::rename(&wt, &missing).unwrap();
    tick(&st, true).await;
    std::fs::rename(&missing, &wt).unwrap();
    tick(&st, true).await;
    assert!(messages.try_recv().is_err());
    // Same public summary, different dirty path.
    std::fs::rename(wt.join("private-name"), wt.join("private-other")).unwrap();
    tick(&st, true).await;
    assert_eq!(one_prompt(&mut messages), first);
    std::fs::rename(wt.join("private-other"), &missing).unwrap();
    tick(&st, true).await;
    assert!(messages.try_recv().is_err());
    std::fs::rename(&missing, wt.join("private-other")).unwrap();
    tick(&st, true).await;
    assert_eq!(one_prompt(&mut messages), first);
    assert_eq!(cursor(&st), (3, 3, None));
}
