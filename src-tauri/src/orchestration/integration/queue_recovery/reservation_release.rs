//! Deleting a worker or project releases its queue reservation atomically.
//! No process or provider is started. Claims stop at the durable send right.
use super::*;
use rusqlite::OptionalExtension;

/// A queued local writer without a file scope, which reserves ".".
pub(super) fn writer(st: &AppState, project: &str) -> Thread {
    writer_of(st, project, json!({}))
}

pub(super) fn writer_of(st: &AppState, project: &str, task: Value) -> Thread {
    let p = st.store.project(project).unwrap();
    let author = p.coordinator_account_id.unwrap();
    let t = st
        .store
        .create_configured_thread(
            project,
            "Writer",
            "Fixture",
            "codex",
            &author,
            None,
            "edit_in_worktree",
            "user",
            "worker",
            &task,
            &json!({}),
            true,
            false,
        )
        .unwrap();
    st.store.set_thread_kind_status_queued(&t.id).unwrap();
    let t = st.store.thread(&t.id).unwrap();
    admission::stage(st, &t).unwrap();
    t
}

/// Claim, register and observe a writer, so its queue row is "running".
pub(super) fn running(st: &AppState, project: &str) -> Thread {
    let t = writer(st, project);
    assert!(admission::claim(st, &t).unwrap());
    st.store
        .begin_prepared_run(&t.id, t.account_id.as_deref().unwrap(), 0, None, true)
        .unwrap();
    st.store.set_run_status(&t.id, 1, "working", None).unwrap();
    admission::observe(st, &st.store.thread(&t.id).unwrap()).unwrap();
    assert_eq!(phase(st, &t.id).as_deref(), Some("running"));
    t
}

pub(super) fn phase(st: &AppState, id: &str) -> Option<String> {
    st.store
        .conn()
        .query_row(
            "SELECT phase FROM optimization_work_queue WHERE id=?",
            [id],
            |r| r.get(0),
        )
        .optional()
        .unwrap()
}

pub(super) fn tombstone(st: &AppState, id: &str) -> Option<(String, bool)> {
    st.store
        .conn()
        .query_row(
            "SELECT phase,held FROM optimization_retired WHERE id=?",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .unwrap()
}

fn set_phase(st: &AppState, id: &str, phase: &str) {
    let n = st
        .store
        .conn()
        .execute(
            "UPDATE optimization_work_queue SET phase=?,generation=1 WHERE id=?",
            [phase, id],
        )
        .unwrap();
    assert_eq!(n, 1);
}

/// What deletion did before the fix: the thread goes, the queue row stays.
fn orphan(st: &AppState, id: &str) {
    let n = st
        .store
        .conn()
        .execute("DELETE FROM threads WHERE id=?", [id])
        .unwrap();
    assert_eq!(n, 1);
}

pub(super) fn refused(st: &AppState, t: &Thread) -> bool {
    !matches!(admission::claim(st, t), Ok(true))
}

#[tokio::test]
async fn deleting_a_started_worker_releases_overlapping_writers() {
    for status in ["working", "idle", "stopped", "done"] {
        let root = tempfile::tempdir().unwrap();
        let (st, projects, _) = host(root.path());
        let first = running(&st, &projects[0]);
        match status {
            "working" => {}
            // No verified result, so the queue row must not become done.
            "done" => st.store.mark_worker_done(&first.id, 1).unwrap(),
            _ => assert!(st.store.set_run_status(&first.id, 1, status, None).unwrap()),
        }
        assert_eq!(st.store.thread(&first.id).unwrap().status, status);
        assert_eq!(phase(&st, &first.id).as_deref(), Some("running"));
        let later = writer(&st, &projects[0]);

        st.store.delete_thread(&first.id).unwrap();
        assert_eq!(phase(&st, &first.id), None, "{status}");
        assert_eq!(
            tombstone(&st, &first.id),
            Some(("running".into(), false)),
            "{status}"
        );
        // The original assignment can never get a second send right.
        assert!(admission::stage(&st, &first).is_err(), "{status}");
        assert_eq!(phase(&st, &first.id), None, "{status}");
        assert!(admission::claim(&st, &later).unwrap(), "{status}");
    }
}

#[tokio::test]
async fn deleting_a_claimed_but_unregistered_worker_releases_its_slot() {
    for state in ["queued", "unsent", "uncertain", "launch_unknown"] {
        let root = tempfile::tempdir().unwrap();
        let (st, projects, _) = host(root.path());
        st.settings.write().unwrap().max_workers = 1;
        let first = writer(&st, &projects[0]);
        if state != "queued" {
            set_phase(&st, &first.id, state);
        }
        let same = writer(&st, &projects[0]);
        let other = writer(&st, &projects[1]);
        if state != "queued" {
            assert!(refused(&st, &other), "{state} holds the only slot");
        }
        st.store.delete_thread(&first.id).unwrap();
        assert_eq!(tombstone(&st, &first.id), Some((state.into(), false)));
        assert!(st
            .store
            .begin_prepared_run(&first.id, first.account_id.as_deref().unwrap(), 0, None, true)
            .is_err());
        assert!(admission::claim(&st, &same).unwrap(), "{state}");
        assert!(refused(&st, &other), "the new claim owns the only slot");
    }
}

#[tokio::test]
async fn deleting_a_parent_never_releases_its_dependents() {
    let root = tempfile::tempdir().unwrap();
    let (st, projects, _) = host(root.path());
    let parent = running(&st, &projects[0]);
    let child = dependent(&st, &st.store.thread(&parent.id).unwrap()).await;
    st.store.delete_thread(&parent.id).unwrap();
    admission::recover(&st).unwrap();
    coordinator::start_queued(&st, &st.sink()).await;
    let child = st.store.thread(&child).unwrap();
    assert!(refused(&st, &child));
    assert_eq!((child.status.as_str(), child.generation), ("queued", 0));
    assert_eq!(phase(&st, &child.id).as_deref(), Some("queued"));
}

#[tokio::test]
async fn deleting_a_project_frees_capacity_for_other_projects() {
    let root = tempfile::tempdir().unwrap();
    let (st, projects, _) = host(root.path());
    let first = running(&st, &projects[0]);
    let unsent = writer(&st, &projects[0]);
    let queued = writer(&st, &projects[0]);
    let done = writer(&st, &projects[0]);
    set_phase(&st, &unsent.id, "unsent");
    set_phase(&st, &done.id, "done");
    let other = writer(&st, &projects[1]);
    st.settings.write().unwrap().max_workers = 1;
    assert!(refused(&st, &other));

    st.store.delete_project(&projects[0]).unwrap();
    for (t, was) in [(&first, "running"), (&unsent, "unsent"), (&queued, "queued")] {
        assert_eq!(phase(&st, &t.id), None, "{was}");
        assert_eq!(tombstone(&st, &t.id), Some((was.into(), false)));
    }
    // Finished history holds no reservation and is not rewritten.
    assert_eq!(phase(&st, &done.id).as_deref(), Some("done"));
    assert_eq!(tombstone(&st, &done.id), None);
    assert_eq!(phase(&st, &other.id).as_deref(), Some("queued"));
    assert!(admission::claim(&st, &other).unwrap());
}

#[tokio::test]
async fn failed_deletion_keeps_the_reservation() {
    let root = tempfile::tempdir().unwrap();
    let (st, projects, _) = host(root.path());
    let t = running(&st, &projects[0]);
    for table in ["threads", "projects"] {
        st.store
            .conn()
            .execute_batch(&format!(
                "CREATE TEMP TRIGGER reject_delete BEFORE DELETE ON {table}
                 BEGIN SELECT RAISE(ABORT,'fixture'); END;"
            ))
            .unwrap();
        if table == "threads" {
            assert!(st.store.delete_thread(&t.id).is_err());
        } else {
            assert!(st.store.delete_project(&projects[0]).is_err());
        }
        st.store
            .conn()
            .execute_batch("DROP TRIGGER temp.reject_delete")
            .unwrap();
        assert_eq!(st.store.thread(&t.id).unwrap().status, "working");
        assert_eq!(phase(&st, &t.id).as_deref(), Some("running"), "{table}");
        assert_eq!(tombstone(&st, &t.id), None, "{table}");
    }
}

#[tokio::test]
async fn deletion_works_without_queue_or_tombstone_tables() {
    // Queue never enabled: deletion must not install it.
    let store = Store::in_memory().unwrap();
    let config = ProjectInput {
        name: "Old".into(),
        short: "old".into(),
        ..Default::default()
    };
    let p = store.create_project(&config).unwrap();
    let t = store
        .create_thread(&p.id, "job", "probe", "codex", "a", None, "read_only", "user")
        .unwrap();
    store.delete_thread(&t.id).unwrap();
    store.delete_project(&p.id).unwrap();
    let tables: i64 = store
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE name LIKE 'optimization_%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(tables, 0);

    // Queue from an older build, now disabled, so init cannot add the table.
    let root = tempfile::tempdir().unwrap();
    let (st, projects, _) = host(root.path());
    let t = running(&st, &projects[0]);
    st.settings.write().unwrap().heartbeat_minutes = 0;
    st.store
        .conn()
        .execute_batch("DROP TABLE optimization_retired")
        .unwrap();
    st.store.delete_thread(&t.id).unwrap();
    assert_eq!(phase(&st, &t.id), None);
    assert_eq!(tombstone(&st, &t.id), Some(("running".into(), false)));
}

#[tokio::test]
async fn restart_repairs_old_orphans_once_and_holds_ambiguous_ones() {
    let root = tempfile::tempdir().unwrap();
    let (st, projects, _) = host(root.path());
    let started = running(&st, &projects[0]);
    let ambiguous = writer(&st, &projects[1]);
    assert!(admission::claim(&st, &ambiguous).unwrap());
    let released = writer(&st, &projects[0]);
    let blocked = writer(&st, &projects[1]);
    orphan(&st, &started.id);
    orphan(&st, &ambiguous.id);
    st.store
        .conn()
        .execute_batch("DROP TABLE optimization_retired")
        .unwrap();
    let path = root.path().join("orphans.sqlite");
    st.store.snapshot_to(&path).unwrap();
    let store = Store::open(&path).unwrap();
    store.mark_threads_interrupted().unwrap();
    let st = Arc::new(AppState::new(st.paths.clone(), store, st.settings()));

    // Both writers overlap an orphaned "." reservation.
    assert!(refused(&st, &released) && refused(&st, &blocked));
    admission::recover(&st).unwrap();
    assert_eq!(phase(&st, &started.id), None);
    assert_eq!(phase(&st, &ambiguous.id).as_deref(), Some("uncertain"));
    assert_eq!(
        tombstone(&st, &ambiguous.id),
        Some(("uncertain".into(), true))
    );
    let before = st.store.change_count();
    admission::recover(&st).unwrap();
    admission::repair(&st).unwrap();
    assert_eq!(st.store.change_count(), before, "idempotent");

    assert!(refused(&st, &blocked), "ambiguous delivery keeps its files");
    assert!(admission::claim(&st, &released).unwrap());
    assert_eq!(phase(&st, &ambiguous.id).as_deref(), Some("uncertain"));
}

#[tokio::test]
async fn more_orphans_than_the_context_limit_are_repaired_in_bounded_passes() {
    let root = tempfile::tempdir().unwrap();
    let (st, projects, _) = host(root.path());
    let t = writer(&st, &projects[0]);
    st.store
        .conn()
        .execute(
            "WITH RECURSIVE rows(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM rows WHERE n<300)
         INSERT INTO optimization_work_queue(project,id,definition,generation,phase,starts)
         SELECT ?1,'gone-'||n,json_set(q.definition,'$.id','gone-'||n,'$.project',?1),1,'running',1
         FROM rows CROSS JOIN optimization_work_queue q WHERE q.id=?2",
            [&projects[1], &t.id],
        )
        .unwrap();
    let left = || {
        st.store
            .conn()
            .query_row(
                "SELECT COUNT(*) FROM optimization_work_queue WHERE id LIKE 'gone-%'",
                [],
                |r| r.get::<_, i64>(0),
            )
            .unwrap()
    };
    assert!(admission::claim(&st, &t)
        .unwrap_err()
        .is::<admission::ContextLimit>());
    admission::recover(&st).unwrap();
    assert_eq!(left(), 44, "one pass retires at most 256 rows");
    assert!(admission::claim(&st, &t).unwrap());
    // An ordinary slot release repairs too, without waiting for a heartbeat.
    coordinator::start_queued(&st, &st.sink()).await;
    assert_eq!(left(), 0);
    assert_eq!(phase(&st, &t.id).as_deref(), Some("uncertain"));
    assert!(st.workers.lock().await.is_empty());
}

#[tokio::test]
async fn only_an_unconfirmed_cloud_send_stays_held_after_deletion() {
    for case in ["unsent", "confirmed", "unconfirmed"] {
        let root = tempfile::tempdir().unwrap();
        let (st, projects, account) = host(root.path());
        st.settings.write().unwrap().max_workers = 1;
        let first = queued_web(&st, &projects[0], &account, "fixture/first");
        let conflict = queued_web(&st, &projects[0], &account, "fixture/second");
        let other = writer(&st, &projects[1]);
        assert!(admission::claim(&st, &first).unwrap());
        let launch = st.store.claim_cloud_queue(&first.id).unwrap().unwrap();
        if case == "unsent" {
            assert!(st.store.fail_cloud_start(&launch, "fixture").unwrap());
        } else {
            st.store
                .set_thread_cloud(
                    &first.id,
                    Some("fixture/repo@aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
                    "fixture/first",
                    "main",
                )
                .unwrap();
            st.store.begin_cloud_dispatch(&first.id).unwrap();
            // Deletion is refused mid-launch and must not release anything.
            assert!(st.store.delete_thread(&first.id).is_err());
            assert!(st.store.delete_project(&projects[0]).is_err());
            assert_eq!(phase(&st, &first.id).as_deref(), Some("uncertain"));
            assert_eq!(tombstone(&st, &first.id), None);
            if case == "confirmed" {
                st.store
                    .save_cloud_receipt(&first.id, "fixture-session")
                    .unwrap();
                st.store
                    .finish_cloud_launch(&first.id, Some("fixture-session"), None)
                    .unwrap();
            } else {
                st.store.mark_threads_interrupted().unwrap();
            }
        }
        st.store.delete_thread(&first.id).unwrap();
        let held = case == "unconfirmed";
        assert_eq!(
            tombstone(&st, &first.id),
            Some(("uncertain".into(), held)),
            "{case}"
        );
        assert_eq!(phase(&st, &first.id).is_some(), held, "{case}");
        admission::recover(&st).unwrap();
        assert_eq!(phase(&st, &first.id).is_some(), held, "{case}");
        assert_eq!(refused(&st, &conflict), held, "{case}");
        // A removed cloud launch never uses a slot on this computer.
        assert!(admission::claim(&st, &other).unwrap(), "{case}");
    }
}
