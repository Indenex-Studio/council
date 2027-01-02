use super::*;
use std::fs;

#[tokio::test]
async fn three_legacy_read_only_codex_sessions_recover_without_dispatch() {
    use crate::mcp::{tools, Grant, Owner};
    use crate::store::now_ms;
    use rusqlite::params;
    let (dir, initial, sink, p) = web_fixture();
    let db = dir.path().join("history.sqlite");
    let account = initial.store.accounts().unwrap().into_iter().find(|a| a.kind == BackendKind::Codex).unwrap();
    let coordinator = initial.store.create_thread_kind(&p.id, "Coordinator", "Observe", "codex",
        &account.id, None, "read_only", "user", "coordinator").unwrap();
    initial.store.set_thread_status(&coordinator.id, "stopped", None).unwrap();
    let at = now_ms() - 65 * 60_000;
    let saved = json!({"state":"failed","last_event":at+7,"last_activity":at,"last_check":at+9,
        "extra_legacy_field":"preserve"}).to_string();
    let mut ids = Vec::new();
    for n in 0..3 {
        let t = initial.store.insert_thread(&p.id, "Old review", "Review", "codex", &account.id,
            None, "read_only", "user", "worker", true).unwrap();
        let session = format!("saved-{n}");
        initial.store.reserve_branch(&t.id, &p, &format!("codex/review-{n}"), "main").unwrap();
        initial.store.conn().execute(
            "UPDATE threads SET status='working',cloud_phase='sent',generation=7,session_id=?2,
             started_at=?3,cloud_monitor=?4,last_activity='busy for 0 min' WHERE id=?1",
            params![t.id, session, at-1, (n == 1).then_some(&saved)],
        ).unwrap();
        if n == 0 {
            let old = initial.store.add_item(&t.id, "assistant", "Codex", "Saved answer", None, None, None).unwrap();
            initial.store.conn().execute("UPDATE thread_items SET created_at=? WHERE id=?", params![at, old.id]).unwrap();
            initial.store.add_events("thread", &t.id, &[
                json!({"type":"thread.started","thread_id":session}).to_string(),
                json!({"type":"turn.completed"}).to_string(),
            ]).unwrap();
        } else if n == 2 {
            // Neither a busy rejection nor the local clock proves progress.
            initial.store.add_events("thread", &t.id, &[
                json!({"type":"thread.started","thread_id":session}).to_string(),
                json!({"type":"turn.failed","error":{"message":"remote thread already has an active turn"}}).to_string(),
            ]).unwrap();
            let data = json!({"session":session,"account":account.id,"env":null});
            for (id, status) in [("uncertain","cloud_sending"), ("held","cloud_queued")] {
                initial.store.add_item_with_id(id, &t.id, "user", "User", id, Some(&data), Some(status), None).unwrap();
            }
        }
        initial.store.add_item(&t.id, "system", "Council", "Busy", None, None, None).unwrap();
        ids.push(t.id);
    }
    crate::orchestration::ipc::set_state(&initial, json!({"scope":"project",
        "project_id":p.id,"provider":"codex","policy":{"max_parallel":0}})).unwrap();
    let mut settings = initial.settings();
    settings.resume_after_restart = true;
    settings.codex_path = dir.path().join("missing-cli").display().to_string();
    initial.store.snapshot_to(&db).unwrap();
    drop(initial);
    for pass in 0..2 {
        let st = Arc::new(AppState::new(Paths::under(dir.path()), Store::open(&db).unwrap(), settings.clone()));
        let interrupted = st.store.mark_threads_interrupted().unwrap();
        assert_eq!(interrupted.len(), if pass == 0 { 3 } else { 0 });
        *st.interrupted.lock().unwrap() = interrupted;
        let before = st.store.change_count();
        resume_interrupted(&st).await;
        let grant = Grant { owner: Owner::Coordinator, project_id: p.id.clone(), thread_id: "fixture".into() };
        let rows: serde_json::Value = serde_json::from_str(&tools::call(&st, &grant, "list_workers", &json!({})).await.unwrap()).unwrap();
        for (n, id) in ids.iter().enumerate() {
            let view = thread_view(&st, id, Some(1), None, None).await.unwrap();
            let t = &view.thread;
            assert!(!view.running && t.codex_history_only());
            assert_eq!((t.status.as_str(), t.generation), ("stopped", 7));
            assert_eq!(t.session_id.as_ref().unwrap(), &format!("saved-{n}"));
            let m = t.cloud_monitor.as_ref().unwrap();
            assert!(m.passive && m.disconnected);
            assert_eq!(m.state, ["completed", "failed", "unknown"][n]);
            assert_eq!(m.last_activity, (n != 2).then_some(at));
            assert_eq!(m.last_check, (n == 1).then_some(at+9));
            assert_eq!(m.progress_age_minutes(at + 65 * 60_000), (n != 2).then_some(65));
            let row = rows["workers"].as_array().unwrap().iter().find(|r| r["id"] == id.as_str()).unwrap();
            assert_eq!(row["history_only"], true);
            assert_eq!(row["connectivity"], "unknown");
            assert_eq!(row["passive_reconciliation"], "unsupported");
            assert_eq!(row["inactivity_age_minutes"], 65);
            assert_eq!(row["status"], "unknown");
            assert_eq!(row["last_recorded_turn"], m.state);
            assert_eq!(row["cloud_task"], format!("saved-{n}"));
            resume(st.clone(), sink.clone(), id, None).await.unwrap();
            assert!(st.store.require_cloud_session(t).is_err());
            assert!(st.store.enqueue_codex_followup(t, "Council", "blocked").is_err());
            assert!(send(st.clone(), sink.clone(), id, "blocked", "Council").await.is_err());
            assert!(resume(st.clone(), sink.clone(), id, Some("blocked".into())).await.is_err());
        }
        assert_eq!(st.store.change_count(), before);
        assert!(st.workers.lock().await.is_empty());
        assert!(st.pending_notes.lock().unwrap().is_empty());
        assert!(st.store.conn().query_row("SELECT NOT EXISTS(SELECT 1 FROM orchestration_tasks)
            AND NOT EXISTS(SELECT 1 FROM orchestration_runs)", [], |r| r.get::<_,bool>(0)).unwrap());
        let original: String = st.store.conn().query_row("SELECT cloud_monitor FROM threads WHERE id=?",
            [&ids[1]], |r| r.get(0)).unwrap();
        assert_eq!(original, saved);
        let id = &ids[2];
        assert!(recover_cloud(&st, &sink, id, 6, "uncertain", "cloud_uncertain").await.is_err());
        if pass == 0 {
            st.store.conn().execute("UPDATE threads SET cloud_env='changed' WHERE id=?", [id]).unwrap();
            assert!(recover_cloud(&st, &sink, id, 7, "uncertain", "cloud_uncertain").await.is_err());
            st.store.conn().execute("UPDATE threads SET cloud_env=NULL WHERE id=?", [id]).unwrap();
            recover_cloud(&st, &sink, id, 7, "uncertain", "cloud_uncertain").await.unwrap();
        }
        assert!(recover_cloud(&st, &sink, id, 7, "uncertain", "cloud_uncertain").await.is_err());
        assert!(recover_cloud(&st, &sink, id, 7, "held", "cloud_pending").await.is_err());
        assert!(st.store.cloud_transition(id, 7, "held", "cloud_pending", "cloud_queued").is_err());
        assert_eq!(st.store.item("uncertain").unwrap().status.as_deref(), Some("cloud_acknowledged"));
        assert_eq!(st.store.item("held").unwrap().status.as_deref(), Some("cloud_pending"));
        if pass == 1 {
            // A different receipt invalidates both the outcome and the age,
            // even when a retained assistant message is available.
            st.store.add_events("thread", &ids[0], &[
                json!({"type":"thread.started","thread_id":"other"}).to_string(),
                json!({"type":"turn.completed"}).to_string(),
            ]).unwrap();
            let view = thread_view(&st, &ids[0], None, None, None).await.unwrap();
            assert!(view.thread.cloud_monitor.is_none());
            assert!(view.items.iter().any(|i| i.text == "Saved answer"));
            assert!(resume(st.clone(), sink.clone(), &ids[0], None).await.is_err());
        }
        assert!(!cloud::launcher_dir(&st, &p.id, "org/demo", "main").exists());
    }
    for path in ["calls", "probes", "launches", "writes"] {
        assert!(!dir.path().join(path).exists());
    }
}

#[tokio::test]
async fn codex_recovery_two_reopens_keep_seven_silent_workers_and_one_recent_item() {
    use crate::mcp::{tools, Grant, Owner};
    use crate::store::now_ms;
    use rusqlite::params;
    let (dir, initial, _, project) = web_fixture();
    let account = initial.store.accounts().unwrap().into_iter().find(|a| a.kind == BackendKind::Codex).unwrap();
    let grant = Grant { owner: Owner::Coordinator, project_id: project.id.clone(), thread_id: "fixture".into() };
    let coordinator = initial.store.create_thread_kind(&project.id, "Coordinator", "Observe", "codex",
        &account.id, None, "read_only", "user", "coordinator").unwrap();
    initial.store.set_thread_status(&coordinator.id, "stopped", None).unwrap();
    let mut settings = initial.settings();
    settings.codex_path = dir.path().join("fake").display().to_string();
    settings.resume_after_restart = true;
    let now = now_ms();
    let start = now - 65 * 60_000;
    let mut ids = vec![];
    for n in 0..8 {
        let t = initial.store.insert_thread(&project.id, "Fixture", "Observe", "codex", &account.id,
            None, "edit_in_worktree", "user", "worker", true).unwrap();
        initial.store.reserve_branch(&t.id, &project, &format!("codex/task-{n}"), "main").unwrap();
        // Worker 7 predates cloud_monitor. Its local busy label and recent
        // updated_at are neither provider evidence nor a new observation window.
        let at = if n == 0 { now } else { start };
        let saved = json!({"state":"live","stream_generation":7,"last_event":at,
            "last_activity":at,"since":now,"last_check":now,"last_busy":now}).to_string();
        initial.store.conn().execute(
            "UPDATE threads SET status='working',cloud_phase='sent',generation=7,session_id=?2,
             started_at=?3,updated_at=?4,cloud_monitor=?5,last_activity='busy for 0 min' WHERE id=?1",
            params![t.id, format!("saved-{n}"), start, now, (n != 7).then_some(saved)],
        ).unwrap();
        ids.push(t.id);
    }
    let old = initial.store.thread(&ids[1]).unwrap();
    let row = initial.store.enqueue_codex_followup(&old, "User", "in flight").unwrap();
    initial.store.cloud_transition(&old.id, 7, &row.id, "cloud_queued", "cloud_sending").unwrap();
    let mut db = dir.path().join("before.sqlite");
    initial.store.snapshot_to(&db).unwrap();
    drop(initial);
    for generation in [8, 9] {
        let st = Arc::new(AppState::new(Paths::under(dir.path()), Store::open(&db).unwrap(), settings.clone()));
        *st.interrupted.lock().unwrap() = st.store.mark_threads_interrupted().unwrap();
        for id in &ids {
            let stopped = st.store.thread(id).unwrap();
            assert_eq!(stopped.status, "stopped");
            assert_eq!(stopped.cloud_status.unwrap().connectivity, "unknown");
            assert!(stopped.last_activity.is_none());
        }
        resume_interrupted(&st).await;
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if ids.iter().enumerate().all(|(n, id)| {
                    let t = st.store.thread(id).unwrap();
                    t.status == "working" && (n == 0 || st.store.items(id, None).unwrap().iter()
                        .any(|i| i.data.as_ref().is_some_and(|v| v["quiet_minutes"] == 65)))
                }) { break; }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }).await.unwrap();
        let rows = workers(&st).await.unwrap();
        let list: serde_json::Value = serde_json::from_str(&tools::call(&st, &grant, "list_workers", &json!({})).await.unwrap()).unwrap();
        for (n, id) in ids.iter().enumerate() {
            let view = thread_view(&st, id, Some(1), None, None).await.unwrap();
            let worker = rows.iter().find(|r| &r.thread.id == id).unwrap();
            assert!(view.running && worker.running);
            assert_eq!(view.thread.cloud_status, worker.thread.cloud_status);
            assert_eq!(view.thread.generation, generation);
            let m = view.thread.cloud_monitor.unwrap();
            assert!(m.passive && m.disconnected && m.stream_generation.is_none());
            assert_eq!(m.since, if n == 0 { now } else { start });
            let detail: serde_json::Value = serde_json::from_str(&tools::call(&st, &grant, "read_worker", &json!({"id":id})).await.unwrap()).unwrap();
            let summary = list["workers"].as_array().unwrap().iter().find(|v| v["id"] == id.as_str()).unwrap();
            for result in [summary, &detail] {
                assert_eq!(result["local_status"], "working");
                assert_eq!(result["recovery"], "pending");
                assert_eq!(result["recovery_deadline_ms"], json!(m.deadline()));
                assert_eq!(result["connectivity"], "unknown");
                assert_eq!(result["status"], if n == 0 { "unknown" } else { "stale" });
                assert_eq!(result["inactivity_age_minutes"], if n == 0 { 0 } else { 65 });
                assert_eq!(result["provider_progress_age_minutes"], json!(m.progress_age_minutes(now)));
                assert!(!result.to_string().contains("busy for 0 min"));
            }
            let warnings = st.store.items(id, None).unwrap().into_iter()
                .filter(|i| i.data.as_ref().is_some_and(|v| v["quiet_minutes"] == 65)).count();
            assert_eq!(warnings, usize::from(n != 0));
        }
        assert_eq!(st.store.item(&row.id).unwrap().status.as_deref(), Some("cloud_uncertain"));
        assert!(st.store.save_cloud_monitor(&old.id, generation - 1, &Default::default()).is_err());
        assert!(st.store.pin_codex_receipt(&old.id, generation, "wrong", None, "conflict").is_err());
        assert!(st.store.save_codex_observation(&old.id, generation, &account.id, Some("other"), None, &Default::default()).is_err());
        assert!(st.store.save_codex_observation(&old.id, generation, &account.id, Some("saved-1"), Some("other"), &Default::default()).is_err());
        assert!(st.store.require_cloud_session(&st.store.thread(&old.id).unwrap()).is_ok());
        assert!(st.pending_notes.lock().unwrap().is_empty(), "recovery must not prompt the coordinator");
        // Snapshot before graceful teardown to model a second process loss.
        if generation == 8 {
            db = dir.path().join("after.sqlite");
            st.store.snapshot_to(&db).unwrap();
        }
        for id in &ids { stop_and_wait(&st, id).await; }
    }
    for file in ["probes", "calls", "launches", "writes"] {
        assert!(!dir.path().join(file).exists(), "unexpected {file}");
    }
}

/// The CLI reports a finished turn, then keeps stdout open. The result must
/// be recorded anyway, and neither Stop nor the recovery cutoff may undo it.
#[tokio::test]
async fn codex_recovery_completion_is_recorded_once_while_stdout_hangs() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    for (restored, stop_early, prompt) in [
        (false, false, "t263-hold"), (true, false, "t263-hold"), (true, true, "t263-hold"),
        (true, false, "t323-held-done"),
    ] {
        let case = format!("{prompt} restored={restored} stop_early={stop_early}");
        let (dir, st, _, t) = delivered_cloud_fixture(BackendKind::Codex).await;
        fake_launcher(dir.path());
        let account = st.store.account(t.account_id.as_deref().unwrap()).unwrap();
        let seat = st.store.create_thread_kind(&t.project_id, "Seat", "Observe", "codex",
            &account.id, None, "read_only", "user", "coordinator").unwrap();
        st.store.set_thread_status(&seat.id, "stopped", None).unwrap();
        st.store.conn().execute("UPDATE projects SET coordinator_account_id=? WHERE id=?",
            [&account.id, &t.project_id]).unwrap();
        crate::optimization::notices::configure(&st.store, true).unwrap();

        // A restored monitor publishes as soon as it has seen the completion.
        // That is inside the window between the result and its commit.
        let state = st.clone();
        let id = t.id.clone();
        let windows = Arc::new(AtomicUsize::new(0));
        let seen = windows.clone();
        let sink: Sink = Arc::new(move |_, event| {
            if !restored || event["kind"] != "cloud_monitor" || !event["monitor"]["recovery"].is_null()
                || event["monitor"]["receipt_turn"].is_null() { return; }
            seen.fetch_add(1, Ordering::SeqCst);
            let mut pin = state.store.thread(&id).unwrap();
            assert_eq!(pin.status, "working");
            // The cutoff's owner still holds its original, armed pin.
            let now = crate::store::now_ms() + 60_000;
            let mut monitor = json!(pin.cloud_monitor);
            monitor["recovery"] = json!({"deadline_ms":now,"timed_out":false,"manual":false,
                "generation":pin.generation,"session":pin.session_id,"account":pin.account_id,"env":null});
            pin.cloud_monitor = Some(serde_json::from_value(monitor).unwrap());
            assert!(state.store.expire_codex_recovery(&pin, now).unwrap().is_none());
            if stop_early {
                state.workers.try_lock().unwrap()[&id].send_for_generation(pin.generation, Cmd::Stop).unwrap();
            }
        });
        let launch = worker::CloudLaunch {
            program: fake("fake_codex_cloud.sh").into(), account,
            cwd: dir.path().to_owned(), env: None, model: None,
        };
        if restored {
            st.store.set_thread_status(&t.id, "working", None).unwrap();
            assert_eq!(st.store.mark_threads_interrupted().unwrap().len(), 1);
            let target = st.store.thread(&t.id).unwrap();
            let (report, _results) = tokio::sync::mpsc::unbounded_channel();
            worker::spawn_bound_cloud(st.clone(), sink.clone(), &target, launch, None,
                worker::CloudStart::Recovery(report)).await.unwrap();
            assert!(st.store.thread(&t.id).unwrap().codex_recovery_held());
            send(st.clone(), sink.clone(), &t.id, prompt, "Council").await.unwrap();
        } else {
            worker::spawn_cloud(st.clone(), sink, t.id.clone(), t.generation,
                launch, Some(prompt.into()), false).await.unwrap();
        }
        // The fake holds stdout far longer than this wait allows.
        wait_for_delivery(&st, &t.id, prompt, "cloud_sent").await;
        if stop_early {
            wait_for_stop(&st, &t.id).await;
        } else {
            assert_eq!(st.store.thread(&t.id).unwrap().status, "idle", "{case}");
            stop_and_wait(&st, &t.id).await;
        }

        let current = st.store.thread(&t.id).unwrap();
        assert_eq!((current.status.as_str(), &current.session_id), ("stopped", &t.session_id), "{case}");
        assert!(!current.codex_recovery_held(), "{case}");
        assert_eq!(current.cloud_monitor.unwrap().state, "completed", "{case}");
        assert_eq!(windows.load(Ordering::SeqCst), usize::from(restored), "{case}");
        let journal: Vec<String> = st.store.conn().prepare(
            "SELECT status FROM optimization_notice WHERE worker=?").unwrap()
            .query_map([&t.id], |r| r.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap();
        assert_eq!(journal, ["idle"], "{case}");
        let rows: Vec<_> = st.store.items(&t.id, None).unwrap().into_iter()
            .filter(|i| i.kind == "user").map(|i| i.status.unwrap()).collect();
        assert_eq!(rows, ["cloud_sent"], "{case}");
        assert_eq!(fs::read_to_string(dir.path().join("calls")).unwrap().lines().count(), 1, "{case}");
    }
}

#[tokio::test]
async fn codex_cloud_failure_is_safe_terminal_and_journaled_once() {
    for restored in [false, true] {
        check_cloud_failure("t242-failure", restored, json!({"category":"auth_failure","retryable":true}),
            "Codex authentication failed. Check the account's sign-in status.").await;
    }
}

#[tokio::test]
async fn codex_cloud_failure_survives_an_earlier_error_or_warning() {
    for (prompt, restored) in [
        ("t273-error-failed", false), ("t273-warning-failed", false),
        ("t273-error-failed", true), ("t273-warning-failed", true), ("t323-tool-failed", true),
    ] {
        check_cloud_failure(prompt, restored, json!({"category":"usage_limit","retryable":null}),
            "Codex reached a usage limit. Check the account's limits and reset time.").await;
    }
}

/// With `restored`, the prompt is the first of two FIFO rows on a monitor
/// that still has its recovery deadline armed.
async fn check_cloud_failure(prompt: &str, restored: bool, data: serde_json::Value, text: &str) {
    let (dir, st, _, t) = delivered_cloud_fixture(BackendKind::Codex).await;
    fake_launcher(dir.path());
    let account = st.store.account(t.account_id.as_deref().unwrap()).unwrap();
    let mut project = project_input(&st.store.project(&t.project_id).unwrap());
    project.coordinator_backend = Some("codex".into());
    project.coordinator_account_id = Some(account.id.clone());
    st.store.update_project(&t.project_id, &project).unwrap();
    let seat = st.store.create_thread_kind(&t.project_id, "Seat", "Observe", "codex",
        &account.id, None, "read_only", "user", "coordinator").unwrap();
    st.store.set_thread_status(&seat.id, "stopped", None).unwrap();
    crate::optimization::notices::configure(&st.store, true).unwrap();
    let at = crate::store::now_ms() - 65 * 60_000;
    st.store.save_cloud_monitor(&t.id, t.generation, &crate::store::CloudMonitor {
        last_activity: Some(at), warned: true, ..Default::default()
    }).unwrap();

    let events: Events = Default::default();
    let captured = events.clone();
    let sink: Sink = Arc::new(move |name, event| captured.lock().unwrap().push((name.into(), event)));
    let launch = worker::CloudLaunch {
        program: fake("fake_codex_cloud.sh").into(), account,
        cwd: dir.path().to_owned(), env: None, model: None,
    };
    if restored {
        st.store.set_thread_status(&t.id, "working", None).unwrap();
        st.store.mark_threads_interrupted().unwrap();
        let target = st.store.thread(&t.id).unwrap();
        let (report, _results) = tokio::sync::mpsc::unbounded_channel();
        worker::spawn_bound_cloud(st.clone(), sink.clone(), &target, launch, None,
            worker::CloudStart::Recovery(report)).await.unwrap();
        let pin = st.store.thread(&t.id).unwrap();
        assert!(pin.codex_recovery_held());
        st.store.enqueue_codex_followup(&pin, "Council", prompt).unwrap();
        send(st.clone(), sink, &t.id, "later", "Council").await.unwrap();
    } else {
        worker::spawn_cloud(st.clone(), sink, t.id.clone(), t.generation,
            launch, Some(prompt.into()), false).await.unwrap();
    }
    wait_for_delivery(&st, &t.id, prompt, "cloud_failed").await;
    wait_status(&st, &t.id, &["failed"]).await;
    stop_and_wait(&st, &t.id).await;

    let current = st.store.thread(&t.id).unwrap();
    let items = st.store.items(&t.id, None).unwrap();
    let errors: Vec<_> = items.iter().filter(|i| i.kind == "error").collect();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].data, Some(data));
    assert_eq!(errors[0].text, text);
    assert!(!items.iter().any(|i| i.kind == "assistant" || i.text.starts_with("No live cloud stream")));
    assert_eq!(current.error.as_deref(), Some(errors[0].text.as_str()));
    assert!(!current.codex_recovery_held(), "{prompt}");
    let rows: Vec<_> = items.iter().filter(|i| i.kind == "user").map(|i| i.status.as_deref().unwrap()).collect();
    assert_eq!(rows, if restored { vec!["cloud_failed", "cloud_pending"] } else { vec!["cloud_failed"] }, "{prompt}");
    assert_eq!(current.cloud_monitor.as_ref().unwrap().last_activity, Some(at));
    assert_eq!(current.cloud_status.as_ref().unwrap().busy_age_minutes, None);
    assert!(!json!([current, items]).to_string().contains("fixture-secret"));
    assert_eq!(st.store.event_count(&t.id), 0);
    let events = events.lock().unwrap();
    assert!(!serde_json::to_string(&*events).unwrap().contains("fixture-secret"));
    let failures: Vec<_> = events.iter().map(|(_, e)| e)
        .filter(|e| e["kind"] == "status" && e["status"] == "failed").collect();
    assert_eq!(failures.len(), 1);
    let turn = failures[0]["turn_id"].as_str().unwrap();
    let journal: Vec<String> = st.store.conn().prepare(
        "SELECT turn FROM optimization_notice WHERE worker=?1 AND status='failed'"
    ).unwrap().query_map([&t.id], |r| r.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap();
    assert_eq!(journal, [turn]);
    assert_eq!(fs::read_to_string(dir.path().join("calls")).unwrap().lines().count(), 1);
}

#[tokio::test]
async fn codex_recovery_ambiguous_responses_never_dispatch_twice() {
    for (prompt, expected) in [
        ("t228-unbound", "cloud_uncertain"),
        ("t228-outage", "cloud_uncertain"),
        ("t228-unreadable", "cloud_uncertain"),
        ("t228-late", "cloud_sent"),
        ("t228-duplicate", "cloud_failed"),
        ("t228-conflict", "cloud_uncertain"),
        ("t263-late-conflict", "cloud_uncertain"),
        ("t242-ambiguous", "cloud_uncertain"),
        ("t273-error-busy", "cloud_uncertain"),
        ("t273-warning-busy", "cloud_uncertain"),
        ("t273-busy-failed", "cloud_uncertain"),
        ("t273-error-transport", "cloud_uncertain"),
        ("t273-warning-transport", "cloud_uncertain"),
        ("t273-error-only", "cloud_uncertain"),
        ("t273-unbound-failed", "cloud_uncertain"),
        ("t273-unreadable-failed", "cloud_uncertain"),
    ] {
        let (dir, st, sink, t) = delivered_cloud_fixture(BackendKind::Codex).await;
        fake_launcher(dir.path());
        let launch = worker::CloudLaunch {
            program: fake("fake_codex_cloud.sh").into(),
            account: st.store.account(t.account_id.as_deref().unwrap()).unwrap(),
            cwd: dir.path().to_owned(), env: None, model: None,
        };
        worker::spawn_cloud(st.clone(), sink.clone(), t.id.clone(), t.generation,
            launch, Some(prompt.into()), false).await.unwrap();
        wait_for_delivery(&st, &t.id, prompt, expected).await;
        if expected == "cloud_uncertain" && !prompt.ends_with("-conflict") {
            tokio::time::timeout(Duration::from_secs(3), async {
                while !st.store.items(&t.id, None).unwrap().iter().any(|i| i.text.starts_with("No live cloud stream")) {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            }).await.unwrap();
        }
        let current = st.store.thread(&t.id).unwrap();
        let status = current.cloud_status.as_ref().unwrap();
        assert_eq!(status.connectivity, "unknown");
        assert_eq!(status.provider_progress_age_minutes, (prompt == "t228-late").then_some(0));
        assert_eq!(status.busy_age_minutes, None);
        assert_eq!(current.session_id, t.session_id);
        if prompt.ends_with("-conflict") {
            assert!(st.store.require_cloud_session(&current).is_err());
        }
        let items = st.store.items(&t.id, None).unwrap();
        if prompt == "t242-ambiguous" || prompt.starts_with("t273-") {
            assert!(!items.iter().any(|i| i.kind == "error"));
            assert!(!json!([current, items]).to_string().contains("fixture-secret"));
        }
        let answers: Vec<_> = items.iter().filter(|i| i.kind == "assistant").map(|i| i.text.as_str()).collect();
        if prompt == "t228-late" {
            assert_eq!(answers, ["Late answer"]);
            let monitor = current.cloud_monitor.unwrap();
            assert_eq!(monitor.state, "completed");
            assert!(monitor.transport_error.is_some());
        } else {
            assert!(answers.is_empty());
        }
        assert_eq!(items.iter().filter(|i| i.kind == "user").count(), 1);
        stop_and_wait(&st, &t.id).await;
        let calls = fs::read_to_string(dir.path().join("calls")).unwrap();
        assert_eq!(calls.lines().count(), 1);
        assert!(calls.starts_with("exec resume --cloud --json cloud-thread-1 "));
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn codex_cloud_stop_and_errors_end_a_stubborn_process_group() {
    for (prompt, expected) in [
        ("t273-stop", "cloud_uncertain"), ("t273-cleanup", "cloud_uncertain"),
        // The launcher exits after its result, but a descendant does not.
        ("t323-held-done", "cloud_sent"), ("stopped-at-done", "cloud_sent"),
    ] {
        let (dir, st, sink, t) = delivered_cloud_fixture(BackendKind::Codex).await;
        fake_launcher(dir.path());
        let launch = worker::CloudLaunch {
            program: fake("fake_codex_cloud.sh").into(),
            account: st.store.account(t.account_id.as_deref().unwrap()).unwrap(),
            cwd: dir.path().to_owned(), env: None, model: None,
        };
        worker::spawn_cloud(st.clone(), sink, t.id.clone(), t.generation,
            launch, Some(prompt.into()), false).await.unwrap();
        let pid = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(pid) = fs::read_to_string(dir.path().join("descendant")).ok()
                    .and_then(|s| s.trim().parse::<u32>().ok()) { break pid; }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }).await.unwrap();
        if matches!(prompt, "t273-stop" | "stopped-at-done") { stop_and_wait(&st, &t.id).await; }
        wait_for_delivery(&st, &t.id, prompt, expected).await;
        if expected == "cloud_sent" { stop_and_wait(&st, &t.id).await; }
        tokio::time::timeout(Duration::from_secs(3), async {
            // A killed orphan can stay a zombie until its new parent reaps it.
            while fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|s|
                !s.rsplit(") ").next().unwrap_or_default().starts_with(['Z', 'X']))
                || is_running(&st, &t.id).await
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }).await.expect("the cloud launcher left a process or its seat behind");
        assert_eq!(fs::read_to_string(dir.path().join("calls")).unwrap().lines().count(), 1);
        if expected == "cloud_sent" {
            // Stopped or not, its result was in, and the page counts it.
            let end: Option<String> = st.store.conn().query_row("SELECT end FROM codex_turns", [], |r| r.get(0)).unwrap();
            assert_eq!(end.as_deref(), Some("completed"));
        }
    }
}

/// The result and Stop are both waiting when Council next looks, which is up to chance in real use.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn codex_cloud_stop_reads_a_waiting_result_first() {
    for (prompt, delivery, end) in [
        ("stopped-with-result", "cloud_sent", "completed"),
        // A second task ID in what is waiting still rules the result out.
        ("stopped-with-conflict", "cloud_uncertain", "failed"),
        // Also when Council had read the result, and was about to record it.
        ("stopped-after-result", "cloud_uncertain", "failed"),
        // The launcher exits by itself as it is stopped, and leaves a process behind.
        ("stopped-as-it-exits", "cloud_sent", "completed"),
        // Endless output holds no result, and doesn't hold off Stop.
        ("stopped-while-writing", "cloud_uncertain", "stopped"),
    ] {
        let mut tries = 0;
        loop {
            let (dir, st, sink, t) = delivered_cloud_fixture(BackendKind::Codex).await;
            fake_launcher(dir.path());
            let launch = worker::CloudLaunch {
                program: fake("fake_codex_cloud.sh").into(),
                account: st.store.account(t.account_id.as_deref().unwrap()).unwrap(),
                cwd: dir.path().to_owned(), env: None, model: None,
            };
            worker::spawn_cloud(st.clone(), sink, t.id.clone(), t.generation,
                launch, Some(prompt.into()), false).await.unwrap();
            let mut before = std::time::Instant::now();
            tokio::time::timeout(Duration::from_secs(5), async {
                while !dir.path().join("started").exists() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                    if !dir.path().join("started").exists() { before = std::time::Instant::now(); }
                }
            }).await.unwrap();
            // Time to read the result. When it isn't enough, the case is the one before it.
            if prompt == "stopped-after-result" { tokio::time::sleep(Duration::from_millis(30)).await; }
            {
                // This test has one thread. Until the next await, the worker's loop can't run.
                let workers = st.workers.lock().await;
                fs::write(dir.path().join("go"), "").unwrap();
                let waited = std::time::Instant::now();
                while !dir.path().join("written").exists() {
                    assert!(waited.elapsed() < Duration::from_secs(5), "{prompt}: nothing was written");
                    std::thread::sleep(Duration::from_millis(5));
                }
                if prompt == "stopped-after-result" && before.elapsed() > Duration::from_millis(150) {
                    // A slow computer: Council can be due to record the result by now. Try again.
                    drop(workers);
                    stop_and_wait(&st, &t.id).await;
                    tries += 1;
                    assert!(tries < 50, "{prompt}: the result was always due first");
                    continue;
                }
                workers[&t.id].send(worker::Cmd::Stop).unwrap();
            }
            tokio::time::timeout(Duration::from_secs(4), async {
                while is_running(&st, &t.id).await { tokio::time::sleep(Duration::from_millis(10)).await; }
            }).await.unwrap_or_else(|_| panic!("{prompt}: Stop was held off"));
            wait_for_delivery(&st, &t.id, prompt, delivery).await;
            let ended: Option<String> = st.store.conn().query_row("SELECT end FROM codex_turns", [], |r| r.get(0)).unwrap();
            assert_eq!(ended.as_deref(), Some(end), "{prompt}");
            assert_eq!(fs::read_to_string(dir.path().join("calls")).unwrap().lines().count(), 1);
            if let Ok(pid) = fs::read_to_string(dir.path().join("descendant")) {
                tokio::time::timeout(Duration::from_secs(3), async {
                    // A killed orphan can stay a zombie until its new parent reaps it.
                    while fs::read_to_string(format!("/proc/{}/stat", pid.trim())).is_ok_and(|s|
                        !s.rsplit(") ").next().unwrap_or_default().starts_with(['Z', 'X']))
                    {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                }).await.unwrap_or_else(|_| panic!("{prompt}: a process was left behind"));
            }
            break;
        }
    }
}

#[tokio::test]
async fn codex_recovery_conflicting_archive_blocks_saved_monitor_and_claim() {
    let (_dir, st, _, t) = delivered_cloud_fixture(BackendKind::Codex).await;
    let account = t.account_id.as_deref().unwrap();
    let now = crate::store::now_ms();
    let m = crate::store::CloudMonitor {
        state: "live".into(), stream_generation: Some(t.generation),
        last_activity: Some(now), last_event: Some(now), ..Default::default()
    };
    st.store.save_cloud_monitor(&t.id, t.generation, &m).unwrap();
    st.store.add_events("thread", &t.id, &[
        json!({"type":"thread.started","thread_id":"other"}).to_string(),
        json!({"type":"thread.started","thread_id":"cloud-thread-1"}).to_string(),
    ]).unwrap();
    let snapshot = st.store.thread(&t.id).unwrap();
    assert!(snapshot.cloud_monitor.is_none());
    assert_eq!(snapshot.cloud_status.unwrap().connectivity, "unknown");
    assert!(st.store.begin_codex_run(&t.id, account, t.generation, false).is_err());
    assert_eq!(st.store.thread(&t.id).unwrap().generation, t.generation);
}

#[tokio::test]
async fn concurrent_followup_claims_and_generation_handoff() {
    let (dir, st, _, t) = delivered_cloud_fixture(BackendKind::Codex).await;
    let path = dir.path().join("fifo.sqlite");
    st.store.snapshot_to(&path).unwrap();
    let a = Store::open(&path).unwrap();
    let b = Store::open(&path).unwrap();
    let first = a.enqueue_codex_followup(&t, "User", "first").unwrap();
    let second = b.enqueue_codex_followup(&t, "User", "second").unwrap();
    let gate = std::sync::Barrier::new(2);
    let claim = |store: &Store| {
        gate.wait();
        store.cloud_transition(&t.id, t.generation, &first.id, "cloud_queued", "cloud_sending")
    };
    std::thread::scope(|scope| {
        let peer = scope.spawn(|| claim(&a));
        let local = claim(&b);
        assert_ne!(peer.join().unwrap().is_ok(), local.is_ok());
    });
    assert_eq!(b.item(&first.id).unwrap().status.as_deref(), Some("cloud_sending"));
    let account = t.account_id.as_deref().unwrap();
    let next = b.begin_codex_run(&t.id, account, t.generation, false).unwrap();
    assert!(a.begin_codex_run(&t.id, account, t.generation, false).is_err());
    assert!(a.enqueue_codex_followup(&t, "User", "stale").is_err());
    assert!(a.save_cloud_monitor(&t.id, t.generation, &Default::default()).is_err());
    assert!(a.cloud_transition(&t.id, t.generation, &first.id, "cloud_uncertain", "cloud_acknowledged").is_err());
    assert_eq!(a.item(&first.id).unwrap().status.as_deref(), Some("cloud_uncertain"));
    assert_eq!(a.item(&second.id).unwrap().status.as_deref(), Some("cloud_pending"));
    assert!(a.cloud_transition(&t.id, next.generation, &second.id, "cloud_pending", "cloud_queued").is_err());
    a.cloud_transition(&t.id, next.generation, &first.id, "cloud_uncertain", "cloud_acknowledged").unwrap();
    assert_eq!(b.cloud_head(&t.id).unwrap().unwrap().id, second.id);
    // Even with a matching local generation a changed target cannot receive the row.
    b.conn().execute("UPDATE threads SET cloud_env='other' WHERE id=?", [&t.id]).unwrap();
    assert!(a.cloud_transition(&t.id, next.generation, &second.id, "cloud_pending", "cloud_queued").is_err());
    drop((a, b));
    for _ in 0..2 {
        let store = Store::open(&path).unwrap();
        assert_eq!(store.items(&t.id, None).unwrap().len(), 2);
        assert_eq!(store.item(&first.id).unwrap().status.as_deref(), Some("cloud_acknowledged"));
        assert_eq!(store.item(&second.id).unwrap().status.as_deref(), Some("cloud_pending"));
    }
}

#[tokio::test]
async fn stale_monitor_cannot_enqueue_or_acknowledge_current_generation() {
    let (_dir, st, sink, t) = delivered_cloud_fixture(BackendKind::Codex).await;
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    st.workers.lock().await.insert(t.id.clone(), worker::Registration::fixture(t.generation, tx));
    let first = st.store.enqueue_codex_followup(&t, "User", "first").unwrap();
    st.store.cloud_transition(&t.id, t.generation, &first.id, "cloud_queued", "cloud_sending").unwrap();
    let next = st.store.begin_codex_run(&t.id, t.account_id.as_deref().unwrap(), t.generation, false).unwrap();
    assert!(send(st.clone(), sink.clone(), &t.id, "stale", "Council").await.is_err());
    for generation in [t.generation, next.generation] {
        assert!(recover_cloud(&st, &sink, &t.id, generation, &first.id, "cloud_uncertain").await.is_err());
    }
    assert!(rx.try_recv().is_err());
    assert_eq!(st.store.items(&t.id, None).unwrap().len(), 1);
    assert_eq!(st.store.cloud_head(&t.id).unwrap().unwrap().status.as_deref(), Some("cloud_uncertain"));
}

#[tokio::test]
async fn passive_restore_preserves_evidence_and_rejects_ambiguous_generation() {
    let (dir, st, sink, t) = delivered_cloud_fixture(BackendKind::Codex).await;
    st.settings.write().unwrap().codex_path = dir.path().join("fake").display().to_string();
    let account = st.store.account(t.account_id.as_deref().unwrap()).unwrap();
    crate::orchestration::events::begin(&st.store, &t.id, Some(&t.project_id), &account,
        Some(t.generation), None, None).unwrap();
    crate::orchestration::events::observe(&st.store, &t.id, t.generation,
        &json!({"type":"thread.started","thread_id":"cloud-thread-1","model":"confirmed"})).unwrap();
    for generation in 1..=2 {
        resume(st.clone(), sink.clone(), &t.id, None).await.unwrap();
        wait_status(&st, &t.id, &["working"]).await;
        stop_and_wait(&st, &t.id).await;
        assert!(st.store.conn().query_row("SELECT generation=?1 AND json_extract(body,'$.generation')=?1
                AND json_extract(body,'$.confirmed_model')='confirmed' FROM orchestration_runs WHERE id=?2",
            rusqlite::params![generation, t.id], |r| r.get::<_, bool>(0)).unwrap());
    }
    st.store.conn().execute("UPDATE orchestration_runs SET generation=1 WHERE id=?", [&t.id]).unwrap();
    assert!(resume(st.clone(), sink.clone(), &t.id, None).await.is_err());
    assert_eq!(st.store.thread(&t.id).unwrap().generation, 2);
    assert!(!is_running(&st, &t.id).await);
    assert!(st.store.cloud_head(&t.id).unwrap().is_none());
    assert!(!dir.path().join("calls").exists() && !dir.path().join("launches").exists());
}

#[tokio::test]
async fn t197_inherited_cloud_model_requires_current_coverage_on_every_turn() {
    check_inherited_cloud_turns(&["revoked", "expired", "valid", "claim", "busy", "missing", "planner"]).await;
}

#[tokio::test]
async fn t197_retained_cloud_coverage_expires_before_busy_retry() {
    check_inherited_cloud_turns(&["busy_expiry"]).await;
}

async fn check_inherited_cloud_turns(cases: &[&'static str]) {
    use crate::orchestration::{events, ipc, subscription};
    for &case in cases {
        let (dir, mut st, sink, project) = web_fixture();
        let root = dir.path();
        Arc::get_mut(&mut st).unwrap().selftest = Some("offline-cloud-queue".into());
        st.settings.write().unwrap().codex_path = root.join("fake").display().to_string();
        let mut config = project_input(&project);
        config.worker_tools.codex_cloud_env = "frozen".into();
        let project = st.store.update_project(&project.id, &config).unwrap();
        git::git(&root.join("repo"), &["remote", "add", "origin", "https://github.com/org/demo.git"]).unwrap();
        fs::write(root.join("expected-model"), "inherited").unwrap();
        let mut req = new(&project, &st, BackendKind::Codex, "inherited route");
        req.cloud = true;
        let account = st.store.account(&req.account_id).unwrap();
        let model = |name: &str| json!({"model":name,"inputModalities":["text"],
            "supportedReasoningEfforts":[{"reasoningEffort":"high"}]});
        events::catalog(&st.store, &account.id, &json!({
            "data":[model("inherited"), model("alternative")],"nextCursor":null
        })).unwrap();
        let proof = |name: &str, action: &str| json!({
            "provider":"codex","account_id":account.id,"model":name,"transport":"cloud",
            "action":action,"current_generation":true,"subscription_only":true,
            "expires_at_ms":crate::store::now_ms()+60000
        });
        subscription::set(&st.store, &proof("inherited", "confirm")).unwrap();
        let policy = |value: serde_json::Value| ipc::set_state(&st, json!({
            "scope":"project","project_id":project.id,"provider":"codex","policy":value
        })).unwrap();
        policy(json!({"model":"inherited"}));
        let state = st.clone();
        let project_id = project.id.clone();
        let account_id = account.id.clone();
        let revoke = proof("inherited", "revoke");
        let barrier: Sink = Arc::new(move |_, event| {
            let status = event["item"]["status"].as_str();
            if case == "busy_expiry" && event["kind"] == "item_updated" && status == Some("cloud_retry") {
                // The worker emits this synchronously after the rejection and
                // before starting its retry timer. Expire the exact proof in
                // place so the test never races the clock or simulates revocation.
                let now = crate::store::now_ms();
                let changed = state.store.conn().execute(
                    "UPDATE orchestration_subscription SET expires=?1
                     WHERE account=?2 AND provider='codex' AND model='inherited'
                       AND transport='cloud' AND confirmed<=?1 AND expires>?1",
                    rusqlite::params![now, account_id],
                ).unwrap();
                assert_eq!(changed, 1);
            }
            if event["kind"] == "item_updated" && matches!((case, status),
                ("claim", Some("cloud_sending")) | ("busy", Some("cloud_retry")))
            {
                subscription::set(&state.store, &revoke).unwrap();
            }
            if case == "planner" && status == Some("cloud_sending") {
                ipc::set_state(&state, json!({"scope":"project","project_id":project_id,
                    "provider":"codex","policy":{"max_parallel":0}})).unwrap();
            }
        });
        let t = start_thread(st.clone(), barrier, req).await.unwrap();
        wait_status(&st, &t.id, &["idle"]).await;
        let current = st.store.thread(&t.id).unwrap();
        assert!(current.model.is_none());
        assert_eq!(current.session_id.as_deref(), Some("cloud-thread-1"));
        assert_eq!(events::cloud_request(&st.store, &current).unwrap().as_deref(), Some("inherited"));
        policy(json!({}));
        // An otherwise eligible alternative must never replace the session's model.
        subscription::set(&st.store, &proof("alternative", "confirm")).unwrap();
        match case {
            "revoked" => { subscription::set(&st.store, &proof("inherited", "revoke")).unwrap(); }
            "expired" => {
                st.store.conn().execute("UPDATE orchestration_subscription SET expires=1
                    WHERE model='inherited' AND transport='cloud'", []).unwrap();
            }
            "missing" => {
                st.store.conn().execute("DELETE FROM orchestration_runs WHERE id=?", [&t.id]).unwrap();
            }
            _ => {}
        }
        let route = crate::orchestration::launch(&st.store, &st.settings(), &account,
            Some(&project.id), Some(&t.id), None, None);
        let blocked = matches!(case, "revoked" | "expired" | "missing");
        if blocked {
            assert!(route.is_err());
        } else {
            assert_eq!(route.unwrap().model.as_deref(), Some("inherited"));
        }
        if case == "busy_expiry" {
            check_expired_busy_fifo(&st, &sink, &current, root).await;
            continue;
        }
        send(st.clone(), sink.clone(), &t.id, case, "Council").await.unwrap();
        if case == "valid" {
            wait_for_delivery(&st, &t.id, case, "cloud_sent").await;
            stop_and_wait(&st, &t.id).await;
        } else {
            wait_status(&st, &t.id, &["failed"]).await;
            let saved = st.store.thread(&t.id).unwrap();
            let expected = match case {
                "missing" => "Missing Codex cloud run evidence",
                "planner" => "Planner held worker",
                _ => "Routing blocked",
            };
            let error = saved.error.unwrap();
            assert!(error.contains(expected), "{case}: {error}");
            let held = st.store.cloud_head(&t.id).unwrap().unwrap();
            assert_eq!(held.text, case);
            let expected = if case == "busy" { "cloud_rejected" } else { "cloud_pending" };
            assert_eq!(held.status.as_deref(), Some(expected));
        }
        let calls = fs::read_to_string(root.join("calls")).unwrap_or_default();
        let expected = if matches!(case, "valid" | "busy") { case } else { "" };
        assert_eq!(calls.trim(), expected, "{case}");
        let probes = fs::read_to_string(root.join("probes")).unwrap();
        let expected = if blocked { 0 } else { 1 };
        assert_eq!(probes.matches("exec resume --help").count(), expected, "{case}");
        assert_eq!(fs::read_to_string(root.join("launches")).unwrap().lines().count(), 1);
    }
}

async fn check_expired_busy_fifo(st: &Arc<AppState>, sink: &Sink, t: &Thread, root: &Path) {
    // Hold the first fake resume until a second message is durably behind it.
    fs::write(root.join("pause"), "exec resume").unwrap();
    send(st.clone(), sink.clone(), &t.id, "busy", "Council").await.unwrap();
    wait_for_fake(root).await;
    send(st.clone(), sink.clone(), &t.id, "second", "Council").await.unwrap();
    let fifo = || st.store.items(&t.id, None).unwrap().into_iter()
        .filter(|i| i.kind == "user" && matches!(i.text.as_str(), "busy" | "second"))
        .collect::<Vec<_>>();
    let mut expected = fifo();
    assert_eq!(expected.len(), 2);
    assert_eq!((expected[0].text.as_str(), expected[0].status.as_deref()), ("busy", Some("cloud_sending")));
    assert_eq!((expected[1].text.as_str(), expected[1].status.as_deref()), ("second", Some("cloud_queued")));
    fs::write(root.join("release"), "").unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while is_running(st, &t.id).await {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }).await.expect("expired busy retry did not stop");
    let failed = st.store.thread(&t.id).unwrap();
    assert_eq!(failed.status, "failed");
    assert!(failed.error.unwrap().contains("Routing blocked"));
    assert!(failed.cloud_monitor.unwrap().last_busy.is_some());
    assert!(st.store.conn().query_row("SELECT expires<=?1 FROM orchestration_subscription
        WHERE account=?2 AND provider='codex' AND model='inherited' AND transport='cloud'",
        rusqlite::params![crate::store::now_ms(), t.account_id], |r| r.get::<_, bool>(0)).unwrap());
    expected[0].status = Some("cloud_rejected".into());
    expected[1].status = Some("cloud_pending".into());
    assert_eq!(fifo(), expected);

    // A passive restore must expose the original recoverable head without
    // draining it or letting the pending row overtake it.
    resume(st.clone(), sink.clone(), &t.id, None).await.unwrap();
    let restored = st.store.thread(&t.id).unwrap();
    assert_eq!(restored.generation, t.generation + 1);
    assert_eq!(restored.session_id, t.session_id);
    assert_eq!(st.store.cloud_head(&t.id).unwrap().unwrap().id, expected[0].id);
    assert!(recover_cloud(st, sink, &t.id, restored.generation, &expected[1].id, "cloud_pending").await.is_err());
    stop_and_wait(st, &t.id).await;
    assert_eq!(fifo(), expected);
    assert_eq!(fs::read_to_string(root.join("calls")).unwrap(), "busy\n");
    assert_eq!(fs::read_to_string(root.join("probes")).unwrap(), "exec --help\nexec resume --help\n");
    assert_eq!(fs::read_to_string(root.join("launches")).unwrap().lines().count(), 1);
}

async fn wait_for_delivery(st: &AppState, id: &str, text: &str, status: &str) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !st.store.items(id, None).unwrap().iter().any(|item|
            item.kind == "user" && item.text == text && item.status.as_deref() == Some(status))
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }).await.expect("cloud delivery did not reach expected state");
}

#[tokio::test]
async fn t197_passive_restore_and_ack_need_no_slot_or_prompt() {
    let (dir, st, sink, t) = delivered_cloud_fixture(BackendKind::Codex).await;
    let root = dir.path();
    st.settings.write().unwrap().codex_path = root.join("fake").display().to_string();
    let cwd = cloud::launcher_dir(&st, &t.project_id, "org/demo", "main");
    let cap = |limit: u64| crate::orchestration::ipc::set_state(&st, json!({
        "scope":"project","project_id":t.project_id,"provider":"codex","policy":{"max_parallel":limit}
    })).unwrap();
    cap(0);
    let first = st.store.enqueue_codex_followup(&t, "Council", "unknown").unwrap();
    st.store.cloud_transition(&t.id, t.generation, &first.id, "cloud_queued", "cloud_sending").unwrap();
    let next = st.store.enqueue_codex_followup(&t, "Council", "legacy").unwrap();
    st.store.set_thread_status(&t.id, "stopped", None).unwrap();
    resume(st.clone(), sink.clone(), &t.id, None).await.unwrap();
    wait_status(&st, &t.id, &["working"]).await;
    let current = st.store.thread(&t.id).unwrap();
    let g = current.generation;
    assert!(current.cloud_monitor.unwrap().passive);
    assert!(resume(st.clone(), sink.clone(), &t.id, None).await.is_err());
    assert!(recover_cloud(&st, &sink, &t.id, t.generation, &first.id, "cloud_uncertain").await.is_err());
    assert!(recover_cloud(&st, &sink, &t.id, g, &next.id, "cloud_pending").await.is_err());
    st.store.conn().execute("UPDATE threads SET cloud_env='changed' WHERE id=?", [&t.id]).unwrap();
    assert!(recover_cloud(&st, &sink, &t.id, g, &first.id, "cloud_uncertain").await.is_err());
    st.store.conn().execute("UPDATE threads SET cloud_env=NULL WHERE id=?", [&t.id]).unwrap();
    recover_cloud(&st, &sink, &t.id, g, &first.id, "cloud_uncertain").await.unwrap();
    assert!(recover_cloud(&st, &sink, &t.id, g, &first.id, "cloud_uncertain").await.is_err());
    assert_eq!(st.store.item(&first.id).unwrap().status.as_deref(), Some("cloud_acknowledged"));
    recover_cloud(&st, &sink, &t.id, g, &next.id, "cloud_pending").await.unwrap();
    wait_for_delivery(&st, &t.id, "legacy", "cloud_pending").await;
    assert!(!cwd.exists() && !root.join("probes").exists() && !root.join("calls").exists());
    assert!(st.store.conn().query_row("SELECT NOT EXISTS(SELECT 1 FROM orchestration_tasks WHERE id=?1)
        AND NOT EXISTS(SELECT 1 FROM orchestration_runs WHERE id=?1)", [&t.id], |r| r.get::<_, bool>(0)).unwrap());

    // A genuine pre-routing session may still use its provider default.
    // A peer can use the slot until the explicit legacy turn acquires it.
    cap(1);
    st.settings.write().unwrap().codex_model = "later-cli-default".into();
    let peer = st.store.create_thread(&t.project_id, "Peer", "task", "codex",
        t.account_id.as_deref().unwrap(), None, "read_only", "user").unwrap();
    st.store.set_thread_status(&peer.id, "stopped", None).unwrap();
    dispatch::require_ready(&st, &peer).unwrap();
    fake_launcher(&cwd);
    fs::write(root.join("pause"), "exec resume").unwrap();
    recover_cloud(&st, &sink, &t.id, g, &next.id, "cloud_pending").await.unwrap();
    wait_for_fake(root).await;
    assert!(dispatch::require_ready(&st, &peer).is_err());
    assert!(recover_cloud(&st, &sink, &t.id, g, &next.id, "cloud_pending").await.is_err());
    fs::write(root.join("release"), "").unwrap();
    wait_for_delivery(&st, &t.id, "legacy", "cloud_sent").await;
    stop_and_wait(&st, &t.id).await;
    resume(st.clone(), sink.clone(), &t.id, None).await.unwrap();
    wait_status(&st, &t.id, &["idle"]).await;
    let generation = st.store.thread(&t.id).unwrap().generation;
    assert!(recover_cloud(&st, &sink, &t.id, generation, &next.id, "cloud_pending").await.is_err());
    stop_and_wait(&st, &t.id).await;
    assert!(st.store.cloud_head(&t.id).unwrap().is_none());
    assert_eq!(fs::read_to_string(root.join("calls")).unwrap(), "legacy\n");
    assert_eq!(fs::read_to_string(root.join("probes")).unwrap(), "exec resume --help\n");
    assert!(!root.join("launches").exists());
}

#[tokio::test]
async fn t197_passive_restore_preserves_failed_legacy_retry_limit() {
    let (dir, st, sink, t) = delivered_cloud_fixture(BackendKind::Codex).await;
    st.settings.write().unwrap().codex_path = dir.path().join("fake").display().to_string();
    st.store.set_thread_status(&t.id, "failed", Some("prior failure")).unwrap();
    crate::orchestration::ipc::set_state(&st, json!({
        "scope":"project","project_id":t.project_id,"provider":"codex","policy":{"max_retries":0}
    })).unwrap();
    resume(st.clone(), sink.clone(), &t.id, None).await.unwrap();
    wait_status(&st, &t.id, &["working"]).await;
    send(st.clone(), sink.clone(), &t.id, "held", "Council").await.unwrap();
    wait_for_delivery(&st, &t.id, "held", "cloud_pending").await;
    stop_and_wait(&st, &t.id).await;
    let attempts: i64 = st.store.conn().query_row(
        "SELECT attempts FROM orchestration_tasks WHERE id=?", [&t.id], |r| r.get(0)
    ).unwrap();
    assert_eq!(attempts, 1);
    assert!(!dir.path().join("probes").exists() && !dir.path().join("calls").exists());
}

#[tokio::test]
async fn followup_rechecks_route_after_claim_and_respects_planner_hold() {
    let (dir, st, sink, t) = delivered_cloud_fixture(BackendKind::Codex).await;
    fake_launcher(dir.path());
    let launch = worker::CloudLaunch {
        program: dir.path().join("fake"),
        account: st.store.account(t.account_id.as_deref().unwrap()).unwrap(),
        cwd: dir.path().to_owned(),
        env: None,
        model: None,
    };
    // Change the route after help and the durable claim, immediately before spawn_checked.
    let state = st.clone();
    let project = t.project_id.clone();
    let barrier: Sink = Arc::new(move |_, event| {
        if event["kind"] == "item_updated" && event["item"]["status"] == "cloud_sending" {
            crate::orchestration::ipc::set_state(&state, json!({
                "scope":"project","project_id":project,"provider":"codex",
                "policy":{"pinned":true,"model":"unverified"}
            })).unwrap();
        }
    });
    worker::spawn_cloud(st.clone(), barrier, t.id.clone(), t.generation, launch, None, false).await.unwrap();
    wait_status(&st, &t.id, &["working"]).await;
    let cap = |limit| crate::orchestration::ipc::set_state(&st, json!({
        "scope":"project","project_id":t.project_id,"provider":"codex","policy":{"max_parallel":limit}
    })).unwrap();
    cap(0);
    send(st.clone(), sink.clone(), &t.id, "hold", "Council").await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while st.store.cloud_head(&t.id).unwrap().unwrap().status.as_deref() != Some("cloud_pending") {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }).await.unwrap();
    assert!(!dir.path().join("calls").exists());
    cap(1);
    let current = st.store.thread(&t.id).unwrap();
    let head = st.store.cloud_head(&t.id).unwrap().unwrap();
    recover_cloud(&st, &sink, &t.id, current.generation, &head.id, "cloud_pending").await.unwrap();
    wait_status(&st, &t.id, &["failed"]).await;
    let error = st.store.thread(&t.id).unwrap().error.unwrap();
    assert!(error.contains("Routing blocked"), "{error}");
    assert_eq!(st.store.item(&head.id).unwrap().status.as_deref(), Some("cloud_pending"));
    assert!(!dir.path().join("calls").exists() && !dir.path().join("launches").exists());
}

async fn wait_for_fake(root: &Path) {
    tokio::time::timeout(Duration::from_secs(8), async {
        while !root.join("waiting").exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("missing fake CLI barrier");
}

async fn wait_for_stop(st: &AppState, id: &str) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while is_running(st, id).await {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }).await.expect("cloud monitor did not stop");
    assert_eq!(st.store.thread(id).unwrap().status, "stopped");
}

#[tokio::test]
async fn stop_during_initial_help_never_rearms_creation() {
    let (dir, st, sink, project) = web_fixture();
    let root = dir.path();
    fake_launcher(root);
    fs::write(root.join("pause"), "exec --help").unwrap();
    let account = st.store.accounts().unwrap().into_iter().find(|a| a.kind == BackendKind::Codex).unwrap();
    let t = st.store.insert_thread(&project.id, "Worker", "task", "codex", &account.id,
        None, "edit_in_worktree", "user", "worker", true).unwrap();
    st.store.reserve_branch(&t.id, &project, "codex/work", "main").unwrap();
    st.store.set_thread_cloud(&t.id, Some("frozen"), "codex/work", "main").unwrap();
    st.store.set_thread_started(&t.id).unwrap();
    let launch = worker::CloudLaunch {
        program: root.join("fake"), account, cwd: root.to_owned(), env: Some("frozen".into()), model: None,
    };
    worker::spawn_cloud(st.clone(), sink, t.id.clone(), t.generation, launch,
        Some("Do the thing".into()), true).await.unwrap();
    wait_for_fake(root).await;
    stop(&st, &t.id).await.unwrap();
    fs::write(root.join("release"), "").unwrap();
    wait_for_stop(&st, &t.id).await;
    assert!(!root.join("launches").exists());
    assert!(st.store.thread(&t.id).unwrap().session_id.is_none());
    assert!(st.store.begin_cloud_dispatch(&t.id).is_err());
    assert!(st.store.claim_cloud_queue(&t.id).unwrap().is_none());
}

#[tokio::test]
async fn stop_before_and_after_cloud_prompt_spawn() {
    for phase in ["exec resume --help", "claim", "retry", "exec resume"] {
        let (dir, st, sink, t) = delivered_cloud_fixture(BackendKind::Codex).await;
        let root = dir.path();
        fake_launcher(root);
        fs::write(root.join("pause"), phase).unwrap();
        let launch = worker::CloudLaunch {
            program: root.join("fake"),
            account: st.store.account(t.account_id.as_deref().unwrap()).unwrap(),
            cwd: root.to_owned(), env: None, model: None,
        };
        let state = st.clone();
        let id = t.id.clone();
        let calls = root.join("calls");
        let barrier: Sink = Arc::new(move |_, event| {
            if event["kind"] == "item_updated" && event["item"]["status"] == "cloud_sending" {
                assert_ne!(phase, "exec resume --help", "claimed a stopped follow-up");
                if phase == "claim" || (phase == "retry" && calls.exists()) {
                    // Desktop and Remote use this generation-checked sender.
                    state.workers.try_lock().unwrap()[&id]
                        .send_for_generation(event["generation"].as_i64().unwrap(), Cmd::Stop).unwrap();
                }
            }
        });
        worker::spawn_cloud(st.clone(), barrier, t.id.clone(), t.generation, launch, None, false).await.unwrap();
        // Queue a second wake ahead of Stop. Neither prompt may be lost.
        let prompt = if phase == "retry" { "busy" } else { "head" };
        for text in [prompt, "tail"] {
            send(st.clone(), sink.clone(), &t.id, text, "Council").await.unwrap();
        }
        if phase.starts_with("exec") {
            wait_for_fake(root).await;
            stop(&st, &t.id).await.unwrap();
            if phase == "exec resume --help" {
                fs::write(root.join("release"), "").unwrap();
            }
        }
        wait_for_stop(&st, &t.id).await;
        let (expected_calls, head) = match phase {
            "exec resume" => ("head\n", "cloud_uncertain"),
            "retry" => ("busy\n", "cloud_rejected"),
            _ => ("", "cloud_pending"),
        };
        assert_eq!(fs::read_to_string(root.join("calls")).unwrap_or_default(), expected_calls);
        let db = root.join("stopped.sqlite");
        st.store.snapshot_to(&db).unwrap();
        for _ in 0..2 {
            let reopened = Store::open(&db).unwrap();
            reopened.mark_threads_interrupted().unwrap();
            let rows = reopened.items(&t.id, None).unwrap();
            let queue = rows.iter().filter(|i| i.kind == "user")
                .map(|i| (i.text.as_str(), i.status.as_deref())).collect::<Vec<_>>();
            assert_eq!(queue, [(prompt, Some(head)), ("tail", Some("cloud_pending"))], "{phase}");
        }
    }
}

async fn retarget_at(root: &Path, st: &AppState, project: &str, path_only: bool) {
    wait_for_fake(root).await;
    let mut input = project_input(&st.store.project(project).unwrap());
    if path_only {
        input.repo_path = Some(root.join("another").display().to_string());
    } else {
        input.github_repo = Some("org/other".into());
    }
    st.store.update_project(project, &input).unwrap();
}

#[tokio::test]
async fn running_codex_rechecks_queued_turn_busy_retry_and_passive_drop() {
    for mode in ["queued", "busy", "drop"] {
        let (d, st, sink, t) = delivered_cloud_fixture(BackendKind::Codex).await;
        let root = d.path();
        fs::write(root.join("pause"), "exec resume").unwrap();
        fake_launcher(root);
        let launch = worker::CloudLaunch {
            program: root.join("fake"),
            account: st.store.account(t.account_id.as_deref().unwrap()).unwrap(),
            cwd: root.to_owned(),
            env: None,
            model: None,
        };
        worker::spawn_cloud(
            st.clone(),
            sink.clone(),
            t.id.clone(),
            t.generation,
            launch,
            None,
            false,
        )
        .await
        .unwrap();
        send(st.clone(), sink.clone(), &t.id, mode, "Council").await.unwrap();
        if mode == "queued" {
            send(st.clone(), sink.clone(), &t.id, "before", "Coordinator")
                .await
                .unwrap();
        }
        retarget_at(root, &st, &t.project_id, mode == "busy").await;
        assert!(
            send(st.clone(), sink.clone(), &t.id, "after", "Coordinator")
                .await
                .is_err()
        );
        fs::write(root.join("release"), "").unwrap();
        if mode == "drop" {
            tokio::time::timeout(Duration::from_secs(4), async {
                while st.store.cloud_head(&t.id).unwrap().unwrap().status.as_deref() != Some("cloud_uncertain") {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            }).await.unwrap();
            stop_and_wait(&st, &t.id).await;
        } else {
            wait_status(&st, &t.id, &["failed"]).await;
            let error = st.store.thread(&t.id).unwrap().error.unwrap();
            assert!(error.contains("reservation"), "{error}");
            let held = st.store.cloud_head(&t.id).unwrap().unwrap();
            assert_eq!(held.status.as_deref(), Some("cloud_pending"));
            assert_eq!(held.text, if mode == "queued" { "before" } else { "busy" });
        }
        assert_eq!(fs::read_to_string(root.join("calls")).unwrap().trim(), mode);
        assert!(!st
            .store
            .items(&t.id, None)
            .unwrap()
            .iter()
            .any(|i| i.text == "after"));
    }
}

#[tokio::test]
async fn claude_rechecks_destination_after_auth_probe() {
    let (d, st, sink, p) = web_fixture();
    let mut req = new(&p, &st, BackendKind::Claude, "task");
    req.cloud = true;
    fs::write(d.path().join("pause"), "auth status").unwrap();
    let change = async {
        retarget_at(d.path(), &st, &p.id, false).await;
        fs::write(d.path().join("release"), "").unwrap();
    };
    let (result, ()) = tokio::join!(start_thread(st.clone(), sink, req), change);
    assert!(result.is_err());
    assert!(!d.path().join("launches").exists());
}

#[tokio::test]
async fn retarget_stops_issue_claim_and_release_at_each_write() {
    for phase in ["before", "label list", "label create", "issue edit"] {
        let (d, st, sink, t) = delivered_cloud_fixture(BackendKind::Codex).await;
        st.store.set_thread_issue(&t.id, 42).unwrap();
        let t = st.store.thread(&t.id).unwrap();
        let root = d.path();
        fs::write(root.join("race"), "").unwrap();
        fs::write(root.join("pause"), phase).unwrap();
        if phase == "before" {
            fs::write(root.join("waiting"), "").unwrap();
            retarget_at(root, &st, &t.project_id, false).await;
            assert!(release_issue(&st, &sink, &t.id, "done").await.is_err());
        } else {
            let action = async {
                if phase == "issue edit" {
                    release_issue(&st, &sink, &t.id, "done").await
                } else {
                    crate::github::claim(
                        &st,
                        "org/demo",
                        42,
                        &t.backend,
                        t.branch.as_deref().unwrap(),
                        "task",
                        None,
                        || st.store.check_worker_target(&t, Some("org/demo")),
                    )
                    .await
                }
            };
            let change = async {
                retarget_at(root, &st, &t.project_id, phase == "label create").await;
                fs::write(root.join("release"), "").unwrap();
            };
            let (result, ()) = tokio::join!(action, change);
            let error = result.unwrap_err();
            assert!(error.to_string().contains("reservation"), "{phase}: {error:#}");
        }
        let writes = fs::read_to_string(root.join("writes")).unwrap_or_default();
        assert_eq!(
            writes.trim(),
            match phase {
                "issue edit" => "issue edit org/demo",
                "label create" => "label create org/demo",
                _ => "",
            }
        );
    }
}

#[tokio::test]
async fn held_cloud_queue_reopens_and_wakes_once_per_provider() {
    for (kind, legacy) in [
        (BackendKind::Claude, false),
        (BackendKind::Codex, false),
        (BackendKind::Codex, true),
    ] {
        let (d, initial, sink, p) = web_fixture();
        let mut config = project_input(&p);
        config.worker_tools.codex_cloud_env = "frozen".into();
        let project = initial.store.update_project(&p.id, &config).unwrap();
        if kind == BackendKind::Codex {
            git::git(Path::new(project.repo_path.as_ref().unwrap()),
                &["remote", "add", "origin", "https://github.com/org/demo.git"]).unwrap();
            fake_launcher(&cloud::launcher_dir(&initial, &project.id, "org/demo", "main"));
        }
        let cap = |st: &AppState, limit: u64| {
            crate::orchestration::ipc::set_state(
                st,
                json!({
                    "scope":"project","project_id":p.id,"provider":kind.as_str(),
                    "policy":{"max_parallel":limit}
                }),
            )
            .unwrap();
        };
        cap(&initial, 0);
        let held = |title| {
            let mut req = new(&project, &initial, kind, title);
            req.cloud = true;
            start_thread(initial.clone(), sink.clone(), req)
        };
        // Failure halfway through staging must roll back the branch as well.
        initial
            .store
            .conn()
            .execute_batch(
                "CREATE TRIGGER reject_message BEFORE INSERT ON thread_items
            WHEN NEW.kind='user' BEGIN SELECT RAISE(ABORT,'fixture'); END;",
            )
            .unwrap();
        assert!(held("rollback").await.is_err());
        initial
            .store
            .conn()
            .execute_batch("DROP TRIGGER reject_message")
            .unwrap();
        assert!(initial.store.threads(Some(&p.id)).unwrap().is_empty());
        let dependency = initial
            .store
            .create_thread(
                &p.id,
                "Prerequisite",
                "prepare",
                "claude",
                "a",
                None,
                "read_only",
                "user",
            )
            .unwrap();
        initial.store.set_thread_status(&dependency.id, "idle", None).unwrap();
        let mut req = new(&project, &initial, kind, "held");
        req.cloud = true;
        let t = start_configured(
            initial.clone(),
            sink.clone(),
            req,
            json!({"task":{"dependencies":[dependency.id]}}),
        )
        .await
        .unwrap();
        assert_eq!(t.status, "queued");
        assert!(t.started_at.is_none() && t.session_id.is_none());
        let cancel = held("cancel").await.unwrap();
        remove_thread(&initial, &cancel.id, false, false).await.unwrap();
        assert!(initial.store.thread(&cancel.id).is_err());
        assert!(!d.path().join("launches").exists());
        let db = d.path().join("queue.sqlite");
        initial.store.snapshot_to(&db).unwrap();
        if legacy {
            let c = rusqlite::Connection::open(&db).unwrap();
            c.execute("UPDATE threads SET cloud_phase='',started_at=1 WHERE id=?", [&t.id])
                .unwrap();
            c.pragma_update(None, "user_version", 22i64).unwrap();
        }
        let mut settings = initial.settings();
        settings.codex_path = settings.claude_path.clone();
        let reopen = || {
            let mut st = AppState::new(Paths::under(d.path()), Store::open(&db).unwrap(), settings.clone());
            st.selftest = Some("offline-cloud-queue".into());
            Arc::new(st)
        };
        let st = reopen();
        st.store.mark_threads_interrupted().unwrap();
        coordinator::start_queued(&st, &sink).await;
        assert_eq!(st.store.thread(&t.id).unwrap().status, "queued");
        assert!(resume(st.clone(), sink.clone(), &t.id, None).await.is_err());
        assert!(!d.path().join("launches").exists());
        let peer = reopen();
        cap(&st, 1);
        coordinator::start_queued(&st, &sink).await;
        assert_eq!(
            st.store.thread(&t.id).unwrap().status,
            "queued",
            "dependency still incomplete"
        );
        st.store
            .mark_worker_done(&dependency.id, dependency.generation)
            .unwrap();
        let busy = st
            .store
            .create_thread(&p.id, "Busy", "occupied", "claude", "a", None, "read_only", "user")
            .unwrap();
        coordinator::start_queued(&st, &sink).await;
        assert_eq!(st.store.thread(&t.id).unwrap().status, "queued");
        st.store.mark_worker_done(&busy.id, busy.generation).unwrap();
        let released = StatusChange {
            thread_id: busy.id,
            old: "starting".into(),
            new: "done".into(),
            request: None,
        };
        tokio::join!(
            coordinator::on_status(&st, &sink, &released),
            coordinator::start_queued(&peer, &sink)
        );
        let expected = if kind == BackendKind::Claude {
            "cloud_pending"
        } else {
            "idle"
        };
        wait_status(&st, &t.id, &[expected, "failed"]).await;
        let started = st.store.thread(&t.id).unwrap();
        assert_eq!(started.status, expected, "{:?}", started.error);
        st.store.require_cloud_session(&started).unwrap();
        assert!(peer.store.claim_cloud_queue(&t.id).unwrap().is_none());
        let launches = || fs::read_to_string(d.path().join("launches")).unwrap();
        assert_eq!(launches().lines().count(), 1);
        assert_eq!(started.session_id.as_deref(), Some(launches().trim()));
        if kind == BackendKind::Codex {
            stop_and_wait(&st, &t.id).await;
        }
        let again = reopen();
        coordinator::start_queued(&again, &sink).await;
        resume(again.clone(), sink.clone(), &t.id, Some("more".into()))
            .await
            .unwrap();
        if kind == BackendKind::Codex {
            // Passive restore can report idle before the explicit wakeup.
            tokio::time::timeout(Duration::from_secs(5), async {
                while again.store.cloud_head(&t.id).unwrap().is_some() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }).await.unwrap();
            assert!(again.store.items(&t.id, None).unwrap().iter().any(|i|
                i.text == "more" && i.status.as_deref() == Some("cloud_sent")));
            assert_eq!(fs::read_to_string(d.path().join("calls")).unwrap().trim(), "more");
            stop_and_wait(&again, &t.id).await;
        }
        assert_eq!(again.store.thread(&t.id).unwrap().session_id, started.session_id);
        assert_eq!(launches().lines().count(), 1);
    }
}

#[tokio::test]
async fn claude_cloud_destination_pin_keeps_managed_defaults() {
    for by_account in [false, true] {
        let (d, st, sink, p) = web_fixture();
        let grant = crate::mcp::Grant {
            owner: crate::mcp::Owner::Coordinator,
            project_id: p.id.clone(),
            thread_id: "fixture".into(),
        };
        let mut args = json!({"title":"web","task":"probe","pinned":true,"cloud":true});
        let expected = if by_account {
            let folder = d.path().join("other");
            fs::create_dir(&folder).unwrap();
            let a = st
                .store
                .add_account(BackendKind::Claude, "Other", Some(&folder))
                .unwrap();
            fs::write(d.path().join("expected-folder"), folder.to_str().unwrap()).unwrap();
            args["account"] = json!(a.id);
            json!({"account_id":a.id,"pinned":true})
        } else {
            args["provider"] = json!("claude");
            json!({"provider":"claude","pinned":true})
        };
        let reply = crate::mcp::tools::call(&st, &grant, "spawn_worker", &args)
            .await
            .unwrap();
        let row: serde_json::Value = serde_json::from_str(&reply).unwrap();
        let t = st.store.thread(row["id"].as_str().unwrap()).unwrap();
        assert_eq!(t.backend, "claude");
        assert_eq!(t.status, "cloud_pending");
        assert!(t.model.is_none());
        if by_account {
            assert_eq!(t.account_id.as_deref(), args["account"].as_str());
        }
        let input = json!({"scope":"agent","thread_id":t.id});
        let view = crate::orchestration::ipc::get_state(&st, input).unwrap();
        assert_eq!(view["policy"], expected);
        let preview = crate::orchestration::ipc::preview_state(
            &st,
            json!({
                "scope":"project","project_id":p.id,"provider":"claude",
                "account_id":t.account_id,"cloud":true,"policy":expected
            }),
        )
        .unwrap();
        assert_eq!(preview["status"], "unverified", "{preview}");
        assert!(preview["model"].is_null() && preview["effort"].is_null());
        st.store.require_cloud_session(&t).unwrap();
        send(st.clone(), sink, &t.id, "follow-up", "Coordinator")
            .await
            .unwrap();
        assert_eq!(
            fs::read_to_string(d.path().join("launches"))
                .unwrap()
                .lines()
                .count(),
            1
        );
    }
}

#[tokio::test]
async fn claude_cloud_destination_pin_cannot_override_restrictions() {
    let (d, st, _, p) = web_fixture();
    let grant = crate::mcp::Grant {
        owner: crate::mcp::Owner::Coordinator,
        project_id: p.id.clone(),
        thread_id: "fixture".into(),
    };
    let args = json!({"title":"web","task":"probe","provider":"claude","pinned":true,"cloud":true});
    for (key, value) in [
        ("model", "fixture"),
        ("effort", "high"),
        ("speed", "standard"),
    ] {
        let mut explicit = args.clone();
        explicit[key] = json!(value);
        assert!(
            crate::mcp::tools::call(&st, &grant, "spawn_worker", &explicit)
                .await
                .is_err(),
            "{explicit}"
        );
    }
    for policy in [
        json!({"model":"fixture","pinned":true}),
        json!({"effort":"high","pinned":true}),
        json!({"speed":"standard","pinned":true}),
        json!({"role_defaults":{"worker":{"effort":"high"}}}),
        json!({"allowed":["fixture"]}),
        json!({"denied":["fixture"]}),
        json!({"provider":"codex","pinned":true}),
        json!({"account_id":"different-account","pinned":true}),
    ] {
        crate::orchestration::ipc::set_state(
            &st,
            json!({"scope":"project","project_id":p.id,"policy":policy}),
        )
        .unwrap();
        assert!(
            crate::mcp::tools::call(&st, &grant, "spawn_worker", &args)
                .await
                .is_err(),
            "{policy}"
        );
    }
    assert!(st.store.threads(Some(&p.id)).unwrap().is_empty());
    assert!(!d.path().join("launches").exists());
}

#[tokio::test]
async fn a_failed_spawn_says_only_that_worker_is_affected() {
    let (_d, st, _, p) = web_fixture();
    // Under cloud first a device request isn't kept local (projects::placement).
    st.settings.write().unwrap().cloud_first = false;
    let grant = crate::mcp::Grant { owner: crate::mcp::Owner::Coordinator, project_id: p.id.clone(), thread_id: "fixture".into() };
    let args = json!({"title":"Somewhere","task":"probe","cloud":false,"device":"nowhere"});
    let e = crate::mcp::tools::call(&st, &grant, "spawn_worker", &args).await.unwrap_err();
    let text = format!("{e:#}");
    assert!(text.starts_with("This worker didn't start: "), "{text}");
    assert!(text.contains("nowhere") && text.contains("Keep starting the other independent and required workers"), "{text}");
    assert!(st.store.threads(Some(&p.id)).unwrap().is_empty(), "nothing left behind");
}

/// Work the coordinator starts on hold is held from its first moment, also when its launch fails and
/// leaves it behind.
#[tokio::test]
async fn a_worker_started_on_hold_is_held_even_if_its_launch_fails() {
    for refused in [false, true] {
        let (d, st, _, p) = web_fixture();
        if refused { fs::write(d.path().join("refuse-launch"), "").unwrap(); }
        let grant = crate::mcp::Grant { owner: crate::mcp::Owner::Coordinator, project_id: p.id.clone(), thread_id: "fixture".into() };
        let _ = crate::mcp::tools::call(&st, &grant, "spawn_worker", &json!({"title":" web ","task":"probe","provider":"claude","pinned":true,"cloud":true,"hold_pr":"wait for the event"})).await;
        let left = st.store.threads(Some(&p.id)).unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(crate::projects::auto_publish::held(&st, &left[0].id).as_deref(), Some("wait for the event"));
    }
}

/// A turn whose prompt never went out is no session with Codex, lost or not.
#[tokio::test]
async fn a_cloud_turn_that_was_never_sent_is_not_counted() {
    let (dir, st, sink, t) = delivered_cloud_fixture(BackendKind::Codex).await;
    let launch = worker::CloudLaunch {
        program: "/bin/true".into(), account: st.store.account(t.account_id.as_deref().unwrap()).unwrap(),
        cwd: dir.path().to_owned(), env: None, model: None,
    };
    worker::spawn_cloud(st.clone(), sink, t.id.clone(), t.generation, launch, Some("Go on".into()), false).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while st.store.thread(&t.id).unwrap().cloud_monitor.is_none_or(|m| m.state != "unsupported") || is_running(&st, &t.id).await {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }).await.expect("the launcher isn't supported");
    let turns: i64 = st.store.conn().query_row("SELECT count(*) FROM codex_turns", [], |r| r.get(0)).unwrap();
    assert_eq!(turns, 0);
}
