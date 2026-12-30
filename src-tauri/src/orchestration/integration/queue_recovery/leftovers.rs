//! Queue rows that outlive their worker's turn must not hold other queued work for good.
//! Fixture rows only. No provider or worker process is started.
use super::reservation_release::{phase, refused, writer};
use super::*;
use crate::optimization::holds::{self, Hold};

fn set(st: &AppState, sql: &str, id: &str) {
    assert_eq!(st.store.conn().execute(sql, [id]).unwrap(), 1, "{sql}");
}

/// The row as admission reads it, without the Codex status that `thread` derives.
fn saved(st: &AppState, id: &str) -> Thread {
    Store::thread_in(&st.store.conn(), id).unwrap()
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

/// Dec 29 2026: 256 open rows, 228 of them of workers marked done, shut the queue of every project.
/// Only rows that still reserve something count against the limit, however many others there are.
#[tokio::test]
async fn open_rows_of_finished_workers_do_not_fill_the_queue_limit() {
    let root = tempfile::tempdir().unwrap();
    let (st, projects, account) = host(root.path());
    let next = queued_web(&st, &projects[0], &account, "fixture/next");
    let open = |n: usize, status: &str, row: &str| for i in 0..n {
        let t = st.store.insert_thread(&projects[1], "Old", "probe", "claude", &account.id, None, "read_only", "user", "worker", true).unwrap();
        set(&st, &format!("UPDATE threads SET status='{status}',cloud_phase='sent',session_id='{status}-{row}-{i}' WHERE id=?"), &t.id);
        assert_eq!(st.store.conn().execute(
            "INSERT INTO optimization_work_queue(project,id,definition,generation,phase,starts)
             SELECT ?1,?2,json_set(definition,'$.id',?2,'$.project',?1),1,?3,1 FROM optimization_work_queue WHERE id=?4",
            params![projects[1], t.id, row, next.id]).unwrap(), 1);
    };
    open(256, "done", "running");
    open(20, "idle", "running");
    open(20, "stopped", "worker_missing");
    // Removed workers whose launch may have arrived still reserve: 255 of them and the candidate fit.
    let orphans = |from: usize, to: usize| for i in from..to {
        st.store.conn().execute(
            "INSERT INTO optimization_work_queue(project,id,definition,generation,phase,starts)
             SELECT ?1,?2,json_set(definition,'$.id',?2,'$.project',?1),1,'uncertain',0 FROM optimization_work_queue WHERE id=?3",
            params![projects[1], format!("removed-{i}"), next.id]).unwrap();
    };
    orphans(0, 256);
    let error = admission::claim(&st, &next).unwrap_err();
    assert!(error.is::<admission::ContextLimit>(), "{error:#}");
    assert_eq!(phase(&st, &next.id).as_deref(), Some("queued"));
    set(&st, "DELETE FROM optimization_work_queue WHERE id=?", "removed-0");
    assert!(admission::claim(&st, &next).unwrap(), "255 reservations and the candidate");
    assert_eq!(phase(&st, &next.id).as_deref(), Some("uncertain"), "the send right was used");
    let kept: i64 = st.store.conn().query_row(
        "SELECT count(*) FROM optimization_work_queue WHERE phase='running'", [], |r| r.get(0)).unwrap();
    assert_eq!(kept, 276, "no outcome was made up");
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
        async move { crate::mcp::tools::call(&st, &grant, "remove_unstarted_worker", &json!({"id": id})).await }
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

/// Hearthwood's records of Dec 25 2026, updated to this version with nothing cleaned up. Numbers
/// are the thread numbers there minus 308.
#[tokio::test]
async fn hearthwoods_queue_recovers_from_an_update_alone() {
    const MIN: i64 = 60_000;
    let root = tempfile::tempdir().unwrap();
    let (st, projects, claude) = host(root.path());
    let project = projects[0].clone();
    let mut config = projects::project_input(&st.store.project(&project).unwrap());
    config.github_repo = Some("fixture/repo".into());
    st.store.update_project(&project, &config).unwrap();
    let codex = st.store.project(&project).unwrap().coordinator_account_id.unwrap();
    let coordinator = seat(&st, &project);
    crate::orchestration::ipc::set_state(&st, json!({"scope":"project","project_id":project,"policy":{"max_parallel":3}})).unwrap();
    let now = crate::store::now_ms();
    let add = |provider: &str, files: Option<&str>| {
        let (account, facts) = (if provider == "codex" { &codex } else { &claude.id }, files.map_or(json!({}), |f| json!({"files":[f]})));
        let t = st.store.create_configured_thread(&project, "CI part", "probe", provider, account, None, "edit_in_worktree",
            "coordinator", "worker", &facts, &json!({}), false, true).unwrap();
        set(&st, "UPDATE threads SET status='queued',cloud_phase='pending' WHERE id=?", &t.id);
        st.store.thread(&t.id).unwrap()
    };
    let queued = |provider: &str, files: Option<&str>| {
        let t = add(provider, files);
        admission::stage(&st, &t).unwrap();
        t.id
    };
    let row = |id: &str, phase: &str| set(&st, &format!("UPDATE optimization_work_queue SET phase='{phase}',generation=1 WHERE id=?"), id);
    let sent = |id: &str, status: &str, ago: i64, monitor: Value| {
        assert_eq!(st.store.conn().execute("UPDATE threads SET status=?2,cloud_phase='sent',session_id='s-'||number,generation=1,started_at=?3,updated_at=?3,
            branch='codex/'||number,base='main',reserved_repo='fixture/repo',cloud_env='env',cloud_monitor=?4 WHERE id=?1",
            params![id, status, now - ago, (!monitor.is_null()).then(|| monitor.to_string())]).unwrap(), 1);
    };
    let lost = |at: i64| json!({"state":"unknown","since":now - at - MIN,"last_activity":now - at - MIN,"transport_error":now - at,"disconnected":true,
        "disconnect":{"cause":"launcher_exit","at":now - at,"exit_code":1}});

    // 309 was sent and never answered. 310 was cut off before it was sent.
    let (t309, t310) = (queued("codex", None), queued("codex", None));
    let cut = "UPDATE threads SET status='failed',error='Cloud launch interrupted. Check the provider manually. No automatic retry.'";
    st.store.conn().execute(&format!("{cut},cloud_phase='sent',generation=1,started_at=?2,updated_at=?2 WHERE id=?1"), params![t309, now - 120 * MIN]).unwrap();
    st.store.conn().execute(&format!("{cut},cloud_phase='configured',updated_at=?2 WHERE id=?1"), params![t310, now - 120 * MIN]).unwrap();
    row(&t309, "worker_missing");
    row(&t310, "launch_unknown");
    // 311-314, the first copies. Nobody named their files.
    let first: Vec<_> = (0..4).map(|_| queued("codex", None)).collect();
    // 315-317 started outside the queue.
    let t315 = add("codex", Some("tools/survival")).id;
    sent(&t315, "working", 115 * MIN, lost(100 * MIN));
    let t316 = add("codex", Some("tools/verify")).id;
    sent(&t316, "stopped", 115 * MIN, lost(100 * MIN));
    let t317 = add("codex", Some("tools/launcher")).id;
    sent(&t317, "idle", 110 * MIN, json!({"state":"completed","since":now - 100 * MIN,"last_event":now - 100 * MIN,"disconnected":true}));
    // 318-321, the second copies.
    let second: Vec<_> = ["runner", "pilot", "linux", "building"].map(|f| queued("codex", Some(&format!("tools/{f}")))).into();
    let t322 = add("codex", None).id;
    set(&st, "UPDATE threads SET profile='read_only',created_by='autopilot' WHERE id=?", &t322);
    sent(&t322, "working", 100 * MIN, lost(90 * MIN));
    let t323 = add("claude", Some("tools/runner")).id;
    sent(&t323, "cloud_pending", 80 * MIN, Value::Null);
    let last = [queued("claude", Some("tools/pilot")), queued("claude", Some("tools/linux"))];

    // The update: Council closes, and the new version opens the same data.
    let path = root.path().join("update.sqlite");
    st.store.snapshot_to(&path).unwrap();
    let store = Store::open(&path).unwrap();
    store.mark_threads_interrupted().unwrap();
    let st = Arc::new(AppState::new(st.paths.clone(), store, st.settings()));
    admission::recover(&st).unwrap();
    projects::overtaken::hold_once(&st).unwrap();
    let thread = |id: &str| st.store.thread(id).unwrap();
    let waiting = |id: &str| projects::queue::waiting_for(&st, &thread(id));

    // 311-314 and 318-321 can't start. 324 and 325 both can, at once and beside 323.
    for id in first.iter().chain(&second) {
        assert_eq!(waiting(id).unwrap()["reason"], "overtaken");
        assert!(refused(&st, &saved(&st, id)));
    }
    for id in &last {
        assert_eq!(waiting(id), None);
        assert!(admission::claim(&st, &thread(id)).unwrap());
    }

    // The coordinator is told once, also after another start.
    projects::overtaken::hold_once(&st).unwrap();
    let notes: Vec<_> = st.store.coordinator_notes().unwrap().into_iter().filter(|n| n.text.contains("queue shut")).collect();
    let n = |id: &String| thread(id).number.to_string();
    let numbers = |ids: &mut dyn Iterator<Item = &String>| ids.map(n).collect::<Vec<_>>().join(", ");
    assert_eq!(notes.len(), 1);
    assert!(notes[0].text.contains(&format!("after them: threads {}.", numbers(&mut first.iter().chain(&second)))), "{}", notes[0].text);
    assert!(notes[0].text.contains(&format!("never got a session: threads {}.", numbers(&mut [&t309, &t310].into_iter()))), "{}", notes[0].text);

    // The restarted monitors give up after 30 seconds. That frees nothing and holds nothing new.
    for id in [&t315, &t322] {
        let t = thread(id);
        let mut m = serde_json::to_value(t.cloud_monitor.as_ref().unwrap()).unwrap();
        m["recovery"] = json!({"deadline_ms":now,"timed_out":true,"manual":false,"generation":t.generation,"session":t.session_id,"account":t.account_id,"env":t.cloud_env});
        st.store.conn().execute("UPDATE threads SET error='Local monitor stopped',cloud_monitor=?2 WHERE id=?1", params![id, m.to_string()]).unwrap();
        assert!(thread(id).codex_recovery_held());
    }
    let grant = Grant { owner: Owner::Coordinator, project_id: project.clone(), thread_id: coordinator.id.clone() };
    let call = |tool: &'static str, id: &String| {
        let (st, grant, id) = (st.clone(), grant.clone(), id.clone());
        async move { crate::mcp::tools::call(&st, &grant, tool, &json!({"id": id})).await }
    };
    // 325's claim is given back, to see what the lost turns leave: 323 and 324 use two slots of three.
    set(&st, "UPDATE optimization_work_queue SET phase='queued' WHERE id=?", &last[1]);
    assert_eq!(waiting(&last[1]), None);

    // The coordinator clears every leftover by itself, and keeps the one it still needs.
    for id in first.iter().chain(&second[..3]).chain([&t309, &t310]) {
        call("remove_unstarted_worker", id).await.unwrap();
        assert!(st.store.thread(id).is_err());
        assert_eq!(phase(&st, id), None);
    }
    for id in [&t315, &t316, &t317, &t323] {
        assert!(call("remove_unstarted_worker", id).await.is_err(), "it has a session");
    }
    projects::overtaken::keep(&st, &thread(&second[3])).unwrap();
    assert_eq!(waiting(&second[3]), None);
    assert!(call("keep_queued_worker", &second[3]).await.is_err(), "it isn't on hold any more");

    // Nobody else gets 315's files until the coordinator gives it up.
    set(&st, "UPDATE orchestration_tasks SET body='{\"files\":[\"tools/survival\"]}' WHERE id=?", &last[1]);
    assert_eq!(waiting(&last[1]).unwrap()["reason"], "file_conflict");
    call("stop_worker", &t315).await.unwrap();
    assert_eq!(waiting(&last[1]), None);
    assert_eq!(thread(&t315).status, "stopped");
}

/// A launch that never answered frees its slot after a while, and the files its task named a day later.
#[tokio::test]
async fn a_launch_that_never_answered_keeps_only_declared_files() {
    for (files, reason) in [(None, None), (Some("src/a"), Some("file_conflict"))] {
        let root = tempfile::tempdir().unwrap();
        let (st, projects, account) = host(root.path());
        crate::orchestration::ipc::set_state(&st, json!({"scope":"project","project_id":projects[0],"policy":{"max_parallel":1}})).unwrap();
        let first = queued_web(&st, &projects[0], &account, "fixture/first");
        let next = queued_web(&st, &projects[0], &account, "fixture/second");
        assert!(admission::claim(&st, &first).unwrap());
        st.store.conn().execute("INSERT OR REPLACE INTO orchestration_tasks(id,body) VALUES(?,?)", params![next.id, json!({"files":["src"]}).to_string()]).unwrap();
        if let Some(f) = files {
            st.store.conn().execute("INSERT OR REPLACE INTO orchestration_tasks(id,body) VALUES(?,?)", params![first.id, json!({"files":[f]}).to_string()]).unwrap();
        }
        let ended = |ago: i64| {
            st.store.conn().execute("UPDATE threads SET status='failed',created_by='coordinator',cloud_phase='sent',started_at=?2,updated_at=?2 WHERE id=?1",
                params![first.id, crate::store::now_ms() - ago * 60_000]).unwrap();
        };
        let hold = || crate::orchestration::dispatch::hold(&st, &next).unwrap();
        ended(44);
        assert_eq!(hold().as_deref(), Some("parallel_limit"));
        ended(46);
        assert_eq!(hold().as_deref(), reason);
        ended(24 * 60 + 40);
        assert_eq!(hold().as_deref(), reason);
        ended(24 * 60 + 46);
        assert_eq!(hold(), None);
        assert_eq!(listed(&st).len(), 1, "the owner still sees it");
        // Removing it would leave a reservation that only the owner can clear.
        let error = projects::remove_unstarted(&st, &first.id).await.unwrap_err().to_string();
        assert!(error.contains("may have reached its provider"), "{error}");
        assert!(st.store.thread(&first.id).is_ok());
    }
}

/// A Codex launch counts as working before it has a task ID. Cut off by a restart, it keeps its
/// files from the start, although recovery reads its queue row only passes later.
#[tokio::test]
async fn a_cut_off_launch_is_held_before_recovery_reaches_its_row() {
    let root = tempfile::tempdir().unwrap();
    let (st, projects, account) = host(root.path());
    crate::orchestration::ipc::set_state(&st, json!({"scope":"project","project_id":projects[0],"policy":{"max_parallel":3}})).unwrap();
    for n in 0..40 {
        let t = queued_web(&st, &projects[1], &account, &format!("fixture/old{n}"));
        set(&st, "UPDATE optimization_work_queue SET phase='done' WHERE id=?", &t.id);
        set(&st, "UPDATE threads SET status='done' WHERE id=?", &t.id);
    }
    let next = queued_web(&st, &projects[0], &account, "fixture/next");
    let p = st.store.project(&projects[0]).unwrap();
    let codex = p.coordinator_account_id.clone().unwrap();
    let t = st.store.insert_thread(&p.id, "cut", "probe", "codex", &codex, None, "edit_in_worktree", "user", "worker", true).unwrap();
    st.store.queue_cloud_launch(&t, &p, "codex/cut", "main", None, "fixture").unwrap();
    let t = saved(&st, &t.id);
    admission::stage(&st, &t).unwrap();
    assert!(admission::claim(&st, &t).unwrap());
    st.store.claim_cloud_queue(&t.id).unwrap().unwrap();
    let run = st.store.begin_codex_run(&t.id, &codex, 0, true).unwrap();
    st.store.set_run_status(&t.id, run.generation, "working", None).unwrap();
    admission::observe(&st, &st.store.thread(&t.id).unwrap()).unwrap();
    st.store.mark_threads_interrupted().unwrap();
    admission::recover(&st).unwrap();
    assert_eq!(phase(&st, &t.id).as_deref(), Some("running"), "recovery hasn't reached it");
    assert!(refused(&st, &next));
    assert_eq!(listed(&st).len(), 1);
    // Codex refused it, or it was never sent: no task exists, so nothing is held.
    for error in [format!("{} probe", crate::projects::cloud_capacity::REFUSED), "Launch stopped. No prompt sent.".into()] {
        st.store.conn().execute("UPDATE threads SET error=?2 WHERE id=?1", params![t.id, error]).unwrap();
        assert!(listed(&st).is_empty());
        assert_eq!(crate::orchestration::dispatch::hold(&st, &next).unwrap(), None, "{error}");
    }
    assert!(admission::claim(&st, &next).unwrap());
}

#[tokio::test]
async fn removing_a_queued_local_worker_removes_its_folder() {
    let root = tempfile::tempdir().unwrap();
    let (st, projects, _) = host(root.path());
    let t = writer(&st, &projects[0]);
    let dir = st.paths.projects().join(&projects[0]).join("scratch").join(&t.id);
    std::fs::create_dir_all(&dir).unwrap();
    st.store.set_thread_worktree(&t.id, dir.to_str().unwrap(), None, None).unwrap();
    set(&st, "UPDATE threads SET created_by='coordinator' WHERE id=?", &t.id);
    projects::remove_unstarted(&st, &t.id).await.unwrap();
    assert!(!dir.exists() && st.store.thread(&t.id).is_err());
}

/// A local worker gets its start time before it is queued. That isn't a newer worker that started.
#[tokio::test]
async fn only_a_newer_worker_that_left_the_queue_overtakes() {
    let root = tempfile::tempdir().unwrap();
    let (st, projects, account) = host(root.path());
    let left = queued_web(&st, &projects[0], &account, "fixture/left");
    set(&st, "UPDATE threads SET status='failed',cloud_phase='configured' WHERE id=?", &left.id);
    set(&st, "UPDATE optimization_work_queue SET phase='launch_unknown',generation=1 WHERE id=?", &left.id);
    let ids: Vec<_> = (0..2).map(|_| {
        let t = writer(&st, &projects[0]);
        set(&st, "UPDATE threads SET created_by='coordinator' WHERE id=?", &t.id);
        st.store.set_thread_started(&t.id).unwrap();
        t.id
    }).collect();
    let held = || ids.iter().map(|id| projects::overtaken::held(&st, id).unwrap()).collect::<Vec<_>>();
    projects::overtaken::hold_once(&st).unwrap();
    assert_eq!(held(), [false, false]);

    // The second one did start. If the note can't be stored, nothing is held and the next start tries again.
    st.store.conn().execute_batch("DROP TABLE queue_overtaken; CREATE TEMP TRIGGER no_note BEFORE INSERT ON coordinator_notes BEGIN SELECT RAISE(ABORT,'fixture'); END;").unwrap();
    set(&st, "UPDATE threads SET status='working' WHERE id=?", &ids[1]);
    assert!(projects::overtaken::hold_once(&st).is_err());
    assert_eq!(held(), [false, false]);
    st.store.conn().execute_batch("DROP TRIGGER temp.no_note").unwrap();
    projects::overtaken::hold_once(&st).unwrap();
    assert_eq!(held(), [true, false]);
    assert_eq!(st.store.coordinator_notes().unwrap().len(), 1);
    assert_eq!(st.pending_notes.lock().unwrap()[&projects[0]].len(), 1);
}
