//! Every 30 seconds Council checks follow-ups and, when enabled, the global worker queue.
//! Every few minutes (Settings → Workers), Council also looks at each project
//! with a coordinator. It needs no model for that. It only wakes the coordinator when there is
//! something to say:
//! * a running worker (or one whose CLI never got going) has made no progress for the stall time;
//! * a worker that has stopped has work that isn't on GitHub (uncommitted changes, unpushed commits);
//! * a follow-up the coordinator scheduled is due;
//! * notes are waiting while the coordinator isn't running (e.g. a worker finished after a restart).
//! Each stall or delivery state is reported once, until it changes.

use super::{coordinator, delivery_notices, steps, Thread};
use crate::chats::Sink;
use crate::optimization::notices;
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
        // A tick can take minutes: its queue pass launches waiting cloud work one by one, and a
        // Claude cloud launch alone can take a few. The clock keeps running meanwhile, so due
        // follow-ups and waiting notes still reach coordinators every 30 seconds.
        let busy = Arc::new(tokio::sync::Mutex::new(()));
        loop {
            tokio::time::sleep(Duration::from_secs(30)).await;
            let sink = st.sink();
            // On its own, so that whatever holds up the rest can't hold up the word about it.
            let (watched, told) = (st.clone(), sink.clone());
            tokio::spawn(async move {
                steps::run(&watched, &told, "stall".into(), PART, |st, sink| Box::pin(async move { super::stall::check(&st, &sink, crate::store::now_ms()).await })).await;
            });
            // So is the coordinator's look at all work.
            super::rounds::tick(&st, &sink, crate::store::now_ms()).await;
            let Ok(running) = busy.clone().try_lock_owned() else {
                deliver_due(&st, &sink, crate::store::now_ms()).await;
                continue;
            };
            let every = st.settings().heartbeat_minutes;
            // Only the slower project housekeeping depends on this interval.
            let full = every > 0 && last.elapsed() >= Duration::from_secs(every as u64 * 60);
            if full {
                last = std::time::Instant::now();
            }
            let st = st.clone();
            tokio::spawn(async move {
                tick(&st, &sink, crate::store::now_ms(), full).await;
                drop(running);
            });
        }
    });
}

/// The part of a tick that must not wait behind its slower passes: hold due follow-ups and wake
/// coordinators that have notes waiting.
pub async fn deliver_due(st: &Arc<AppState>, sink: &Sink, now: i64) {
    let Ok(projects) = st.store.projects() else { return };
    for p in projects.into_iter().filter(|p| !super::pause::is(st, &p.id)) {
        let Ok(Some(coord)) = st.store.seat_thread(&p.id, "coordinator") else { continue };
        for f in st.store.pending_followups(Some(&p.id)).unwrap_or_default().into_iter().filter(|f| f.due_at <= now) {
            coordinator::hold_followup(st, &f);
        }
        let unread = coordinator::settle_summary(st, &coord);
        if unread || notices::pending(st, &p.id) || coordinator::has_notes(st, &p.id) || super::net::cut_off(st, &coord).is_some() {
            wake(st, sink, coord).await;
        }
    }
}

/// How long the rest of a pass waits for one step before it goes on without it (see `steps`).
const STEP: Duration = Duration::from_secs(60);
/// The same for a step that itself goes through many workers, each with its own limit.
const PART: Duration = Duration::from_secs(5 * 60);

/// One waker of a coordinator at a time, whichever path it comes from, so none is started twice.
pub(super) async fn wake(st: &Arc<AppState>, sink: &Sink, coord: Thread) {
    steps::run(st, sink, format!("wake:{}", coord.id), STEP, |st, sink| Box::pin(async move { coordinator::wake(&st, &sink, &coord).await })).await;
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
    format!("{progress}{busy} Provider connectivity {}. Current task status unknown. Passive status checks are unavailable, so Council goes by what the task pushes. Do not send a check-in or relaunch.", status.connectivity)
}

/// Stall findings remain transient. Git observations use the worker journal.
pub fn findings(workers: &[(Thread, i64)], now: i64, stall_minutes: u32) -> Vec<(String, String, String)> {
    let mut out = vec![];
    for (t, last_progress) in workers {
        let idle_for = (now - last_progress) / 60_000;
        if matches!(t.status.as_str(), "working" | "starting") && !t.cloud && idle_for >= stall_minutes as i64 {
            out.push((
                t.id.clone(),
                format!("stall:{last_progress}"),
                format!("[Council] Thread {} \"{}\" has shown no progress for {idle_for} minutes (last: {}). Check it with read_worker; message it, or stop it if it's stuck.", t.number, t.title, t.last_activity.clone().unwrap_or_else(|| "nothing".into())),
            ));
        }
    }
    out
}

fn observe_delivery(st: &AppState, t: &Thread) {
    if !delivery_notices::eligible(t) || !notices::enabled(st) {
        return;
    }
    // An inaccessible worktree is not evidence that a finding has cleared.
    let Ok(Some(info)) = super::checked_delivery(t) else { return };
    let summary = info.summary();
    let snapshot = summary.as_ref().and_then(|_| {
        super::git::git(
            std::path::Path::new(t.worktree_path.as_deref()?),
            &["status", "--porcelain=v2", "--branch", "--no-ahead-behind", "-z"],
        ).ok()
    });
    if let Err(e) = notices::record_delivery(st, t, summary.as_deref(), snapshot.as_deref()) {
        eprintln!("council: couldn't record a delivery observation: {e:#}");
    }
}

pub async fn tick(st: &Arc<AppState>, sink: &Sink, now: i64, full: bool) {
    crate::repeats::settle();
    let s = st.settings();
    // One global pass per enabled tick, even without a seat or pending notes.
    let mut pass = None;
    if s.heartbeat_minutes > 0 {
        pass = steps::run(st, sink, "queue".into(), PART, |st, sink| Box::pin(async move { super::queue::catch_up(&st, &sink).await })).await.flatten();
    }
    // Instructions a restart, crash or exit left unread, and retries that are due.
    steps::run(st, sink, "instructions".into(), PART, |st, sink| Box::pin(async move { super::instructions::reconcile(&st, &sink).await })).await;
    // Picks up handoffs a restart or a lost status event left behind.
    steps::run(st, sink, "handoffs".into(), PART, |st, sink| Box::pin(async move { super::autopilot::reconcile(&st, &sink).await })).await;
    // Reviewed work that has no pull request yet.
    steps::run(st, sink, "publishing".into(), PART, |st, sink| Box::pin(async move { super::auto_publish::run(&st, &sink).await })).await;
    // Unapproved commits that exist only on this computer.
    steps::run(st, sink, "copies".into(), PART, |st, sink| Box::pin(async move { super::work_copy::run(&st, &sink).await })).await;
    // Issues whose worker is gone.
    steps::run(st, sink, "claims".into(), STEP, |st, sink| Box::pin(async move { super::issue_claim::run(&st, &sink).await })).await;
    // Pull requests from before Council cleared them by itself.
    steps::run(st, sink, "clearing".into(), PART, |st, sink| Box::pin(async move { super::clear_sweep::run(&st, &sink).await })).await;
    // Cleared pull requests that the repository's own merge robot leaves behind.
    steps::run(st, sink, "merging".into(), PART, |st, sink| Box::pin(async move { super::merge_keeper::run(&st, &sink).await })).await;
    // New problems that players reported, and workers for them.
    steps::run(st, sink, "reports".into(), PART, |st, sink| Box::pin(async move { super::player_reports::run(&st, &sink).await })).await;
    // Folders of finished workers whose work is merged.
    steps::run(st, sink, "worktrees".into(), PART, |st, sink| Box::pin(async move { super::worktree_cleanup::run(&st, &sink).await })).await;
    // Cards on the plan boards that Council keeps up to date.
    steps::run(st, sink, "plan".into(), PART, |st, _| Box::pin(async move { crate::design::plan::run(&st).await })).await;
    // Workers stopped to save memory: prompt their coordinator once it has recovered.
    steps::run(st, sink, "pauses".into(), STEP, |st, sink| Box::pin(async move { super::resource_pause::check(&st, &sink).await })).await;
    let Ok(projects) = st.store.projects() else { return };
    // Before this tick's wakes, so a wake missed since the last one is visible.
    super::queue_health::sample(st, &projects, now, pass).await;
    for p in projects {
        steps::run(st, sink, format!("project:{}", p.id), PART, |st, sink| Box::pin(async move { visit(&st, &sink, p, now, full).await })).await;
    }
}

/// One project's part of a tick.
async fn visit(st: &Arc<AppState>, sink: &Sink, p: crate::store::Project, now: i64, full: bool) {
    if super::pause::is(st, &p.id) {
        return;
    }
    let s = st.settings();
    {
        let Ok(Some(coord)) = st.store.seat_thread(&p.id, "coordinator") else { return };
        let mut notes: Vec<String> = vec![];
        // A due follow-up is held like any note and marked fired only once the coordinator takes it.
        for f in st.store.pending_followups(Some(&p.id)).unwrap_or_default().into_iter().filter(|f| f.due_at <= now) {
            coordinator::hold_followup(st, &f);
        }
        if full && s.heartbeat_minutes > 0 {
            super::leads::sweep(st, sink, &p.id).await;
            let workers: Vec<(Thread, i64)> = st
                .store
                .threads(Some(&p.id))
                .unwrap_or_default()
                .into_iter()
                .filter(|t| t.kind == "worker" && t.status != "done" && !(t.cloud && t.backend == "codex"))
                .map(|t| {
                    observe_delivery(st, &t);
                    if !matches!(t.status.as_str(), "working" | "starting") || t.cloud {
                        return (t, 0);
                    }
                    let last_item = st.store.last_item_at(&t.id).unwrap_or(0);
                    let last = last_item.max(t.updated_at.unwrap_or(0));
                    (t, last)
                })
                .collect();
            // A web session has no reply stream. Report newly verified pushes; autopilot decides completion.
            for (t, _) in &workers {
                if s.github_enabled && t.status == "cloud_pending" && super::claude_cloud::applies(t) {
                    if let Ok(Some(head)) = super::claude_cloud::delivery(st, &p, t).await {
                        if super::autopilot::announce(&st.store, &t.id, &head).unwrap_or(false) {
                            let text = format!("[Council] Claude web thread {} pushed {} at {head}. {}", t.number, t.branch.as_deref().unwrap_or_default(), super::autopilot::claude_push_note(st));
                            super::note(st, sink, &t.id, &text);
                            // Only news. A lead's workers don't wake the coordinator for it.
                            if super::leads::listening(st, t).is_none() {
                                notes.push(text);
                            }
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
        // One offer for this project, even when follow-ups and a durable
        // page are due together. A rejected offer waits for the next wake.
        for text in notes {
            coordinator::hold_plain(st, &p.id, text);
        }
        // Wake a coordinator that isn't running when notes are waiting for it (only one the user has
        // already used, so a project nobody talks to never starts spending usage).
        let unread = coordinator::settle_summary(st, &coord);
        if unread || notices::pending(st, &p.id) || coordinator::has_notes(st, &p.id) || super::net::cut_off(st, &coord).is_some() {
            wake(st, sink, coord).await;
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
            (th("a", "working", false), now - 25 * 60_000),
            (th("b", "working", false), now - 5 * 60_000),
            (th("c", "working", true), 0),
            (th("d", "idle", false), now),
            // Its CLI never got going, and it holds a slot all the same.
            (th("e", "starting", false), now - 25 * 60_000),
        ];
        let f = findings(&w, now, 20);
        let ids: Vec<(&str, &str)> = f.iter().map(|(i, k, _)| (i.as_str(), k.split(':').next().unwrap())).collect();
        assert_eq!(ids, [("a", "stall"), ("e", "stall")], "cloud workers don't stall");
        for (status, cloud, eligible) in [
            ("idle", false, true), ("failed", false, true), ("usage_limit", false, true),
            ("stopped", false, true), ("working", false, false), ("queued", false, false),
            ("done", false, false), ("idle", true, false),
        ] {
            let mut t = th("worker", status, cloud);
            t.branch = Some("task".into());
            assert_eq!(delivery_notices::eligible(&t), eligible, "{status} cloud={cloud}");
        }
        assert!(f[0].2.contains("no progress for 25 minutes"));
        assert!(first_time("x", "k1"));
        assert!(!first_time("x", "k1"), "once per state");
        assert!(first_time("x", "k2"), "again when it changes");
    }
}
