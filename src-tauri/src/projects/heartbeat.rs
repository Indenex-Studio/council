//! Council's heartbeat: every few minutes (Settings → Workers), Council itself looks at each project
//! with a coordinator. It needs no model for that. It only wakes the coordinator when there is
//! something to say:
//! * a running worker has made no progress for the stall time;
//! * a worker that has stopped has work that isn't on GitHub (uncommitted changes, unpushed commits);
//! * a follow-up the coordinator scheduled is due;
//! * notes are waiting while the coordinator isn't running (e.g. a worker finished after a restart).
//! Each stall or delivery state is reported once, until it changes.

use super::{coordinator, status, Thread};
use crate::chats::Sink;
use crate::state::AppState;
use std::sync::Arc;
use std::time::Duration;

pub fn start(st: Arc<AppState>) {
    tokio::spawn(async move {
        let mut restarting = st.settings().resume_after_restart;
        let mut last = std::time::Instant::now();
        loop {
            let sink = st.sink();
            if let Ok(ids) = st.store.answer_recipients() {
                for id in ids {
                    if let Err(e) = coordinator::wake_answers(&st, &sink, &id, restarting).await {
                        eprintln!("Council could not deliver decision answers: {e:#}");
                    }
                }
            }
            restarting = false;
            if let Err(e) = super::unattended::monitor(&st, &sink).await {
                eprintln!("Council unattended monitor: {e:#}");
            }
            tokio::time::sleep(Duration::from_secs(30)).await;
            let every = st.settings().heartbeat_minutes;
            // Follow-ups are checked every 30 s so they arrive on time; the rest on the heartbeat.
            let full = every > 0 && last.elapsed() >= Duration::from_secs(every as u64 * 60);
            if full {
                last = std::time::Instant::now();
            }
            let sink = st.sink();
            tick(&st, &sink, crate::store::now_ms(), full).await;
        }
    });
}

/// The notes this heartbeat has for one project's coordinator (pure, for tests).
pub fn findings(workers: &[(Thread, Option<String>, i64)], now: i64, stall_minutes: u32) -> Vec<(String, String, String)> {
    let mut out = vec![];
    for (t, delivery, last_progress) in workers {
        let idle_for = (now - last_progress) / 60_000;
        if t.status == "working" && !t.cloud && idle_for >= stall_minutes as i64 {
            out.push((
                t.id.clone(),
                format!("stall:{last_progress}"),
                format!("[Council] Thread {} \"{}\" has shown no progress for {idle_for} minutes (last: {}). Check it with read_worker; message it, or stop it if it's stuck.", t.number, t.title, t.last_activity.clone().unwrap_or_else(|| "nothing".into())),
            ));
        }
        if let Some(d) = delivery {
            if !status::RUNNING.contains(&t.status.as_str()) && t.status != "queued" {
                out.push((t.id.clone(), format!("delivery:{d}"), format!("[Council] Thread {} \"{}\" is {} with work not on GitHub: {d}. Get it reviewed and published (open_pr), or tell the worker to commit/finish.", t.number, t.title, t.status)));
            }
        }
    }
    out
}

fn take_finding(store: &crate::store::Store, thread: &str, key: &str, text: &str, now: i64) -> Option<crate::store::Item> {
    if !super::unattended::may_prompt(store, thread) {
        return None;
    }
    match store.queue_heartbeat(thread, key, text, now) {
        Ok(item) => item,
        Err(e) => {
            eprintln!("Council could not persist a heartbeat finding: {e:#}");
            None
        }
    }
}

pub async fn tick(st: &Arc<AppState>, sink: &Sink, now: i64, full: bool) {
    let s = st.settings();
    let Ok(projects) = st.store.projects() else { return };
    for p in projects {
        let Ok(Some(coord)) = st.store.seat_thread(&p.id, "coordinator") else { continue };
        for f in st.store.pending_followups(Some(&p.id)).unwrap_or_default().into_iter().filter(|f| f.due_at <= now) {
            let text = format!("[Council] Follow-up you scheduled is due: {}", f.note);
            if let Some(item) = take_finding(&st.store, &coord.id, &format!("followup:{}", f.id), &text, now) {
                super::worker::emit_item(sink, &item);
            }
        }
        if full {
            let workers: Vec<(Thread, Option<String>, i64)> = st
                .store
                .threads(Some(&p.id))
                .unwrap_or_default()
                .into_iter()
                .filter(|t| t.kind == "worker" && t.status != "done")
                .map(|t| {
                    let last_item = st.store.items(&t.id, None).ok().and_then(|i| i.last().map(|i| i.created_at)).unwrap_or(0);
                    let last = last_item.max(t.updated_at.unwrap_or(0));
                    let d = super::delivery_of(&t).and_then(|d| d.summary());
                    (t, d, last)
                })
                .collect();
            for (thread, key, text) in findings(&workers, now, s.stall_minutes) {
                if let Some(item) = take_finding(&st.store, &thread, &key, &text, now) {
                    super::worker::emit_item(sink, &item);
                }
            }
        }
        // Wake a coordinator that isn't running when notes are waiting for it (only one the user has
        // already used, so a project nobody talks to never starts spending usage).
        if full || st.store.heartbeat_batch(&coord.id, now).is_ok_and(|batch| !batch.is_empty()) || st.pending_notes.lock().map(|m| m.get(&p.id).is_some_and(|v| !v.is_empty())).unwrap_or(false) {
            coordinator::wake(st, sink, &coord).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn th(id: &str, status: &str, cloud: bool) -> Thread {
        let s = crate::store::Store::in_memory().unwrap();
        let p = s.create_project(&crate::store::ProjectInput { name: "P".into(), short: "p".into(), ..Default::default() }).unwrap();
        let mut t = s.create_thread(&p.id, "Fix", "task", "claude", "a", None, "edit_in_worktree", "user").unwrap();
        t.id = id.into();
        t.status = status.into();
        t.cloud = cloud;
        t
    }

    #[test]
    fn delivery_waits_for_owner_then_reports_once_across_restarts() {
        use crate::store::{ProjectInput, Store};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("reminders.db");
        let s = Store::open(&path).unwrap();
        let p = s.create_project(&ProjectInput { name: "Demo".into(), short: "demo".into(), ..Default::default() }).unwrap();
        let t = s.create_thread(&p.id, "Docs", "Write", "claude", "a", None, "read_only", "user").unwrap();
        s.create_thread_kind(&p.id, "Coordinator", "Plan", "claude", "a", None, "read_only", "user", "coordinator").unwrap();
        s.set_thread_status(&t.id, "idle", None).unwrap();
        s.schedule_window(0, crate::store::unattended::MAX_DATE_MS, 0).unwrap();
        let request = s.add_decision(&p.id, &t.id, "Worker", "Publish?", &[], None).unwrap();
        let (id, key, msg) = findings(&[(s.thread(&t.id).unwrap(), Some("one commit".into()), 0)], 10, 20).pop().unwrap();
        let take = |s: &Store| take_finding(s, &id, &key, &msg, 10).is_some();
        assert!(!take(&s));
        drop(s);
        let s = Store::open(&path).unwrap();
        assert!(!super::super::unattended::may_prompt(&s, &id));
        assert!(!take(&s));
        s.answer_decision(&request.id, "Proceed").unwrap();
        assert!(super::super::unattended::may_prompt(&s, &id));
        assert!(take(&s));
        assert!(!take(&s));
        drop(s);
        assert!(!take(&Store::open(&path).unwrap()));
    }

    #[test]
    fn stalls_and_unpublished_work() {
        let now = 100 * 60_000;
        let w = vec![
            (th("a", "working", false), None, now - 25 * 60_000),
            (th("b", "working", false), None, now - 5 * 60_000),
            (th("c", "working", true), None, 0),
            (th("d", "idle", false), Some("1 commit, branch never pushed".to_string()), now),
            (th("e", "working", false), Some("uncommitted changes".to_string()), now),
        ];
        let f = findings(&w, now, 20);
        let ids: Vec<(&str, &str)> = f.iter().map(|(i, k, _)| (i.as_str(), k.split(':').next().unwrap())).collect();
        assert_eq!(ids, [("a", "stall"), ("d", "delivery")], "running work isn't reported as unpublished; cloud workers don't stall");
        assert!(f[0].2.contains("no progress for 25 minutes"));
    }
}
