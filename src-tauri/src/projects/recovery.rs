//! Restart-only Codex monitor retirement. No CLI operations or queue wakes.
use super::worker::emit;
use crate::chats::Sink;
use crate::state::AppState;
use crate::store::{now_ms, CloudMonitor, Thread};
use anyhow::Result;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;

pub(super) async fn watch(st: &AppState, sink: &Sink, pin: &Thread) -> Option<Thread> {
    let deadline = pin.cloud_monitor.as_ref()?.deadline()?;
    // One monotonic wait per process. A wall-clock correction cannot
    // extend it. On a later boot only the unspent interval is available.
    let remaining = deadline.saturating_sub(now_ms()).clamp(0, CloudMonitor::RECOVERY_MS);
    if remaining > 0 {
        tokio::time::sleep(Duration::from_millis(remaining as u64)).await;
    }
    loop {
        match expire(st, sink, pin, now_ms().max(deadline)).await {
            Ok(result) => return result,
            // A transient SQLite lock must neither release capacity nor
            // silently disable the deadline. Never issue a provider retry.
            Err(_) => tokio::time::sleep(Duration::from_millis(250)).await,
        }
    }
}

async fn expire(st: &AppState, sink: &Sink, pin: &Thread, now: i64) -> Result<Option<Thread>> {
    let mut workers = st.workers.lock().await;
    let Some(entry) = workers.get(&pin.id) else { return Ok(None) };
    let Some((stopped, paused)) = entry.expire_recovery(st, pin, now)? else { return Ok(None) };
    workers.remove(&pin.id);
    drop(workers);
    for item in paused {
        emit(sink, &pin.id, "item_updated", json!({"item":item}));
    }
    emit(sink, &pin.id, "cloud_monitor", json!({"monitor":stopped.cloud_monitor,
        "cloud_status":stopped.cloud_status,"session_id":stopped.session_id}));
    emit(sink, &pin.id, "status", json!({"status":"stopped","local_status":"stopped",
        "error":stopped.error,"cloud_status":stopped.cloud_status}));
    emit(sink, &pin.id, "process", json!({"generation":pin.generation,"running":false}));
    Ok(Some(stopped))
}

// Every attempted restore drops its sender on Stop, terminal result or
// deadline decision. A healthy ongoing turn cannot hold the summary open.
// Write directly to the timeline. coordinator::note can start a model turn.
pub(super) async fn notify(st: Arc<AppState>, sink: Sink, mut rx: mpsc::UnboundedReceiver<Thread>) {
    let mut unavailable = Vec::new();
    while let Some(t) = rx.recv().await {
        // Timeouts already have a durable pending marker. The channel
        // also carries pre-registration failures with no monitor to update.
        if t.codex_interrupted() { unavailable.push(t); }
    }
    if let Ok(items) = st.store.record_codex_notices(&unavailable) {
        for item in items { super::emit_item(&sink, &item); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::projects::worker::{self, CloudStart, CloudStream, Cmd, Registration};
    use crate::store::{ProjectInput, Store};
    use rusqlite::params;
    use std::path::Path;

    const ROOT: &str = "/run/media/system/NVME2TB/WAR/council-test";

    // No launcher, credentials, file system, CLI, network or real-time wait.
    fn fixture(count: usize, at: i64) -> (Arc<AppState>, Vec<String>) {
        let store = Store::in_memory().unwrap();
        let p = store.create_project(&ProjectInput { name: "Recovery".into(), short: "rc".into(),
            github_repo: Some("fixture/project".into()), ..Default::default() }).unwrap();
        let mut ids = Vec::new();
        for n in 0..count {
            let t = store.insert_thread(&p.id, "Worker", "Task", "codex", "a", None,
                "edit_in_worktree", "user", "worker", true).unwrap();
            store.reserve_branch(&t.id, &p, &format!("codex/test-{n}"), "main").unwrap();
            let old = at - 65 * 60_000;
            let m = json!({"last_activity":old,"since":old,"state":"live","last_event":at,
                "last_check":at,"stream_generation":7,"last_busy":at});
            store.conn().execute("UPDATE threads SET generation=7,cloud_phase='sent',session_id=?2,
                started_at=?3,status='working',cloud_monitor=?4,worktree_path='untouched' WHERE id=?1",
                params![t.id, format!("task-{n}"), old, m.to_string()]).unwrap();
            ids.push(t.id);
        }
        let st = AppState::new(crate::paths::Paths::under(Path::new(ROOT)), store, Default::default());
        (Arc::new(st), ids)
    }

    fn claim(st: &AppState, id: &str, at: i64) -> Thread {
        let t = st.store.thread(id).unwrap();
        st.store.begin_codex_recovery(&t, at).unwrap()
    }

    fn receipt(st: &AppState, t: &Thread, m: &mut CloudMonitor, at: i64) -> CloudStream {
        let mut stream = CloudStream::default();
        let task = t.session_id.as_deref().unwrap();
        st.store.pin_codex_receipt(&t.id, t.generation, "a", None, task).unwrap();
        m.passive = false;
        assert!(stream.observe(m, &json!({"type":"thread.started","thread_id":task}), t.generation, at));
        assert!(m.deadline().is_some(), "receipt alone is insufficient");
        stream
    }

    #[tokio::test]
    async fn two_restarts_stop_seven_at_thirty_seconds_and_keep_one_live() {
        let at = now_ms() - 60_000;
        let (st, ids) = fixture(8, at);
        let store = &st.store;
        let project = store.thread(&ids[0]).unwrap().project_id;
        let first = store.thread(&ids[1]).unwrap();
        let queued = store.enqueue_codex_followup(&first, "User", "Already sent").unwrap();
        store.cloud_transition(&first.id, 7, &queued.id, "cloud_queued", "cloud_sending").unwrap();
        let next = store.enqueue_codex_followup(&first, "User", "Still queued").unwrap();
        let saved = store.add_item(&first.id, "assistant", "Worker", "Earlier result", None, None, None).unwrap();
        assert_eq!(store.mark_threads_interrupted().unwrap().len(), 8);
        let prior: Vec<_> = ids.iter().map(|id| claim(&st, id, at)).collect();
        assert_eq!(store.mark_threads_interrupted().unwrap().len(), 8);
        // Another crash before any registration must not strand these rows.
        assert_eq!(store.mark_threads_interrupted().unwrap().len(), 8);
        let (report, results) = mpsc::unbounded_channel();
        let mut receivers = Vec::new();
        for (index, id) in ids.iter().enumerate() {
            let pin = claim(&st, id, at + 20_000);
            assert_eq!(pin.generation, 9);
            let (tx, rx) = mpsc::unbounded_channel();
            receivers.push(rx);
            st.workers.lock().await.insert(id.clone(), Registration::fixture(pin.generation, tx));
            let mut m = pin.cloud_monitor.clone().unwrap();
            assert_eq!(m.deadline(), Some(at + 30_000));
            assert_eq!(m.progress_age_minutes(at), Some(65));
            assert_eq!(m.status(9, at + 20_000).connectivity, "unknown");
            assert!(expire(&st, &st.sink(), &prior[index], at + 30_000).await.unwrap().is_none());
            assert!(expire(&st, &st.sink(), &pin, at + 29_000).await.unwrap().is_none());
            let mut stream = receipt(&st, &pin, &mut m, at + 29_000);
            if index == 0 {
                assert!(stream.observe(&mut m, &json!({"type":"turn.started"}), 9, at + 29_001));
                assert_eq!(m.status(9, at + 29_002).connectivity, "confirmed");
                assert_eq!(m.progress_age_minutes(at + 29_002), Some(65));
            } else {
                m.last_check = Some(at + 29_999);
                m.last_busy = Some(at + 29_999);
                m.transport_error = Some(at + 29_999);
                m.state = "busy".into();
            }
            store.save_cloud_monitor(id, 9, &m).unwrap();
            let stopped = expire(&st, &st.sink(), &pin, at + 30_000).await.unwrap();
            if index == 0 {
                assert!(stopped.is_none());
                assert!(expire(&st, &st.sink(), &pin, at + 90 * 60_000).await.unwrap().is_none());
                continue;
            }
            let stopped = stopped.unwrap();
            assert_eq!(stopped.status, "stopped");
            assert!(stopped.codex_recovery_held());
            assert_eq!(stopped.worktree_path.as_deref(), Some("untouched"));
            assert_eq!(stopped.session_id, pin.session_id);
            assert_eq!(stopped.task, "Task");
            assert_eq!(stopped.cloud_status.as_ref().unwrap().provider_status, "unknown");
            assert!(stopped.error.as_ref().unwrap().contains("Remote Codex state unknown"));
            assert!(store.save_cloud_monitor(id, 9, &m).is_err(), "stale write after timeout");
            assert!(expire(&st, &st.sink(), &pin, at + 30_001).await.unwrap().is_none());
            // Simulate losing one notification in a process crash.
            if index != 1 { report.send(stopped).unwrap(); }
        }
        drop(report);
        notify(st.clone(), st.sink(), results).await;
        assert!(store.record_codex_notices(&[]).unwrap().is_empty());
        assert_eq!(st.workers.lock().await.len(), 1);
        assert!(st.workers.lock().await.contains_key(&ids[0]));
        assert!(receivers.iter_mut().all(|rx| rx.try_recv().is_err()), "no wakes, prompts or Stop replay");
        assert!(st.pending_notes.lock().unwrap().is_empty());
        let items: Vec<_> = ids.iter().flat_map(|id| store.items(id, None).unwrap()).collect();
        assert_eq!(items.iter().filter(|i| i.kind == "note").count(), 1);
        assert!(items.iter().any(|i| i.kind == "note" && i.text.contains("2, 3, 4, 5, 6, 7, 8")));
        assert_eq!(items.iter().filter(|i| i.kind == "user").count(), 2);
        assert_eq!(store.item(&queued.id).unwrap().status.as_deref(), Some("cloud_uncertain"));
        assert_eq!(store.item(&next.id).unwrap().status.as_deref(), Some("cloud_pending"));
        assert_eq!(store.item(&saved.id).unwrap().text, "Earlier result");
        let writer = store.insert_thread(&project, "Candidate", "Task", "codex", "a", None,
            "edit_in_worktree", "user", "worker", true).unwrap();
        assert!(crate::orchestration::dispatch::require_ready(&st, &writer).is_err());
    }

    #[tokio::test]
    async fn stop_and_replacement_win_without_touching_the_wrong_monitor() {
        let at = now_ms() - 60_000;
        let (st, ids) = fixture(1, at);
        st.store.mark_threads_interrupted().unwrap();
        let pin = claim(&st, &ids[0], at);
        let (tx, mut rx) = mpsc::unbounded_channel();
        st.workers.lock().await.insert(pin.id.clone(), Registration::fixture(pin.generation, tx));
        for field in 0..4 {
            let mut wrong = pin.clone();
            match field {
                0 => wrong.session_id = Some("different".into()),
                1 => wrong.account_id = Some("other".into()),
                2 => wrong.cloud_env = Some("other".into()),
                _ => wrong.generation += 1,
            }
            assert!(expire(&st, &st.sink(), &wrong, at + 30_000).await.unwrap().is_none());
        }
        st.workers.lock().await[&pin.id].send(Cmd::Stop).unwrap();
        assert!(expire(&st, &st.sink(), &pin, at + 30_000).await.unwrap().is_none());
        assert!(matches!(rx.try_recv(), Ok(Cmd::Stop)));
        assert!(rx.try_recv().is_err());
        assert_eq!(st.store.thread(&pin.id).unwrap().status, "working");
        let next = st.store.begin_codex_run(&pin.id, "a", pin.generation, false).unwrap();
        assert!(next.cloud_monitor.unwrap().deadline().is_none(), "manual observer has no timer");
        assert!(st.store.expire_codex_recovery(&pin, at + 30_000).unwrap().is_none());
    }

    #[test]
    fn idle_new_manual_claude_and_legacy_workers_do_not_get_deadlines() {
        let at = now_ms() - 60_000;
        let (st, ids) = fixture(5, at);
        let store = &st.store;
        store.set_thread_status(&ids[0], "idle", None).unwrap();
        store.set_thread_status(&ids[1], "stopped", None).unwrap();
        store.conn().execute("UPDATE threads SET backend='claude',cloud_env='fixture' WHERE id=?1", [&ids[2]]).unwrap();
        store.conn().execute("UPDATE threads SET profile='read_only' WHERE id=?1", [&ids[3]]).unwrap();
        let new = store.thread(&ids[4]).unwrap();
        assert!(store.begin_codex_recovery(&new, at).is_err(), "running outside of restart");
        store.set_thread_status(&new.id, "idle", None).unwrap();
        let interrupted = store.mark_threads_interrupted().unwrap();
        assert_eq!(interrupted.len(), 2);
        for id in &ids {
            let t = store.thread(id).unwrap();
            assert!(!t.codex_interrupted());
            assert!(store.begin_codex_recovery(&t, at).is_err());
            assert!(store.expire_codex_recovery(&t, at + 30_000).unwrap().is_none());
            assert_eq!(store.thread(id).unwrap().generation, 7);
        }
        let manual = store.begin_codex_run(&ids[0], "a", 7, false).unwrap();
        assert!(manual.cloud_monitor.unwrap().recovery.is_none());
        let launch = store.insert_thread(&new.project_id, "New", "Launch", "codex", "a", None,
            "edit_in_worktree", "user", "worker", true).unwrap();
        let project = store.project(&new.project_id).unwrap();
        store.reserve_branch(&launch.id, &project, "codex/new", "main").unwrap();
        store.set_thread_cloud(&launch.id, None, "codex/new", "main").unwrap();
        store.set_thread_started(&launch.id).unwrap();
        let fresh = store.begin_codex_run(&launch.id, "a", 0, true).unwrap();
        assert!(!fresh.codex_recovery_held());
        assert!(store.expire_codex_recovery(&fresh, at + 30_000).unwrap().is_none());
    }

    #[test]
    fn terminal_before_deadline_and_late_result_settle_only_the_matching_generation() {
        let at = now_ms() - 60_000;
        let (st, ids) = fixture(3, at);
        st.store.mark_threads_interrupted().unwrap();
        for (i, id) in ids.iter().enumerate() {
            let pin = claim(&st, id, at);
            let g = pin.generation;
            let mut m = pin.cloud_monitor.clone().unwrap();
            let mut stream = receipt(&st, &pin, &mut m, at + 1);
            m.provider_evidence(g - 1, at + 1, false);
            m.provider_evidence(g, at - 1, false);
            assert_eq!(m.deadline(), Some(at + 30_000));
            if i == 2 {
                assert!(st.store.expire_codex_recovery(&pin, at + 30_000).unwrap().is_some());
            }
            if i == 1 {
                m.provider_evidence(g, at + 29_000, true);
                m.state = "failed".into();
                m.disconnected = true;
                m.last_event = Some(at + 29_000);
            } else {
                let when = at + if i == 0 { 29_000 } else { 45_000 };
                assert!(stream.observe(&mut m, &json!({"type":"turn.completed"}), g, when));
            }
            assert!(st.store.save_cloud_monitor(id, g - 1, &m).is_err());
            st.store.save_cloud_monitor(id, g, &m).unwrap();
            assert!(st.store.expire_codex_recovery(&pin, at + 46_000).unwrap().is_none());
            let settled = st.store.thread(id).unwrap();
            assert_eq!(settled.status, if i == 1 { "failed" } else { "idle" });
            assert!(!settled.codex_recovery_held());
        }
        assert!(st.store.mark_threads_interrupted().unwrap().is_empty());
    }

    #[tokio::test]
    async fn already_due_recovery_stops_before_the_monitor_loop_without_dispatch() {
        let at = now_ms() - 60_000;
        let (st, ids) = fixture(1, at);
        st.store.mark_threads_interrupted().unwrap();
        claim(&st, &ids[0], at);
        st.store.mark_threads_interrupted().unwrap();
        let target = st.store.thread(&ids[0]).unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let launch = worker::CloudLaunch {
            program: Path::new(ROOT).join("no-cli"), cwd: Path::new(ROOT).to_owned(),
            account: crate::backends::Account { id: "a".into(), name: "Synthetic".into(),
                kind: crate::backends::BackendKind::Codex, folder: None },
            env: None, model: None,
        };
        assert!(worker::spawn_bound_cloud(st.clone(), st.sink(), &target, launch.clone(),
            Some("forbidden".into()), CloudStart::Recovery(tx.clone())).await.is_err());
        worker::spawn_bound_cloud(st.clone(), st.sink(), &target, launch, None, CloudStart::Recovery(tx)).await.unwrap();
        let stopped = tokio::time::timeout(Duration::from_secs(1), rx.recv()).await.unwrap().unwrap();
        assert_eq!(stopped.status, "stopped");
        assert!(rx.recv().await.is_none());
        assert!(st.workers.lock().await.is_empty());
        assert!(st.store.items(&target.id, None).unwrap().is_empty());
        assert!(st.store.mark_threads_interrupted().unwrap().is_empty());
    }
}
