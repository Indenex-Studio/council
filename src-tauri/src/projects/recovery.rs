//! Restart-only Codex monitor retirement. No CLI operations or queue wakes.
//!
//! Passive reconciliation is unsupported: no signed-in CLI command reads an
//! acknowledged cloud turn back without sending a message. A restored monitor
//! is therefore a local observer only. It proves nothing about the provider
//! until a fresh, matching event arrives, and it is retired at its deadline.
use super::worker::emit;
use crate::chats::Sink;
use crate::state::AppState;
use crate::store::{now_ms, CloudMonitor, Thread};
use anyhow::Result;
use serde_json::json;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;

pub(crate) mod receipt;

/// How long the restart summary waits for every restore to be decided. All
/// deadlines fall within the recovery interval, so anything later is stuck.
const SUMMARY_WINDOW: Duration = Duration::from_millis(CloudMonitor::RECOVERY_MS as u64 + 5_000);
const NOTICE_RETRY: Duration = Duration::from_millis(250);
const NOTICE_ATTEMPTS: usize = 8;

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
//
// Not an `async fn`: the receipts are kept in the caller, before the first
// restart claim erases them. Only the summary runs in the returned future.
pub(super) fn notify(st: Arc<AppState>, sink: Sink, rx: mpsc::UnboundedReceiver<Thread>)
    -> impl Future<Output = ()> + Send + 'static {
    let kept = receipt::preserve(&st.store);
    async move {
        for item in kept { super::emit_item(&sink, &item); }
        summarize(&st, &sink, rx, SUMMARY_WINDOW, NOTICE_RETRY).await;
    }
}

// One note per project when every restore is decided within the window. A
// restore that is still undecided after it (a launcher that hangs, a store
// that keeps failing) must not hide what is already known about the others,
// so the summary is written then, and at most once per window for whatever
// is decided later.
async fn summarize(st: &AppState, sink: &Sink, mut rx: mpsc::UnboundedReceiver<Thread>, window: Duration, retry: Duration) {
    let mut unavailable = Vec::new();
    let due = tokio::time::sleep(window);
    tokio::pin!(due);
    // The first window always writes: an earlier start may have crashed
    // between a timeout and its note.
    let mut unwritten = true;
    loop {
        let closed = tokio::select! {
            t = rx.recv() => match t {
                // Timeouts already have a durable pending marker. The channel
                // also carries pre-registration failures with no monitor to update.
                Some(t) => {
                    if t.codex_interrupted() { unavailable.push(t); }
                    if !unwritten {
                        unwritten = true;
                        due.as_mut().reset(tokio::time::Instant::now() + window);
                    }
                    continue;
                }
                None => true,
            },
            _ = &mut due, if unwritten => false,
        };
        // A failed write keeps the batch. The timeout markers stay durable
        // either way, and the next startup picks them up.
        let attempts = if closed { NOTICE_ATTEMPTS } else { 1 };
        for attempt in 0..attempts {
            if attempt > 0 { tokio::time::sleep(retry).await; }
            if let Ok(items) = st.store.record_codex_notices(&unavailable) {
                unavailable.clear();
                unwritten = false;
                for item in items { super::emit_item(sink, &item); }
                break;
            }
        }
        if closed { return; }
        if unwritten { due.as_mut().reset(tokio::time::Instant::now() + window); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::optimization::{admission, notices};
    use crate::projects::worker::{self, CloudStart, CloudStream, Cmd, Registration};
    use crate::store::{Item, ProjectInput, Store};
    use rusqlite::params;
    use std::path::Path;

    const ROOT: &str = "/run/media/system/NVME2TB/WAR/council-test";

    // No launcher, credentials, file system, CLI, network or real-time wait.
    pub(super) fn fixture(count: usize, at: i64) -> (Arc<AppState>, Vec<String>) {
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

    pub(super) fn claim(st: &AppState, id: &str, at: i64) -> Thread {
        let t = st.store.thread(id).unwrap();
        st.store.begin_codex_recovery(&t, at).unwrap()
    }

    fn receipt(st: &AppState, t: &Thread, m: &mut CloudMonitor, at: i64) -> CloudStream {
        let mut stream = CloudStream::default();
        let task = t.session_id.as_deref().unwrap();
        st.store.pin_codex_receipt(&t.id, t.generation, "a", None, task).unwrap();
        m.passive = false;
        assert!(stream.observe(m, &json!({"type":"thread.started","thread_id":task}), t.generation, at));
        m.receipt_turn = Some("local-turn".into());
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
        // Crash between the first interruption scan and any claim.
        assert!(store.mark_threads_interrupted().unwrap().is_empty());
        assert_eq!(store.pending_codex_restores().unwrap().len(), 8);
        let prior: Vec<_> = ids.iter().map(|id| claim(&st, id, at)).collect();
        assert_eq!(store.mark_threads_interrupted().unwrap().len(), 8);
        // Another crash before any registration must not strand these rows.
        assert!(store.mark_threads_interrupted().unwrap().is_empty());
        assert_eq!(store.pending_codex_restores().unwrap().len(), 8);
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

    #[test]
    fn recovery_holds_block_new_writers_but_not_each_others_followups() {
        use crate::orchestration::dispatch;
        let at = now_ms() - 60_000;
        for planned in [false, true] {
            let (st, ids) = fixture(4, at);
            let store = &st.store;
            if planned {
                for id in &ids {
                    dispatch::attach(store, &store.thread(id).unwrap(), &json!({"files":["src"]})).unwrap();
                }
            }
            store.mark_threads_interrupted().unwrap();
            // Two cut off, one still pending, one never restored.
            for id in &ids[..2] {
                let pin = claim(&st, id, at);
                assert!(store.expire_codex_recovery(&pin, at + 30_000).unwrap().is_some());
            }
            claim(&st, &ids[2], at);
            assert!(store.thread(&ids[3]).unwrap().codex_interrupted());
            let project = store.thread(&ids[0]).unwrap().project_id;
            let writer = store.insert_thread(&project, "Candidate", "Task", "codex", "a", None,
                "edit_in_worktree", "user", "worker", true).unwrap();
            // A launching writer holds its files. Planned follow-ups still
            // conflict with it, so the recovery exception is no bypass.
            assert_eq!(writer.status, "starting");
            for id in &ids {
                let held = dispatch::hold(&st, &store.thread(id).unwrap()).unwrap();
                assert_eq!(held.as_deref(), planned.then_some("file_conflict"));
            }
            // Waiting for admission, it holds nothing yet.
            store.set_thread_status(&writer.id, "queued", None).unwrap();
            let writer = store.thread(&writer.id).unwrap();
            for id in &ids {
                let t = store.thread(id).unwrap();
                assert!(t.codex_recovery_held());
                dispatch::require_ready(&st, &t).unwrap();
            }
            assert!(dispatch::require_ready(&st, &writer).is_err());

            // A follow-up that is really running takes a planned slot.
            store.conn().execute("UPDATE threads SET status='working',
                cloud_monitor=json_set(cloud_monitor,'$.passive',json('false')) WHERE id=?", [&ids[0]]).unwrap();
            assert_eq!(dispatch::require_ready(&st, &store.thread(&ids[1]).unwrap()).is_err(), planned);
            assert!(dispatch::require_ready(&st, &writer).is_err());

            // Each hold alone still keeps a new writer out.
            for id in &ids {
                assert!(dispatch::require_ready(&st, &writer).is_err());
                store.set_thread_status(id, "done", None).unwrap();
            }
            dispatch::require_ready(&st, &writer).unwrap();
        }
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
            st.store.save_cloud_monitor(id, g, &m).unwrap();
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
            let task = pin.session_id.as_deref().unwrap();
            let failure = (i == 1).then_some("Verified failure");
            assert!(st.store.save_cloud_monitor(id, g, &m).is_err(), "no generic terminal write");
            assert!(st.store.commit_codex_terminal(id, g - 1, "a", task, None, "local-turn", &m,
                None, failure, |_, _, _| panic!("replaced generation")).is_err());
            st.store.commit_codex_terminal(id, g, "a", task, None, "local-turn", &m,
                None, failure, |_, t, turn| {
                    assert_eq!(turn, Some("local-turn"));
                    assert_eq!(t.status, if i == 1 { "failed" } else { "idle" });
                    Ok(())
                }).unwrap();
            assert!(st.store.expire_codex_recovery(&pin, at + 46_000).unwrap().is_none());
            let settled = st.store.thread(id).unwrap();
            assert_eq!(settled.status, if i == 1 { "failed" } else { "idle" });
            assert!(!settled.codex_recovery_held());
        }
        assert!(st.store.mark_threads_interrupted().unwrap().is_empty());
    }

    #[test]
    fn failed_tool_result_ends_the_hold_in_time_without_renewing_progress() {
        let at = now_ms() - 60_000;
        // In time, just too late, and late after the cutoff has won.
        for (elapsed, expired_first) in [(29_000, false), (30_000, false), (31_000, true)] {
            let (st, ids) = fixture(1, at);
            st.store.mark_threads_interrupted().unwrap();
            let pin = claim(&st, &ids[0], at);
            let mut m = pin.cloud_monitor.clone().unwrap();
            let mut stream = receipt(&st, &pin, &mut m, at + 1);
            st.store.save_cloud_monitor(&pin.id, pin.generation, &m).unwrap();
            if expired_first {
                assert!(st.store.expire_codex_recovery(&pin, at + 30_000).unwrap().is_some());
            }
            let before = m.clone();
            let failed = json!({"type":"item.completed","item":{"id":"cmd","type":"command_execution","exit_code":1}});
            assert!(stream.observe(&mut m, &failed, pin.generation, at + elapsed));
            let confirmed = elapsed < 30_000;
            assert_eq!(m.recovery.is_none(), confirmed);
            // Only the hold may change. Progress stays at its old age.
            assert_eq!(m.progress_age_minutes(at), Some(65));
            assert_eq!(m.status(pin.generation, at + elapsed).connectivity, "unknown");
            assert_eq!(CloudMonitor { recovery: before.recovery.clone(), ..m.clone() }, before);
            assert!(!stream.observe(&mut m, &failed, pin.generation, at + elapsed), "replay");
            assert_eq!(st.store.save_cloud_monitor(&pin.id, pin.generation, &m).is_err(), expired_first);
            let expired = st.store.expire_codex_recovery(&pin, at + 31_000).unwrap().is_some();
            assert_eq!(expired, !confirmed && !expired_first);
            assert_eq!(st.store.thread(&pin.id).unwrap().codex_recovery_held(), !confirmed);
        }
    }

    #[test]
    fn terminal_hook_rolls_back_with_fifo_and_cannot_repeat() {
        let at = now_ms() - 60_000;
        let (st, ids) = fixture(1, at);
        let store = &st.store;
        store.mark_threads_interrupted().unwrap();
        let pin = claim(&st, &ids[0], at);
        let id = &pin.id;
        let task = pin.session_id.as_deref().unwrap();
        let g = pin.generation;
        let row = store.enqueue_codex_receipt(&pin, "User", "one", Some("request-1")).unwrap();
        store.cloud_transition(id, g, &row.id, "cloud_queued", "cloud_sending").unwrap();
        let mut m = pin.cloud_monitor.clone().unwrap();
        let mut stream = receipt(&st, &pin, &mut m, at + 1);
        m.receipt_item = Some(row.id.clone());
        store.save_cloud_monitor(id, g, &m).unwrap();
        store.conn().execute_batch("CREATE TABLE hook_log(worker TEXT,turn TEXT,status TEXT)").unwrap();
        assert!(store.commit_codex_terminal(id, g, "a", task, None, "local-turn", &m,
            Some(&row), None, |_, _, _| panic!("receipt is not a terminal")).is_err());
        assert!(stream.observe(&mut m, &json!({"type":"turn.completed"}), g, at + 2));
        assert!(store.commit_codex_terminal(id, g, "a", task, None, "local-turn", &m,
            None, None, |_, _, _| panic!("missing FIFO binding")).is_err());

        let commit = |abort: bool| store.commit_codex_terminal(
            id, g, "a", task, None, "local-turn", &m, Some(&row), None, |tx, t, turn| {
                assert_eq!(t.status, "idle");
                assert_eq!(turn, Some("local-turn"));
                assert_eq!(tx.query_row("SELECT status FROM thread_items WHERE id=?",
                    [&row.id], |r| r.get::<_, String>(0))?, "cloud_sent");
                tx.execute("INSERT INTO hook_log VALUES(?,?,?)", params![t.id, turn, t.status])?;
                if abort { anyhow::bail!("rollback witness"); }
                Ok(())
            });
        let count = || store.conn().query_row("SELECT count(*) FROM hook_log", [], |r| r.get::<_, i64>(0)).unwrap();
        assert!(commit(true).is_err());
        assert_eq!(count(), 0);
        assert_eq!(store.thread(id).unwrap().status, "working");
        assert_eq!(store.item(&row.id).unwrap().status.as_deref(), Some("cloud_sending"));
        assert_eq!(commit(false).unwrap().unwrap().ref_, row.ref_);
        assert!(commit(false).is_err());
        assert_eq!(count(), 1);
        assert_eq!(store.item(&row.id).unwrap().status.as_deref(), Some("cloud_sent"));
        assert!(store.expire_codex_recovery(&pin, at + 30_000).unwrap().is_none());
        assert!(store.cloud_head(id).unwrap().is_none());
        assert!(st.workers.try_lock().unwrap().is_empty());
        assert!(st.pending_notes.lock().unwrap().is_empty());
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

    fn summaries(st: &AppState, ids: &[String]) -> Vec<Item> {
        ids.iter().flat_map(|id| st.store.items(id, None).unwrap()).filter(|i| i.kind == "note").collect()
    }

    fn cut_off(st: &AppState, id: &str, at: i64) -> Thread {
        let pin = claim(st, id, at);
        st.store.expire_codex_recovery(&pin, at + 30_000).unwrap().unwrap().0
    }

    #[tokio::test]
    async fn a_stuck_restore_cannot_hold_the_summary_open_or_repeat_it() {
        let at = now_ms() - 60_000;
        let (st, ids) = fixture(3, at);
        st.store.mark_threads_interrupted().unwrap();
        let sink = st.sink();
        let (report, results) = mpsc::unbounded_channel();
        let summary = summarize(&st, &sink, results, Duration::from_millis(200), Duration::from_millis(10));
        tokio::pin!(summary);
        // One restore is decided. Another never is and keeps its sender.
        report.send(cut_off(&st, &ids[0], at)).unwrap();
        let wait = Duration::from_secs(1);
        assert!(tokio::time::timeout(wait, &mut summary).await.is_err(), "still listening");
        let first = summaries(&st, &ids);
        assert_eq!(first.len(), 1, "written at the window, not when the channel closes");
        assert!(first[0].text.contains("workers 1 after 30 seconds"));
        // A later decision is reported once, a window after it arrives.
        report.send(cut_off(&st, &ids[1], at)).unwrap();
        assert!(tokio::time::timeout(Duration::from_millis(10), &mut summary).await.is_err());
        assert_eq!(summaries(&st, &ids).len(), 1, "late results are batched, not written one by one");
        assert!(tokio::time::timeout(wait, &mut summary).await.is_err());
        let second = summaries(&st, &ids);
        assert_eq!(second.len(), 2);
        assert!(second.iter().any(|n| n.text.contains("workers 2 after 30 seconds")));
        // A restore that failed before it had a monitor, reported twice.
        let failed = st.store.thread(&ids[2]).unwrap();
        report.send(failed.clone()).unwrap();
        report.send(failed).unwrap();
        drop(report);
        tokio::time::timeout(Duration::from_secs(5), &mut summary).await.unwrap();
        let all = summaries(&st, &ids);
        assert_eq!(all.len(), 3);
        assert_eq!(all.iter().filter(|n| n.text.contains("could not restore local monitoring for Codex workers 3.")).count(), 1);
        assert!(all.iter().all(|n| n.text.contains("No cancellation or check-in was sent")));
        assert!(st.store.record_codex_notices(&[]).unwrap().is_empty());
        assert!(st.pending_notes.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_failed_notice_write_is_retried_and_written_once() {
        let at = now_ms() - 60_000;
        let (st, ids) = fixture(1, at);
        st.store.mark_threads_interrupted().unwrap();
        let stopped = cut_off(&st, &ids[0], at);
        st.store.conn().execute_batch("CREATE TEMP TRIGGER refuse_note BEFORE INSERT ON thread_items
            WHEN NEW.kind='note' BEGIN SELECT RAISE(ABORT,'database is locked'); END").unwrap();
        let sink = st.sink();
        let (report, results) = mpsc::unbounded_channel();
        report.send(stopped).unwrap();
        drop(report);
        let summary = summarize(&st, &sink, results, Duration::from_secs(3600), Duration::from_millis(150));
        tokio::pin!(summary);
        assert!(tokio::time::timeout(Duration::from_millis(50), &mut summary).await.is_err(), "retrying");
        assert!(summaries(&st, &ids).is_empty());
        // The failed write rolled back, so the timeout is still unreported.
        let pending: bool = st.store.conn().query_row("SELECT json_extract(cloud_monitor,'$.recovery.notice_pending')=1
            FROM threads WHERE id=?", [&ids[0]], |r| r.get(0)).unwrap();
        assert!(pending);
        st.store.conn().execute_batch("DROP TRIGGER refuse_note").unwrap();
        tokio::time::timeout(Duration::from_secs(5), &mut summary).await.unwrap();
        assert_eq!(summaries(&st, &ids).len(), 1);
        assert!(st.store.record_codex_notices(&[]).unwrap().is_empty());
        assert_eq!(st.store.thread(&ids[0]).unwrap().status, "stopped");
    }

    // ---- with the durable dispatch and notice journal enabled ----

    /// Enable the journal with a real coordinator seat, so a missing notice
    /// is meaningful, and one running durable attempt for the worker.
    fn journal(st: &AppState, id: &str) {
        let store = &st.store;
        let t = store.thread(id).unwrap();
        let seat = store.create_thread_kind(&t.project_id, "Coordinator", "Observe", "codex", "a", None,
            "read_only", "user", "coordinator").unwrap();
        store.set_thread_status(&seat.id, "stopped", None).unwrap();
        notices::configure(store, true).unwrap();
        let c = store.conn();
        c.execute("UPDATE projects SET coordinator_account_id='a' WHERE id=?", [&t.project_id]).unwrap();
        let (revision, _) = notices::identity(&c, &t).unwrap();
        let definition = json!({"project":t.project_id,"id":id,"input_revision":revision,"owner":"a",
            "next_action":"Start","dependencies":[],"facts":{"provider":"codex"}}).to_string();
        c.execute("INSERT INTO optimization_work_queue(project,id,definition,generation,phase,starts)
            VALUES(?,?,?,1,'running',1)", params![t.project_id, id, definition]).unwrap();
        c.execute("INSERT INTO optimization_dispatch(id,project,revision,attempt,generation) VALUES(?,?,?,1,?)",
            params![id, t.project_id, revision, t.generation]).unwrap();
    }

    fn phase(st: &AppState, id: &str) -> String {
        st.store.conn().query_row("SELECT phase FROM optimization_work_queue WHERE id=?", [id], |r| r.get(0)).unwrap()
    }

    /// Durable (attempt, generation) bound to this worker.
    fn binding(st: &AppState, id: &str) -> (i64, i64) {
        st.store.conn().query_row("SELECT attempt,generation FROM optimization_dispatch WHERE id=?", [id],
            |r| Ok((r.get(0)?, r.get(1)?))).unwrap()
    }

    /// Every journal row: status, turn, attempt and worker generation.
    fn notes(st: &AppState) -> Vec<(String, Option<String>, i64, i64)> {
        st.store.conn().prepare("SELECT status,turn,attempt,generation FROM optimization_notice ORDER BY rowid").unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).unwrap()
            .collect::<rusqlite::Result<_>>().unwrap()
    }

    /// An interrupted worker with one prompt in flight and a fresh receipt.
    /// Returns the claimed worker, its FIFO row and the observed completion.
    fn in_flight(st: &AppState, id: &str, at: i64) -> (Thread, Item, CloudMonitor) {
        st.settings.write().unwrap().resume_after_restart = true;
        st.store.mark_threads_interrupted().unwrap();
        admission::recover(st).unwrap();
        let pin = claim(st, id, at);
        let row = st.store.enqueue_codex_followup(&pin, "User", "one").unwrap();
        st.store.cloud_transition(id, pin.generation, &row.id, "cloud_queued", "cloud_sending").unwrap();
        let mut m = pin.cloud_monitor.clone().unwrap();
        let mut stream = receipt(st, &pin, &mut m, at + 1);
        m.receipt_item = Some(row.id.clone());
        st.store.save_cloud_monitor(id, pin.generation, &m).unwrap();
        assert!(stream.observe(&mut m, &json!({"type":"turn.completed"}), pin.generation, at + 29_000));
        (pin, row, m)
    }

    fn settle(st: &AppState, pin: &Thread, row: &Item, m: &CloudMonitor) -> Result<Option<Item>> {
        st.store.commit_codex_terminal(&pin.id, pin.generation, "a", pin.session_id.as_deref().unwrap(),
            None, "local-turn", m, Some(row), None, notices::capture)
    }

    #[test]
    fn expiry_racing_completion_journals_one_outcome() {
        // 0: completion first, 1: expiry first, then real contention.
        for mode in 0..12 {
            let at = now_ms() - 60_000;
            let (st, ids) = fixture(1, at);
            let id = &ids[0];
            journal(&st, id);
            let (pin, row, m) = in_flight(&st, id, at);
            let expiry = || st.store.expire_codex_recovery(&pin, at + 30_000).unwrap();
            let expired = match mode {
                0 => {
                    settle(&st, &pin, &row, &m).unwrap();
                    expiry().is_some()
                }
                1 => {
                    let stopped = expiry().unwrap().0;
                    assert_eq!(stopped.status, "stopped");
                    assert!(notes(&st).is_empty(), "a cutoff is not an outcome");
                    assert_eq!(phase(&st, id), "worker_missing");
                    settle(&st, &pin, &row, &m).unwrap();
                    true
                }
                _ => {
                    let gate = std::sync::Barrier::new(2);
                    std::thread::scope(|scope| {
                        let timer = scope.spawn(|| {
                            gate.wait();
                            expiry().is_some()
                        });
                        gate.wait();
                        settle(&st, &pin, &row, &m).unwrap();
                        timer.join().unwrap()
                    })
                }
            };
            if mode < 2 { assert_eq!(expired, mode == 1); }
            // The verified outcome survives in either order, exactly once. A
            // cutoff that won first keeps its in-flight prompt uncertain.
            let settled = st.store.thread(id).unwrap();
            assert_eq!(settled.status, "idle");
            assert!(!settled.codex_recovery_held());
            let delivery = if expired { "cloud_uncertain" } else { "cloud_sent" };
            assert_eq!(st.store.item(&row.id).unwrap().status.as_deref(), Some(delivery));
            let once = vec![("idle".to_owned(), Some("local-turn".to_owned()), 1, pin.generation)];
            assert_eq!(notes(&st), once);
            assert!(settle(&st, &pin, &row, &m).is_err());
            assert!(expiry().is_none());
            assert_eq!(notes(&st), once);
            // A finished turn is not finished work. The slot stays reserved.
            admission::observe(&st, &settled).unwrap();
            assert_eq!(phase(&st, id), "running");
            assert_eq!(binding(&st, id), (1, pin.generation));
        }
    }

    #[test]
    fn failed_journal_write_rolls_back_the_whole_outcome() {
        let at = now_ms() - 60_000;
        let (st, ids) = fixture(1, at);
        let id = &ids[0];
        journal(&st, id);
        let (pin, row, m) = in_flight(&st, id, at);
        let before = st.store.thread(id).unwrap();
        assert!(st.store.commit_codex_terminal(id, pin.generation, "a", pin.session_id.as_deref().unwrap(),
            None, "local-turn", &m, Some(&row), None, |tx, t, turn| {
                notices::capture(tx, t, turn)?;
                anyhow::bail!("rollback witness")
            }).is_err());
        let after = st.store.thread(id).unwrap();
        assert_eq!((after.status.as_str(), &after.cloud_monitor), ("working", &before.cloud_monitor));
        assert_eq!(st.store.item(&row.id).unwrap().status.as_deref(), Some("cloud_sending"));
        assert!(notes(&st).is_empty());
        assert_eq!(phase(&st, id), "worker_missing");
        // The deadline is still armed, so the cutoff can still win.
        assert!(st.store.expire_codex_recovery(&pin, at + 30_000).unwrap().is_some());
        assert!(notes(&st).is_empty());
    }

    #[test]
    fn two_restarts_keep_the_deadline_identity_and_durable_reservation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("recovery.sqlite");
        let at = now_ms() - 60_000;
        let (initial, ids) = fixture(1, at);
        let id = &ids[0];
        journal(&initial, id);
        let original = initial.store.thread(id).unwrap();
        initial.store.snapshot_to(&path).unwrap();
        drop(initial);
        // Same order as startup: interruption scan, then durable recovery.
        let restart = || {
            let store = Store::open(&path).unwrap();
            store.mark_threads_interrupted().unwrap();
            let settings = crate::settings::Settings { resume_after_restart: true, ..Default::default() };
            let st = AppState::new(crate::paths::Paths::under(dir.path()), store, settings);
            notices::configure(&st.store, true).unwrap();
            admission::recover(&st).unwrap();
            st
        };
        for (generation, elapsed) in [(8, 0), (9, 20_000)] {
            let st = restart();
            assert_eq!(phase(&st, id), "worker_missing");
            let pin = claim(&st, id, at + elapsed);
            assert_eq!(pin.generation, generation);
            assert_eq!(pin.cloud_monitor.as_ref().unwrap().deadline(), Some(at + 30_000), "never extended");
            assert_eq!((&pin.session_id, &pin.account_id, &pin.cloud_env, &pin.branch),
                (&original.session_id, &original.account_id, &original.cloud_env, &original.branch));
            // The same durable attempt follows the new local generation.
            assert_eq!(binding(&st, id), (1, generation));
            // A local monitor is no proof that the remote attempt is running.
            let current = st.store.thread(id).unwrap();
            assert_eq!(current.status, "working");
            admission::observe(&st, &current).unwrap();
            assert_eq!(phase(&st, id), "worker_missing");
            assert!(notes(&st).is_empty());
            if generation == 9 {
                assert!(st.store.expire_codex_recovery(&pin, at + 30_000).unwrap().is_some());
            }
        }
        // Once timed out, further starts neither rearm it nor release it.
        let st = restart();
        let stopped = st.store.thread(id).unwrap();
        assert_eq!((stopped.status.as_str(), stopped.generation), ("stopped", 9));
        assert_eq!(stopped.cloud_status.as_ref().unwrap().recovery, "timed_out");
        assert!(stopped.codex_recovery_held());
        assert_eq!(stopped.session_id, original.session_id);
        assert!(st.store.pending_codex_restores().unwrap().is_empty());
        assert!(st.store.begin_codex_recovery(&stopped, at + 60_000).is_err());
        assert_eq!(binding(&st, id), (1, 9));
        assert_eq!(phase(&st, id), "worker_missing");
        assert!(notes(&st).is_empty(), "no interruption or failure notice");
        let writer = st.store.insert_thread(&stopped.project_id, "Candidate", "Task", "codex", "a", None,
            "edit_in_worktree", "user", "worker", true).unwrap();
        assert!(crate::orchestration::dispatch::require_ready(&st, &writer).is_err());
    }
}
