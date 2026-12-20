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
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

/// What has been reported, so a state is only reported once: thread id → key.
fn reported() -> &'static Mutex<HashMap<String, String>> {
    static R: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Report `key` for `thread` unless it was the last thing reported for it.
fn first_time(thread: &str, key: &str) -> bool {
    let mut r = reported().lock().unwrap_or_else(|p| p.into_inner());
    if r.get(thread).map(|k| k == key).unwrap_or(false) {
        return false;
    }
    r.insert(thread.to_string(), key.to_string());
    true
}

pub fn start(st: Arc<AppState>) {
    tokio::spawn(async move {
        let mut last = std::time::Instant::now();
        loop {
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

/// Cloud monitors own their persistent warning flag. Keep them out of
/// the local stall detector so a heartbeat cannot send a duplicate alert.
pub(super) fn cloud_silence(monitor: &crate::store::CloudMonitor, generation: i64, now: i64) -> String {
    let status = monitor.status(generation, now);
    let progress = match (status.provider_progress_age_minutes, status.inactivity_age_minutes) {
        (Some(mins), _) => format!("No new cloud progress observed for {mins} minutes."),
        (None, Some(mins)) => format!("Time of last cloud progress unknown. No provider item recorded in {mins} minutes of observation."),
        _ => "Time of last cloud progress unknown.".to_string(),
    };
    let busy = status.busy_age_minutes.map(|mins| format!(" Last busy rejection {mins} minutes ago. It gives no evidence of progress.")).unwrap_or_default();
    format!("{progress}{busy} Provider connectivity {}. Current task status unknown. Passive status checks are unavailable. Check chatgpt.com/codex. Do not send a check-in or relaunch.", status.connectivity)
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

pub async fn tick(st: &Arc<AppState>, sink: &Sink, now: i64, full: bool) {
    let s = st.settings();
    let Ok(projects) = st.store.projects() else { return };
    for p in projects {
        let Ok(Some(coord)) = st.store.seat_thread(&p.id, "coordinator") else { continue };
        let mut notes: Vec<String> = vec![];
        for f in st.store.pending_followups(Some(&p.id)).unwrap_or_default().into_iter().filter(|f| f.due_at <= now) {
            let _ = st.store.fire_followup(&f.id);
            notes.push(format!("[Council] Follow-up you scheduled is due: {}", f.note));
        }
        if full {
            let workers: Vec<(Thread, Option<String>, i64)> = st
                .store
                .threads(Some(&p.id))
                .unwrap_or_default()
                .into_iter()
                .filter(|t| t.kind == "worker" && t.status != "done" && !(t.cloud && t.backend == "codex"))
                .map(|t| {
                    let last_item = st.store.items(&t.id, None).ok().and_then(|i| i.last().map(|i| i.created_at)).unwrap_or(0);
                    let last = last_item.max(t.updated_at.unwrap_or(0));
                    let d = super::delivery_of(&t).and_then(|d| d.summary());
                    (t, d, last)
                })
                .collect();
            // A web session has no reply stream. Report newly verified pushes without inferring completion.
            for (t, _, _) in &workers {
                if s.github_enabled && t.status == "cloud_pending" && super::claude_cloud::applies(t) {
                    if let Ok(Some(head)) = super::claude_cloud::delivery(st, &p, t).await {
                        if first_time(&t.id, &head) {
                            let text = format!("[Council] Claude web thread {} pushed {} at {head}. This may be a checkpoint. Confirm completion on Claude before review.", t.number, t.branch.as_deref().unwrap_or_default());
                            super::note(st, sink, &t.id, &text);
                            notes.push(text);
                        }
                    }
                }
            }
            for (thread, key, text) in findings(&workers, now, s.stall_minutes) {
                if first_time(&thread, &key) {
                    notes.push(text);
                }
            }
        }
        for n in notes {
            coordinator::note(st, sink, &p.id, n).await;
        }
        // Wake a coordinator that isn't running when notes are waiting for it (only one the user has
        // already used, so a project nobody talks to never starts spending usage).
        if full || st.pending_notes.lock().map(|m| m.get(&p.id).is_some_and(|v| !v.is_empty())).unwrap_or(false) {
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
    fn cloud_silence_separates_busy_rejection_and_local_observation() {
        let start = 1_000_000;
        let now = start + 65 * 60_000;
        let mut m = crate::store::CloudMonitor {
            since: start, last_busy: Some(now), last_check: Some(now), passive: true,
            ..Default::default()
        };
        let text = cloud_silence(&m, 4, now);
        assert!(text.contains("progress unknown") && text.contains("65 minutes of observation"));
        assert!(text.contains("busy rejection") && text.contains("connectivity unknown"));
        m.last_activity = Some(start);
        assert!(cloud_silence(&m, 4, now).starts_with("No new cloud progress observed for 65 minutes."));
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
        assert!(first_time("x", "k1"));
        assert!(!first_time("x", "k1"), "once per state");
        assert!(first_time("x", "k2"), "again when it changes");
    }
}
