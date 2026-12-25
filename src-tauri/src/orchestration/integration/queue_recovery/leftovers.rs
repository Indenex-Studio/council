//! Queue rows that outlive their worker's turn must not hold other queued work for good.
//! Fixture rows only. No provider or worker process is started.
use super::reservation_release::{phase, refused, writer};
use super::*;
use crate::optimization::holds::{self, Hold};

fn set(st: &AppState, sql: &str, id: &str) {
    assert_eq!(st.store.conn().execute(sql, [id]).unwrap(), 1, "{sql}");
}

fn listed(st: &AppState) -> Vec<Hold> {
    holds::list(st, None).unwrap()["holds"].as_array().unwrap().iter()
        .map(|h| serde_json::from_value(h["hold"].clone()).unwrap()).collect()
}

/// Dec 25 2026: launches cut off by a restart and workers long done kept every queued worker of
/// their project waiting, while a start outside the queue went ahead.
#[tokio::test]
async fn an_open_row_of_an_ended_cloud_worker_holds_nothing() {
    for (status, cloud_phase, session, row) in [
        ("failed", "configured", "NULL", "launch_unknown"),
        ("done", "sent", "'s'", "running"),
        ("stopped", "sent", "'s'", "worker_missing"),
    ] {
        let root = tempfile::tempdir().unwrap();
        let (st, projects, account) = host(root.path());
        let first = queued_web(&st, &projects[0], &account, "fixture/first");
        let next = queued_web(&st, &projects[0], &account, "fixture/second");
        assert!(admission::claim(&st, &first).unwrap());
        assert!(refused(&st, &next), "{status}: a launch in progress holds its files");
        set(&st, &format!("UPDATE threads SET status='{status}',cloud_phase='{cloud_phase}',session_id={session} WHERE id=?"), &first.id);
        set(&st, &format!("UPDATE optimization_work_queue SET phase='{row}' WHERE id=?"), &first.id);
        assert!(listed(&st).is_empty(), "{status}: nothing to decide");
        assert_eq!(crate::orchestration::dispatch::hold(&st, &next).unwrap(), None);
        assert!(admission::claim(&st, &next).unwrap(), "{status} {row}");
        assert_eq!(phase(&st, &first.id).as_deref(), Some(row), "no outcome was made up");
    }
}

/// A launch that was sent and then lost keeps its files, so the owner must be able to see and
/// release it whatever its row says. Removing such a worker releases it too, as before.
#[tokio::test]
async fn a_missing_worker_without_a_session_is_offered_to_the_owner() {
    for removed in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let (st, projects, account) = host(root.path());
        let first = queued_web(&st, &projects[0], &account, "fixture/first");
        let next = queued_web(&st, &projects[0], &account, "fixture/second");
        assert!(admission::claim(&st, &first).unwrap());
        set(&st, "UPDATE threads SET status='failed',cloud_phase='sent' WHERE id=?", &first.id);
        set(&st, "UPDATE optimization_work_queue SET phase='worker_missing' WHERE id=?", &first.id);
        if removed {
            st.store.delete_thread(&first.id).unwrap();
        }
        if !removed {
            assert!(refused(&st, &next));
            let hold = listed(&st).remove(0);
            holds::acknowledge(&st, json!({"hold":hold,"remote_may_continue":true})).await.unwrap();
        }
        assert!(listed(&st).is_empty());
        assert!(admission::claim(&st, &next).unwrap(), "removed {removed}");
    }
}

#[tokio::test]
async fn a_coordinator_removes_only_its_own_workers_that_never_started() {
    let root = tempfile::tempdir().unwrap();
    let (st, projects, account) = host(root.path());
    let grant = Grant { owner: Owner::Coordinator, project_id: projects[0].clone(), thread_id: seat(&st, &projects[0]).id };
    let remove = |t: &Thread| {
        let (st, grant, id) = (st.clone(), grant.clone(), t.id.clone());
        async move { crate::mcp::tools::call(&st, &grant, "remove_queued_worker", &json!({"id": id})).await }
    };
    let first = queued_web(&st, &projects[0], &account, "fixture/first");
    let error = remove(&first).await.unwrap_err().to_string();
    assert!(error.contains("Only the user"), "{error}");
    let ours = "UPDATE threads SET created_by='coordinator' WHERE id=?";
    set(&st, ours, &first.id);

    // Reading it says what holds it now, not what held it when it was queued.
    let read = |t: &Thread| {
        let (st, grant, id) = (st.clone(), grant.clone(), t.id.clone());
        async move {
            let text = crate::mcp::tools::call(&st, &grant, "read_worker", &json!({"id": id})).await.unwrap();
            serde_json::from_str::<Value>(&text).unwrap()["waiting_for"].clone()
        }
    };
    assert!(read(&first).await.is_string());
    crate::orchestration::ipc::set_state(&st, json!({"scope":"project","project_id":projects[0],"policy":{"max_parallel":0}})).unwrap();
    assert_eq!(read(&first).await["reason"], "parallel_limit");

    // Another worker waits for it.
    let child = queued_web(&st, &projects[0], &account, "fixture/child");
    st.store.conn().execute("INSERT OR REPLACE INTO orchestration_tasks(id,body) VALUES(?,?)",
        params![child.id, json!({"dependencies":[first.id]}).to_string()]).unwrap();
    let error = remove(&first).await.unwrap_err().to_string();
    assert!(error.contains(&format!("thread {} depends", child.number)), "{error}");
    st.store.delete_thread(&child.id).unwrap();

    remove(&first).await.unwrap();
    assert!(st.store.thread(&first.id).is_err());
    assert_eq!(phase(&st, &first.id), None);

    // Anything that may have launched stays.
    let second = queued_web(&st, &projects[0], &account, "fixture/second");
    set(&st, ours, &second.id);
    set(&st, "UPDATE threads SET status='starting' WHERE id=?", &second.id);
    assert!(remove(&second).await.is_err());
    let foreign = writer(&st, &projects[1]);
    assert!(remove(&foreign).await.is_err(), "another project");
    assert!(st.store.thread(&second.id).is_ok() && st.store.thread(&foreign.id).is_ok());
}
