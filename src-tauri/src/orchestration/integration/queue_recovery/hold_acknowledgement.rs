//! The owner can give up one unconfirmed cloud reservation. Nothing else can.
//! Fixture rows only. No provider or worker process is started.
use super::reservation_release::{phase, refused, running, tombstone, writer, writer_of};
use super::*;
use crate::optimization::holds::{self, Hold};
use std::sync::Barrier;

/// A cloud launch that consumed its send right and then lost contact.
fn unconfirmed(st: &AppState, project: &str, account: &Account, branch: &str) -> Thread {
    let t = queued_web(st, project, account, branch);
    assert!(admission::claim(st, &t).unwrap());
    st.store.claim_cloud_queue(&t.id).unwrap().unwrap();
    st.store
        .set_thread_cloud(
            &t.id,
            Some("fixture/repo@aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
            branch,
            "main",
        )
        .unwrap();
    st.store.begin_cloud_dispatch(&t.id).unwrap();
    assert_eq!(total(st), 0, "a launch in progress is never offered");
    st.store.mark_threads_interrupted().unwrap();
    st.store.thread(&t.id).unwrap()
}

fn total(st: &AppState) -> i64 {
    holds::list(st, None).unwrap()["total"].as_i64().unwrap()
}

fn inspected(st: &AppState) -> Vec<Hold> {
    holds::list(st, None).unwrap()["holds"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| serde_json::from_value(h["hold"].clone()).unwrap())
        .collect()
}

async fn acknowledge(st: &AppState, hold: &Hold) -> anyhow::Result<Value> {
    holds::acknowledge(st, json!({"hold":hold,"remote_may_continue":true})).await
}

fn count(st: &AppState, table: &str) -> i64 {
    st.store
        .conn()
        .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
        .unwrap()
}

#[tokio::test]
async fn a_removed_workers_hold_waits_for_one_explicit_acknowledgement() {
    let root = tempfile::tempdir().unwrap();
    let (st, projects, account) = host(root.path());
    let first = unconfirmed(&st, &projects[0], &account, "fixture/first");
    let conflict = queued_web(&st, &projects[0], &account, "fixture/second");
    st.store.delete_thread(&first.id).unwrap();

    for _ in 0..3 {
        admission::recover(&st).unwrap();
        admission::repair(&st).unwrap();
    }
    assert!(refused(&st, &conflict), "never released automatically");
    let page = holds::list(&st, None).unwrap();
    assert_eq!(page["total"], 1);
    assert_eq!(page["next"], Value::Null);
    let shown = &page["holds"][0];
    assert_eq!(shown["provider"], "claude");
    assert_eq!(shown["worker_status"], Value::Null);
    assert_eq!(shown["files"], json!(["."]));
    let hold = inspected(&st).remove(0);
    assert_eq!(
        (hold.project.as_str(), hold.id.as_str(), hold.attempt),
        (projects[0].as_str(), first.id.as_str(), 1)
    );
    assert_eq!((hold.revision.len(), hold.worker_generation), (64, None));

    // Consent is explicit, and no extra field can widen the request.
    let before = st.store.change_count();
    for bad in [
        json!({"hold":hold}),
        json!({"hold":hold,"remote_may_continue":false}),
        json!({"hold":hold,"remote_may_continue":true,"resend":true}),
        json!({"hold":{"project":hold.project,"id":hold.id},"remote_may_continue":true}),
    ] {
        assert!(holds::acknowledge(&st, bad).await.is_err());
    }
    assert_eq!(st.store.change_count(), before);

    let threads = count(&st, "threads");
    acknowledge(&st, &hold).await.unwrap();
    assert_eq!(phase(&st, &first.id), None);
    assert_eq!(tombstone(&st, &first.id), Some(("uncertain".into(), false)));
    assert_eq!(total(&st), 0);
    assert_eq!(count(&st, "optimization_acknowledged"), 1);
    assert_eq!(count(&st, "optimization_result"), 0, "not a completion");
    assert_eq!(count(&st, "threads"), threads, "nothing relaunched");

    // Replay, restart passes and a second enrollment all change nothing.
    let before = st.store.change_count();
    assert!(acknowledge(&st, &hold).await.is_err());
    admission::recover(&st).unwrap();
    assert_eq!(st.store.change_count(), before);
    assert!(admission::stage(&st, &first).is_err(), "no second send right");
    assert!(admission::claim(&st, &conflict).unwrap());
}

/// The planner's own snapshot counts the same launches as this list, so a start that doesn't go
/// through the queue can't take their slot or files either.
#[tokio::test]
async fn the_planner_reserves_what_the_owner_has_not_acknowledged() {
    use crate::orchestration::dispatch;
    for (removed, limit, reason) in [(false, 1, "parallel_limit"), (true, 1, "parallel_limit"), (false, 3, "file_conflict"), (true, 3, "file_conflict")] {
        let root = tempfile::tempdir().unwrap();
        let (st, projects, account) = host(root.path());
        let first = unconfirmed(&st, &projects[0], &account, "fixture/first");
        let next = queued_web(&st, &projects[0], &account, "fixture/second");
        let other = queued_web(&st, &projects[1], &account, "fixture/other");
        if removed {
            st.store.delete_thread(&first.id).unwrap();
        }
        // Without any planner setting it still counts.
        assert!(dispatch::hold(&st, &next).unwrap().is_some(), "removed {removed}");
        crate::orchestration::ipc::set_state(&st, json!({"scope":"project","project_id":projects[0],"policy":{"max_parallel":limit}})).unwrap();
        assert_eq!(dispatch::hold(&st, &next).unwrap().as_deref(), Some(reason), "removed {removed}");
        assert_eq!(dispatch::snapshot(&st, &next).unwrap().unwrap()["capacity"]["uncertain"], 1);
        assert_eq!(dispatch::hold(&st, &other).unwrap(), None, "another project");
        acknowledge(&st, &inspected(&st).remove(0)).await.unwrap();
        assert_eq!(dispatch::hold(&st, &next).unwrap(), None, "removed {removed}");
    }
}

/// T262: marking an unconfirmed cloud worker done must not release its files. Completion is
/// declined (no verified outcome), the reservation stays, and so must the overlap protection.
#[tokio::test]
async fn an_unconfirmed_cloud_worker_marked_done_keeps_its_files() {
    for status in ["done", "failed", "stopped"] {
        let root = tempfile::tempdir().unwrap();
        let (st, projects, account) = host(root.path());
        let first = unconfirmed(&st, &projects[0], &account, "fixture/first");
        let conflict = queued_web(&st, &projects[0], &account, "fixture/second");
        // Mark done (or fail/stop) without any verified completion.
        st.store.set_thread_status(&first.id, status, None).unwrap();
        for _ in 0..3 {
            admission::recover(&st).unwrap();
            admission::repair(&st).unwrap();
        }
        assert!(phase(&st, &first.id).is_some(), "{status}: the reservation is still outstanding");
        assert!(refused(&st, &conflict), "{status}: another worker entered the same files");
        assert_eq!(count(&st, "optimization_result"), 0, "{status}: no completion was manufactured");
    }
}

#[tokio::test]
async fn a_listed_workers_acknowledgement_is_not_a_result() {
    for status in ["failed", "stopped", "done"] {
        let root = tempfile::tempdir().unwrap();
        let (st, projects, account) = host(root.path());
        let first = unconfirmed(&st, &projects[0], &account, "fixture/first");
        let child = dependent(&st, &first).await;
        let conflict = queued_web(&st, &projects[0], &account, "fixture/second");
        match status {
            "done" => st.store.mark_worker_done(&first.id, 0).unwrap(),
            _ => st.store.set_thread_status(&first.id, status, None).unwrap(),
        }
        assert_eq!(phase(&st, &first.id).as_deref(), Some("uncertain"));
        // Admission does not count a closed worker's files, only its place.
        if status != "done" {
            assert!(refused(&st, &conflict), "{status}");
        }
        let hold = inspected(&st).remove(0);
        assert_eq!(hold.worker_generation, Some(0));

        // A seat registered on this computer may still save its session.
        let rx = register_seat(&st, &first).await;
        assert!(acknowledge(&st, &hold).await.is_err(), "{status}");
        st.workers.lock().await.remove(&first.id);
        drop(rx);
        acknowledge(&st, &hold).await.unwrap();

        let t = st.store.thread(&first.id).unwrap();
        assert_eq!((t.status.as_str(), t.session_id), (status, None));
        assert!(admission::claim(&st, &conflict).unwrap(), "{status}");
        // Closing the worker now must not unlock the work that waits for it.
        st.store.mark_worker_done(&first.id, 0).unwrap();
        let first = st.store.thread(&first.id).unwrap();
        assert!(!completion::satisfied(&st.store, &first).unwrap());
        let child = st.store.thread(&child).unwrap();
        assert!(refused(&st, &child), "{status}");
        assert_eq!(count(&st, "optimization_result"), 0);
        st.store.delete_thread(&first.id).unwrap();
        admission::recover(&st).unwrap();
        assert_eq!(total(&st), 0, "{status} is not held again");
    }
}

#[tokio::test]
async fn stale_or_foreign_bindings_release_nothing() {
    let root = tempfile::tempdir().unwrap();
    let (st, projects, account) = host(root.path());
    let first = unconfirmed(&st, &projects[0], &account, "fixture/first");
    let hold = inspected(&st).remove(0);
    let mut wrong = vec![hold.clone(); 7];
    wrong[0].project = projects[1].clone();
    wrong[1].id = "other".into();
    wrong[2].row += 1;
    wrong[3].revision = "b".repeat(64);
    wrong[4].attempt += 1;
    wrong[5].phase = serde_json::from_value(json!("launch_unknown")).unwrap();
    wrong[6].worker_generation = None;
    let before = st.store.change_count();
    for w in &wrong {
        assert!(acknowledge(&st, w).await.is_err(), "{w:?}");
    }
    assert_eq!(st.store.change_count(), before);

    // Each real change after the inspection makes it stale.
    let set = |sql: &str| {
        assert_eq!(st.store.conn().execute(sql, [&first.id]).unwrap(), 1);
    };
    for (change, undo) in [
        (
            "UPDATE threads SET session_id='late' WHERE id=?",
            "UPDATE threads SET session_id=NULL WHERE id=?",
        ),
        (
            "UPDATE threads SET status='starting' WHERE id=?",
            "UPDATE threads SET status='failed' WHERE id=?",
        ),
        (
            "UPDATE optimization_work_queue SET generation=2 WHERE id=?",
            "UPDATE optimization_work_queue SET generation=1 WHERE id=?",
        ),
        (
            "UPDATE optimization_work_queue SET phase='running' WHERE id=?",
            "UPDATE optimization_work_queue SET phase='uncertain' WHERE id=?",
        ),
    ] {
        set(change);
        assert!(acknowledge(&st, &hold).await.is_err(), "{change}");
        set(undo);
    }
    admission::recover(&st).unwrap();
    assert_eq!(phase(&st, &first.id).as_deref(), Some("launch_unknown"));
    assert!(acknowledge(&st, &hold).await.is_err(), "reclassified");
    let hold = inspected(&st).remove(0);
    st.store.delete_thread(&first.id).unwrap();
    assert!(acknowledge(&st, &hold).await.is_err(), "worker removed since");
    assert_eq!(
        tombstone(&st, &first.id),
        Some(("launch_unknown".into(), true))
    );
    acknowledge(&st, &inspected(&st)[0]).await.unwrap();
    assert_eq!(phase(&st, &first.id), None);
}

#[tokio::test]
async fn only_ambiguous_cloud_launches_are_offered() {
    let root = tempfile::tempdir().unwrap();
    let (st, projects, account) = host(root.path());
    running(&st, &projects[0]);
    let local = writer(&st, &projects[1]);
    assert!(admission::claim(&st, &local).unwrap());
    assert_eq!(phase(&st, &local.id).as_deref(), Some("uncertain"));
    queued_web(&st, &projects[0], &account, "fixture/queued");
    assert_eq!(total(&st), 0);

    // Reading a store that never used the queue installs nothing.
    let (fresh, ..) = fixture();
    fresh
        .store
        .conn()
        .execute_batch("DROP TABLE IF EXISTS optimization_retired")
        .unwrap();
    let before = fresh.store.change_count();
    assert_eq!(total(&fresh), 0);
    assert_eq!(fresh.store.change_count(), before);
}

#[tokio::test]
async fn concurrent_acknowledgements_and_removal_have_one_winner() {
    let root = tempfile::tempdir().unwrap();
    let (st, projects, account) = host(root.path());
    let first = unconfirmed(&st, &projects[0], &account, "fixture/first");
    let listed = root.path().join("listed.sqlite");
    st.store.snapshot_to(&listed).unwrap();
    let hold = inspected(&st).remove(0);
    let race = |path: &Path, hold: &Hold, senders: usize, remove: bool| {
        let stores: Vec<_> = (0..senders).map(|_| Store::open(path).unwrap()).collect();
        let remover = remove.then(|| Store::open(path).unwrap());
        let start = Barrier::new(senders + usize::from(remove));
        std::thread::scope(|s| {
            let sends: Vec<_> = stores
                .iter()
                .map(|store| {
                    s.spawn(|| {
                        start.wait();
                        holds::release(&mut store.conn(), hold).is_ok()
                    })
                })
                .collect();
            if let Some(store) = &remover {
                start.wait();
                store.delete_thread(&hold.id).unwrap();
            }
            sends
                .into_iter()
                .map(|t| t.join().unwrap())
                .filter(|won| *won)
                .count()
        })
    };
    let wins = race(&listed, &hold, 2, true);
    let store = Store::open(&listed).unwrap();
    let held: i64 = store
        .conn()
        .query_row(
            "SELECT count(*) FROM optimization_work_queue WHERE id=?",
            [&first.id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(wins as i64 + held, 1, "released once or still held");

    st.store.delete_thread(&first.id).unwrap();
    let gone = root.path().join("gone.sqlite");
    st.store.snapshot_to(&gone).unwrap();
    assert_eq!(race(&gone, &inspected(&st)[0], 8, false), 1);
}

#[tokio::test]
async fn a_full_queue_frees_one_place_per_acknowledgement() {
    let root = tempfile::tempdir().unwrap();
    let (st, projects, _) = host(root.path());
    // Its own files, so that only the queue's limit holds it.
    let t = writer_of(&st, &projects[0], json!({"files":["own"]}));
    // The same worker key in both projects, then 254 more in the second.
    for (project, from, to) in [(&projects[0], 1, 1), (&projects[1], 1, 255)] {
        for table in ["optimization_work_queue", "optimization_retired"] {
            let held = if table.ends_with("retired") { (",held", ",1") } else { ("", "") };
            st.store
                .conn()
                .execute(
                    &format!(
                        "WITH RECURSIVE rows(n) AS (VALUES(?3) UNION ALL SELECT n+1 FROM rows WHERE n<?4)
                         INSERT INTO {table}(project,id,definition,generation,phase,starts{})
                         SELECT ?1,'gone-'||n,json_set(q.definition,'$.id','gone-'||n,'$.project',?1,
                             '$.facts.files',json_array('fixture/'||n)),1,'uncertain',0{}
                         FROM rows CROSS JOIN optimization_work_queue q WHERE q.id=?2",
                        held.0, held.1
                    ),
                    rusqlite::params![project, t.id, from, to],
                )
                .unwrap();
        }
    }
    let full = |st: &AppState| {
        admission::claim(st, &t).is_err_and(|e| e.is::<admission::ContextLimit>())
    };
    admission::recover(&st).unwrap();
    coordinator::start_queued(&st, &st.sink()).await;
    assert!(full(&st));
    let mut seen = vec![];
    let mut after = None;
    loop {
        let page = holds::list(&st, after).unwrap();
        assert_eq!(page["total"], 256);
        for h in page["holds"].as_array().unwrap() {
            seen.push(serde_json::from_value::<Hold>(h["hold"].clone()).unwrap());
        }
        after = page["next"].as_i64();
        if after.is_none() {
            break;
        }
    }
    assert_eq!(seen.len(), 256, "every hold can be reached once");
    assert!(seen.windows(2).all(|w| w[0].row < w[1].row));

    let own = seen.iter().find(|h| h.project == projects[0]).unwrap();
    acknowledge(&st, own).await.unwrap();
    assert!(admission::claim(&st, &t).unwrap());
    let left = holds::list(&st, None).unwrap();
    assert_eq!(left["total"], 255, "no other hold is touched");
    assert!(left["holds"]
        .as_array()
        .unwrap()
        .iter()
        .any(|h| h["hold"]["id"] == "gone-1" && h["hold"]["project"] == projects[1]));
}

/// A reviewer whose launch was never confirmed holds its slot until it is marked done, which is how
/// Council's report asks for a new one.
#[tokio::test]
async fn marking_a_lost_reviewer_done_lets_a_new_one_start() {
    use crate::orchestration::dispatch;
    for done in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let (st, projects, account) = host(root.path());
        let first = unconfirmed(&st, &projects[0], &account, "fixture/first");
        st.store.conn().execute("UPDATE threads SET profile='read_only',backend='codex',created_by='autopilot' WHERE id=?1", [&first.id]).unwrap();
        let next = queued_web(&st, &projects[0], &account, "fixture/second");
        crate::orchestration::ipc::set_state(&st, json!({"scope":"project","project_id":projects[0],"policy":{"max_parallel":1}})).unwrap();
        let t = st.store.thread(&first.id).unwrap();
        assert!(st.store.cloud_launch_unconfirmed(&t).unwrap());
        if done { st.store.finish_worker(&t.id, t.generation, None).unwrap(); }
        assert_eq!(dispatch::hold(&st, &next).unwrap().as_deref(), (!done).then_some("parallel_limit"));
    }
}
