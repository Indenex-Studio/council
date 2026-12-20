//! Council's heartbeat: every few minutes (Settings → Workers), Council itself looks at each project
//! with a coordinator. It needs no model for that. It only wakes the coordinator when there is
//! something to say:
//! * a running worker has made no progress for the stall time;
//! * a worker that has stopped has work that isn't on GitHub (uncommitted changes, unpushed commits);
//! * a follow-up the coordinator scheduled is due;
//! * notes are waiting while the coordinator isn't running (e.g. a worker finished after a restart).
//! Each stall or delivery state is reported once, until it changes.
//!
//! T208 owns Codex cloud silence warnings and their durable flags. Keep its
//! cloud_silence helper when integrating, and exclude Codex cloud workers here.
//! Local delivery history requires no schema change.

mod delivery;

use super::{coordinator, status, Thread};
use crate::chats::Sink;
use crate::state::AppState;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

struct Reports {
    delivery: delivery::History,
    // Stalls and verified web pushes retain their independent, per-session behavior.
    transient: HashMap<String, String>,
}

impl Reports {
    fn open(data: &Path, project: &str) -> Self {
        Self { delivery: delivery::History::open(data, project), transient: HashMap::new() }
    }

    fn first_time(&mut self, thread: &str, key: &str) -> bool {
        if self.transient.get(thread).is_some_and(|last| last == key) {
            return false;
        }
        self.transient.insert(thread.into(), key.into());
        true
    }

    fn local_notes(&mut self, findings: Vec<Finding<'_>>, snapshot: impl Fn(&Thread) -> Option<String>) -> Vec<String> {
        let mut notes = Vec::new();
        let mut fresh = Vec::new();
        for finding in findings {
            match finding {
                Finding::Stall(t, last, text) => {
                    if self.first_time(&t.id, &format!("stall:{last}")) {
                        notes.push(text);
                    }
                }
                Finding::Delivery(t, summary) => {
                    let branch = t.branch.as_deref().unwrap_or_default();
                    if self.delivery.changed(&t.id, branch, summary, snapshot(t).as_deref()) {
                        fresh.push(format!("T{} ({}): {summary}", t.number, t.status));
                    }
                }
            }
        }
        if !fresh.is_empty() {
            let workers = if fresh.len() == 1 { "worker" } else { "workers" };
            notes.push(format!(
                "[Council] New or changed unpublished work on {} {workers}.\n{}\nCheck list_workers and review the affected work. Only contact the user if a decision is needed.",
                fresh.len(), fresh.join("\n")
            ));
        }
        notes
    }
}

// Porcelain v2 includes the branch HEAD even when the unpushed count hasn't
// changed. No fetch, diff contents or timestamps enter the fingerprint.
fn git_snapshot(t: &Thread) -> Option<String> {
    let wt = Path::new(t.worktree_path.as_deref()?);
    super::git::git(wt, &["status", "--porcelain=v2", "--branch", "--no-ahead-behind", "-z"]).ok()
}

pub(super) enum Finding<'a> {
    Stall(&'a Thread, i64, String),
    Delivery(&'a Thread, &'a str),
}

fn can_report_delivery(t: &Thread) -> bool {
    !t.cloud && !status::RUNNING.contains(&t.status.as_str()) && !matches!(t.status.as_str(), "queued" | "done")
}

pub fn start(st: Arc<AppState>) {
    tokio::spawn(async move {
        let mut reports = HashMap::new();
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
            tick_with(&st, &sink, crate::store::now_ms(), full, &mut reports).await;
        }
    });
}

/// The notes this heartbeat has for one project's coordinator (pure, for tests).
pub(super) fn findings(workers: &[(Thread, Option<String>, i64)], now: i64, stall_minutes: u32) -> Vec<Finding<'_>> {
    let mut out = vec![];
    for (t, delivery, last_progress) in workers {
        let idle_for = (now - last_progress) / 60_000;
        if t.status == "working" && !t.cloud && idle_for >= stall_minutes as i64 {
            out.push(Finding::Stall(
                t,
                *last_progress,
                format!("[Council] Thread {} \"{}\" has shown no progress for {idle_for} minutes (last: {}). Check it with read_worker; message it, or stop it if it's stuck.", t.number, t.title, t.last_activity.clone().unwrap_or_else(|| "nothing".into())),
            ));
        }
        if let Some(d) = delivery {
            if can_report_delivery(t) {
                out.push(Finding::Delivery(t, d));
            }
        }
    }
    out
}

#[cfg(test)]
pub async fn tick(st: &Arc<AppState>, sink: &Sink, now: i64, full: bool) {
    tick_with(st, sink, now, full, &mut HashMap::new()).await;
}

async fn tick_with(st: &Arc<AppState>, sink: &Sink, now: i64, full: bool, reports: &mut HashMap<String, Reports>) {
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
            let report = reports.entry(p.id.clone()).or_insert_with(|| Reports::open(&st.paths.data, &p.id));
            let workers: Vec<(Thread, Option<String>, i64)> = st
                .store
                .threads(Some(&p.id))
                .unwrap_or_default()
                .into_iter()
                .filter(|t| t.kind == "worker" && t.status != "done" && !(t.cloud && t.backend == "codex"))
                .map(|t| {
                    let mut last = t.updated_at.unwrap_or(0);
                    if !t.cloud && t.status == "working" {
                        let last_item = st.store.items(&t.id, None).ok().and_then(|i| i.last().map(|i| i.created_at)).unwrap_or(0);
                        last = last.max(last_item);
                    }
                    let mut d = None;
                    if can_report_delivery(&t) {
                        if let Ok(Some(info)) = super::checked_delivery(&t) {
                            d = info.summary();
                            if d.is_none() {
                                report.delivery.resolved(&t.id);
                            }
                        }
                    }
                    (t, d, last)
                })
                .collect();
            // A web session has no reply stream. Report newly verified pushes without inferring completion.
            for (t, _, _) in &workers {
                if s.github_enabled && t.status == "cloud_pending" && super::claude_cloud::applies(t) {
                    if let Ok(Some(head)) = super::claude_cloud::delivery(st, &p, t).await {
                        if report.first_time(&t.id, &head) {
                            let text = format!("[Council] Claude web thread {} pushed {} at {head}. This may be a checkpoint. Confirm completion on Claude before review.", t.number, t.branch.as_deref().unwrap_or_default());
                            super::note(st, sink, &t.id, &text);
                            notes.push(text);
                        }
                    }
                }
            }
            notes.extend(report.local_notes(findings(&workers, now, s.stall_minutes), git_snapshot));
        }
        for n in notes {
            coordinator::note(st, sink, &p.id, n).await;
        }
        // Include pending approvals, failures and other notes from outside this tick.
        let pending = || st.pending_notes.lock().unwrap_or_else(|p| p.into_inner()).get(&p.id).is_some_and(|v| !v.is_empty());
        if pending() {
            coordinator::wake(st, sink, &coord).await;
        }
        // A busy seat or a failed start leaves notes in a volatile queue.
        // Deduplicate in memory until the queue drains, even on a short tick.
        if !pending() {
            if let Some(report) = reports.get_mut(&p.id) {
                let _ = report.delivery.save();
            }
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
    fn stalls_and_unpublished_work() {
        let now = 100 * 60_000;
        let mut w = vec![
            (th("a", "working", false), None, now - 25 * 60_000),
            (th("b", "working", false), None, now - 5 * 60_000),
            (th("c", "working", true), None, 0),
            (th("d", "idle", false), Some("1 commit, branch never pushed".to_string()), now),
            (th("e", "working", false), Some("uncommitted changes".to_string()), now),
            (th("f", "waiting_for_you", false), Some("approval".into()), 0),
            (th("g", "queued", false), Some("queued".into()), 0),
            (th("h", "done", false), Some("done".into()), 0),
        ];
        let dir = tempfile::tempdir().unwrap();
        let mut reports = Reports::open(dir.path(), "demo");
        let notes = reports.local_notes(findings(&w, now, 20), |_| Some("head".into()));
        assert_eq!(notes.len(), 2);
        assert!(notes[0].contains("no progress for 25 minutes"));
        assert!(notes[1].contains("1 commit, branch never pushed"));
        assert_eq!(notes[1].matches("T1 (").count(), 1);
        assert!(reports.local_notes(findings(&w, now + 60_000, 20), |_| Some("head".into())).is_empty());
        w[0].2 += 60_000;
        let next = reports.local_notes(findings(&w, now, 20), |_| Some("head".into()));
        assert_eq!(next.len(), 1);
        assert!(next[0].contains("no progress for 24 minutes"));
    }

    #[test]
    fn six_stopped_workers_one_note_then_only_changes_across_restarts() {
        let data = tempfile::tempdir().unwrap();
        let open = || Reports::open(data.path(), "project");
        let mut workers = Vec::new();
        for n in 1..=6 {
            let mut t = th(&format!("id-{n}"), "stopped", false);
            t.number = n;
            t.branch = Some(format!("task/{n}"));
            workers.push((t, Some("uncommitted changes".to_string()), 0));
        }
        let snapshot = |_: &Thread| Some("head-a".to_string());
        let mut first = open();
        let notes = first.local_notes(findings(&workers, 0, 20), snapshot);
        assert_eq!(notes.len(), 1);
        assert!(notes[0].contains("6 workers") && notes[0].contains("list_workers"));
        for n in 1..=6 {
            assert_eq!(notes[0].matches(&format!("T{n} (stopped)")).count(), 1);
        }
        first.delivery.save().unwrap();
        drop(first);

        let mut restarted = open();
        workers.reverse();
        workers[0].0.status = "idle".into();
        workers[0].0.updated_at = Some(400);
        assert!(restarted.local_notes(findings(&workers, 500, 20), snapshot).is_empty());

        workers[0].1 = Some("1 commit not pushed".into());
        let mut new = th("id-7", "stopped", false);
        new.number = 7;
        workers.push((new, Some("uncommitted changes".into()), 0));
        let changed = restarted.local_notes(findings(&workers, 600, 20), snapshot);
        assert_eq!(changed.len(), 1);
        assert!(changed[0].contains("2 workers") && changed[0].contains("T6 (idle)") && changed[0].contains("T7 (stopped)"));
        assert!(!changed[0].contains("T1 ("));
        restarted.delivery.save().unwrap();
        assert!(open().local_notes(findings(&workers, 700, 20), snapshot).is_empty());
    }

    #[tokio::test]
    async fn pending_failures_approvals_and_due_followups_survive_a_quiet_tick() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::store::Store::in_memory().unwrap();
        let p = store.create_project(&crate::store::ProjectInput { name: "P".into(), short: "p".into(), ..Default::default() }).unwrap();
        // No session, so wake must leave all notes queued without launching a CLI.
        store.create_thread_kind(&p.id, "Seat", "task", "claude", "a", None, "read_only", "user", "coordinator").unwrap();
        let paths = crate::paths::Paths::under(dir.path());
        let st = Arc::new(AppState::new(paths, store, Default::default()));
        let sink = st.sink();
        let mut reports = HashMap::new();
        st.pending_notes.lock().unwrap().insert(p.id.clone(), vec!["failed".into(), "approval".into()]);
        st.store.add_followup(&p.id, 10, "check CI").unwrap();
        tick_with(&st, &sink, 9, true, &mut reports).await;
        tick_with(&st, &sink, 10, false, &mut reports).await;
        tick_with(&st, &sink, 11, true, &mut reports).await;
        assert_eq!(st.pending_notes.lock().unwrap()[&p.id], ["failed", "approval", "[Council] Follow-up you scheduled is due: check CI"]);
        assert!(st.store.pending_followups(Some(&p.id)).unwrap().is_empty());
    }
}
