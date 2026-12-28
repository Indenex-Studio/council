//! Workers stopped to relieve memory or swap pressure, and one prompt to resume them once it clears.
//!
//! A coordinator that runs this computer short of memory stops idle workers (`stop_worker`). Nothing
//! used to bring them back: the coordinator had no signal that memory had recovered, so stopped
//! work sat until someone noticed. Council remembers such a stop (the coordinator says
//! `reason: "resources"`, or memory was under pressure at the time) and, once memory and swap
//! recover, tells the coordinator once which of those workers are still stopped.
//!
//! Only a note: resuming many workers at once could bring the pressure straight back, and the
//! coordinator knows which ones are worth resuming first. A worker resumed (or stopped again)
//! meanwhile runs under a new generation and is left out.

use super::Thread;
use crate::chats::Sink;
use crate::state::AppState;
use anyhow::Result;
use rusqlite::params;
use std::sync::Arc;

/// Memory as `/proc/meminfo` and `/proc/pressure/memory` report it. Sizes in KiB.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Memory {
    pub total: u64,
    pub available: u64,
    pub swap_total: u64,
    pub swap_free: u64,
    /// PSI `some avg10`, percent, when the kernel reports it.
    pub stall: Option<f64>,
}

impl Memory {
    /// Parse the two files' text. None without a usable MemTotal and MemAvailable.
    pub fn parse(meminfo: &str, psi: Option<&str>) -> Option<Self> {
        let kib = |key: &str| -> Option<u64> {
            meminfo.lines().find_map(|l| l.strip_prefix(key)).and_then(|v| v.split_whitespace().next()).and_then(|v| v.parse().ok())
        };
        let total = kib("MemTotal:").filter(|t| *t > 0)?;
        let available = kib("MemAvailable:")?.min(total);
        let swap_total = kib("SwapTotal:").unwrap_or(0);
        let swap_free = kib("SwapFree:").unwrap_or(0).min(swap_total);
        let stall = psi.and_then(|p| {
            p.lines().find(|l| l.starts_with("some ")).and_then(|l| l.split_whitespace().find_map(|w| w.strip_prefix("avg10="))).and_then(|v| v.parse().ok())
        });
        Some(Self { total, available, swap_total, swap_free, stall })
    }

    /// This computer, now. None where it can't be read (not Linux, or no /proc).
    pub fn read() -> Option<Self> {
        let meminfo = std::fs::read_to_string("/proc/meminfo").ok()?;
        let psi = std::fs::read_to_string("/proc/pressure/memory").ok();
        Self::parse(&meminfo, psi.as_deref())
    }

    fn swap_free_pct(&self) -> Option<u64> {
        (self.swap_total > 0).then(|| self.swap_free * 100 / self.swap_total)
    }

    /// Short of memory: little available, swap mostly used, or tasks stalling on memory.
    pub fn under_pressure(&self) -> bool {
        self.available * 100 < self.total * 10 || self.swap_free_pct().is_some_and(|p| p < 25) || self.stall.is_some_and(|s| s >= 20.0)
    }

    /// Clearly recovered. Stricter than the opposite of `under_pressure`, so a computer hovering at
    /// the edge doesn't report a recovery that is gone a minute later.
    pub fn recovered(&self) -> bool {
        self.available * 100 >= self.total * 20 && self.swap_free_pct().is_none_or(|p| p >= 50) && self.stall.is_none_or(|s| s < 10.0)
    }

    fn describe(&self) -> String {
        let gib = |k: u64| format!("{:.1} GB", k as f64 / 1_048_576.0);
        let mut s = format!("{} of {} memory available", gib(self.available), gib(self.total));
        if self.swap_total > 0 {
            s.push_str(&format!(", {} of {} swap free", gib(self.swap_free), gib(self.swap_total)));
        }
        s
    }
}

/// A recovery only counts this long after the stop: stopping workers frees memory by itself, and a
/// prompt right away would have the coordinator resume what it just stopped.
#[cfg(not(test))]
const SETTLE_MS: i64 = 5 * 60_000;
#[cfg(test)]
const SETTLE_MS: i64 = 0;

/// Did the coordinator say it stopped the worker for resources?
pub fn is_resource_reason(reason: &str) -> bool {
    reason
        .split(|c: char| !c.is_ascii_alphanumeric())
        .map(|w| w.to_ascii_lowercase())
        .any(|w| ["resource", "resources", "memory", "swap", "ram", "oom"].contains(&w.as_str()))
}

fn init(c: &rusqlite::Connection) -> Result<()> {
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS resource_pauses(
            thread_id TEXT PRIMARY KEY, project_id TEXT NOT NULL, generation INTEGER NOT NULL, stopped_at INTEGER NOT NULL)",
    )?;
    Ok(())
}

/// A worker on this computer was just stopped. Remember it when that was for resources (said so, or memory is
/// short right now). Returns whether it was remembered.
pub fn stopped(st: &AppState, t: &Thread, for_resources: bool) -> bool {
    stopped_with(st, t, for_resources, Memory::read())
}

pub(crate) fn stopped_with(st: &AppState, t: &Thread, for_resources: bool, now: Option<Memory>) -> bool {
    // This computer's memory says nothing about a worker on another one.
    if super::computers::Places::read(st).of(t) != super::computers::Place::Here {
        return false;
    }
    if t.kind != "worker" || !(for_resources || now.is_some_and(|m| m.under_pressure())) {
        return false;
    }
    let c = st.store.conn();
    let saved = init(&c).and_then(|_| {
        c.execute(
            "INSERT OR REPLACE INTO resource_pauses(thread_id,project_id,generation,stopped_at) VALUES(?1,?2,?3,?4)",
            params![t.id, t.project_id, t.generation, crate::store::now_ms()],
        )?;
        Ok(())
    });
    if let Err(e) = &saved {
        eprintln!("council: couldn't remember a worker stopped for resources: {e:#}");
    }
    saved.is_ok()
}

/// Heartbeat: once memory has recovered, prompt each coordinator once about its workers that are
/// still stopped for resources.
pub async fn check(st: &Arc<AppState>, sink: &Sink) {
    if has_pauses(st) {
        check_with(st, sink, Memory::read()).await;
    }
}

fn has_pauses(st: &AppState) -> bool {
    let c = st.store.conn();
    init(&c).is_ok() && c.query_row("SELECT EXISTS(SELECT 1 FROM resource_pauses)", [], |r| r.get::<_, bool>(0)).unwrap_or(false)
}

pub(crate) async fn check_with(st: &Arc<AppState>, sink: &Sink, now: Option<Memory>) {
    let Some(mem) = now.filter(|m| m.recovered()) else { return };
    let rows: Vec<(String, String, i64)> = {
        let c = st.store.conn();
        if init(&c).is_err() {
            return;
        }
        let settled = crate::store::now_ms() - SETTLE_MS;
        let Ok(mut q) = c.prepare("SELECT thread_id, project_id, generation FROM resource_pauses WHERE stopped_at <= ?1 ORDER BY stopped_at") else { return };
        let Ok(rows) = q.query_map([settled], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))) else { return };
        rows.filter_map(|r| r.ok()).collect()
    };
    let mut by_project: Vec<(String, Vec<Thread>)> = vec![];
    // Rows this pass settles: reported, or whose stop is over (resumed, restarted or deleted).
    let mut done: Vec<(String, i64)> = vec![];
    for (thread_id, project_id, generation) in &rows {
        let Ok(t) = st.store.thread(thread_id) else {
            done.push((thread_id.clone(), *generation));
            continue;
        };
        if t.generation != *generation {
            done.push((thread_id.clone(), *generation));
            continue;
        }
        // Still on its way to "stopped": look again next time.
        if t.status != "stopped" {
            if super::status::RUNNING.contains(&t.status.as_str()) || t.status == "idle" {
                continue;
            }
            done.push((thread_id.clone(), *generation));
            continue;
        }
        done.push((thread_id.clone(), *generation));
        match by_project.iter_mut().find(|(p, _)| p == project_id) {
            Some((_, list)) => list.push(t),
            None => by_project.push((project_id.clone(), vec![t])),
        }
    }
    // Each recorded stop is reported at most once.
    {
        let c = st.store.conn();
        for (thread_id, generation) in &done {
            let _ = c.execute("DELETE FROM resource_pauses WHERE thread_id=?1 AND generation=?2", params![thread_id, generation]);
        }
    }
    for (project_id, workers) in by_project {
        super::coordinator::note(st, sink, &project_id, prompt(&mem, &workers)).await;
    }
}

fn prompt(mem: &Memory, workers: &[Thread]) -> String {
    let list = workers
        .iter()
        .map(|t| {
            let left = super::delivery_of(t).and_then(|d| d.summary()).map(|s| format!(" ({s})")).unwrap_or_default();
            format!("thread {} \"{}\"{left}", t.number, t.title)
        })
        .collect::<Vec<_>>()
        .join("; ");
    format!(
        "[Council] Memory has recovered ({}). {} worker{} you stopped to save resources {} still stopped: {list}. Resume the ones whose work isn't finished with message_worker (Council starts them within the worker limit), and leave any you stopped for another reason.",
        mem.describe(),
        workers.len(),
        if workers.len() == 1 { "" } else { "s" },
        if workers.len() == 1 { "is" } else { "are" },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1_048_576;

    fn mem(available_gib: u64, swap_free_gib: u64) -> Memory {
        Memory { total: 32 * GIB, available: available_gib * GIB, swap_total: 16 * GIB, swap_free: swap_free_gib * GIB, stall: Some(0.0) }
    }

    #[test]
    fn reads_meminfo_and_psi() {
        let meminfo = "MemTotal:       32000000 kB\nMemFree:  100 kB\nMemAvailable:   8000000 kB\nSwapTotal:      16000000 kB\nSwapFree:              4 kB\n";
        let psi = "some avg10=31.50 avg60=20.00 avg300=5.00 total=1\nfull avg10=3.00 avg60=1.00 avg300=0.00 total=1\n";
        let m = Memory::parse(meminfo, Some(psi)).unwrap();
        assert_eq!((m.total, m.available, m.swap_total, m.swap_free, m.stall), (32_000_000, 8_000_000, 16_000_000, 4, Some(31.5)));
        assert!(m.under_pressure() && !m.recovered());
        assert!(Memory::parse("MemFree: 1 kB\n", None).is_none());
        let no_swap = Memory::parse("MemTotal: 100 kB\nMemAvailable: 50 kB\n", None).unwrap();
        assert!(no_swap.recovered() && !no_swap.under_pressure());
    }

    #[test]
    fn pressure_and_recovery_leave_a_gap() {
        // The live case: swap down to 4 KiB.
        assert!(Memory { swap_free: 4, ..mem(10, 0) }.under_pressure());
        assert!(mem(1, 12).under_pressure(), "under 10% available");
        assert!(Memory { stall: Some(25.0), ..mem(10, 12) }.under_pressure());
        // Between the two thresholds: neither.
        let edge = mem(10, 6);
        assert!(!edge.under_pressure() && !edge.recovered());
        assert!(mem(10, 12).recovered());
        assert!(!Memory { stall: Some(12.0), ..mem(10, 12) }.recovered());
    }

    #[test]
    fn resource_reasons() {
        for r in ["resources", "Swap pressure", "low memory", "free RAM", "OOM risk"] {
            assert!(is_resource_reason(r), "{r}");
        }
        for r in ["done", "wrong approach", "user asked", "bad parameters", "reprogram it", "time pressure"] {
            assert!(!is_resource_reason(r), "{r}");
        }
    }

    /// A local worker in its own worktree, with a live (fake) process so `stop_worker` reaches it.
    async fn worker(st: &Arc<AppState>, project: &crate::store::Project, title: &str) -> (Thread, std::path::PathBuf, tokio::sync::mpsc::UnboundedReceiver<super::super::worker::Cmd>) {
        let repo = std::path::PathBuf::from(project.repo_path.clone().unwrap());
        let t = st.store.create_thread(&project.id, title, "task", "claude", "a", None, "edit_in_worktree", "user").unwrap();
        let branch = format!("claude/dm-t{}", t.number);
        let wt = repo.parent().unwrap().join("wts").join(&t.id);
        super::super::git::add_worktree(&repo, &wt, &branch, "main").unwrap();
        st.store.conn().execute(
            "UPDATE threads SET worktree_path=?2, branch=?3, base='main' WHERE id=?1",
            params![t.id, wt.to_string_lossy(), branch],
        ).unwrap();
        let t = st.store.begin_local_run(&t.id, "a", t.generation).unwrap();
        st.store.set_run_status(&t.id, t.generation, "idle", None).unwrap();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        st.workers.lock().await.insert(t.id.clone(), super::super::worker::Registration::fixture(t.generation, tx));
        (st.store.thread(&t.id).unwrap(), wt, rx)
    }

    async fn stop(st: &Arc<AppState>, project: &str, args: serde_json::Value) -> Result<String> {
        let grant = crate::mcp::Grant { owner: crate::mcp::Owner::Coordinator, project_id: project.into(), thread_id: "coordinator".into() };
        crate::mcp::tools::call(st, &grant, "stop_worker", &args).await
    }

    #[tokio::test]
    async fn stop_worker_protects_uncommitted_work_but_not_tooling_files() {
        let (_tmp, st, _sink, _, p) = super::super::tests::setup(true);
        let (t, wt, mut rx) = worker(&st, &p, "Parser").await;
        std::fs::write(wt.join("parser.rs"), "fn parse() {}\n").unwrap();
        let err = stop(&st, &p.id, serde_json::json!({"id": t.id})).await.unwrap_err().to_string();
        assert!(err.contains("Not stopped") && err.contains("uncommitted changes") && err.contains("force true"), "{err}");
        assert!(rx.try_recv().is_err(), "nothing was stopped");
        let out = stop(&st, &p.id, serde_json::json!({"id": t.id, "force": true})).await.unwrap();
        assert!(out.contains("Not on GitHub yet: uncommitted changes"), "{out}");
        assert!(matches!(rx.try_recv(), Ok(super::super::worker::Cmd::Stop)));
        assert!(wt.join("parser.rs").exists(), "the changes stay in the worktree");

        // Only Council's and the agents' own files: a clean stop.
        let (t, wt, mut rx) = worker(&st, &p, "Docs").await;
        std::fs::write(wt.join("AGENTS.md"), "rules\n").unwrap();
        std::fs::create_dir_all(wt.join(".codex")).unwrap();
        std::fs::write(wt.join(".codex/config.toml"), "x\n").unwrap();
        let out = stop(&st, &p.id, serde_json::json!({"id": t.id})).await.unwrap();
        assert!(!out.contains("Not on GitHub"), "{out}");
        assert!(matches!(rx.try_recv(), Ok(super::super::worker::Cmd::Stop)));

        // A worktree Council can't check is not taken for a clean one.
        let (t, wt, mut rx) = worker(&st, &p, "Gone").await;
        std::fs::remove_dir_all(&wt).unwrap();
        let err = stop(&st, &p.id, serde_json::json!({"id": t.id})).await.unwrap_err().to_string();
        assert!(err.contains("couldn't check") && err.contains("force true"), "{err}");
        assert!(rx.try_recv().is_err());
        stop(&st, &p.id, serde_json::json!({"id": t.id, "force": true})).await.unwrap();
        assert!(matches!(rx.try_recv(), Ok(super::super::worker::Cmd::Stop)));
    }

    #[tokio::test]
    async fn workers_stopped_for_resources_are_offered_back_once_memory_recovers() {
        let (_tmp, st, sink, _, p) = super::super::tests::setup(true);
        // The coordinator is busy, so its notes are held where the test can read them.
        let acct = st.store.accounts().unwrap()[0].id.clone();
        let c = st.store.create_thread_kind(&p.id, "Coordinator", "chat", "claude", &acct, None, "read_only", "user", "coordinator").unwrap();
        st.store.set_thread_status(&c.id, "working", None).unwrap();
        let (a, _, _rx_a) = worker(&st, &p, "Parser").await;
        let (b, _, _rx_b) = worker(&st, &p, "Docs").await;
        let (c, _, _rx_c) = worker(&st, &p, "CLI").await;
        let (d, _, _rx_d) = worker(&st, &p, "Done").await;
        // Its stop was sent but it hasn't exited yet.
        let (e, _, _rx_e) = worker(&st, &p, "Exiting").await;
        assert!(stopped_with(&st, &e, true, None));
        let out = stop(&st, &p.id, serde_json::json!({"id": a.id, "reason": "swap pressure"})).await.unwrap();
        assert!(out.contains("Stopped for resources"), "{out}");
        // Not said, but memory was short when it stopped.
        let short = Memory { swap_free: 4, ..mem(10, 0) };
        assert!(stopped_with(&st, &b, false, Some(short)));
        // Stopped for another reason with plenty of memory: not remembered.
        assert!(!stopped_with(&st, &c, false, Some(mem(10, 12))));
        // Resumed meanwhile: a new run, so it is left out.
        assert!(stopped_with(&st, &d, true, None));
        for t in [&a, &b, &c] {
            st.store.set_run_status(&t.id, t.generation, "stopped", None).unwrap();
        }
        st.store.begin_local_run(&d.id, "a", d.generation).unwrap();
        let held = |st: &AppState| st.pending_notes.lock().unwrap().get(&p.id).map(|v| v.iter().map(|n| n.text().to_string()).collect::<Vec<_>>()).unwrap_or_default();

        // Still under pressure: nothing yet, and nothing forgotten.
        check_with(&st, &sink, Some(short)).await;
        check_with(&st, &sink, Some(mem(10, 6))).await;
        check_with(&st, &sink, None).await;
        assert!(held(&st).is_empty() && has_pauses(&st));

        check_with(&st, &sink, Some(mem(10, 12))).await;
        let notes = held(&st);
        assert_eq!(notes.len(), 1, "{notes:?}");
        let n = &notes[0];
        assert!(n.starts_with("[Council] Memory has recovered (10.0 GB of 32.0 GB memory available, 12.0 GB of 16.0 GB swap free). 2 workers"), "{n}");
        assert!(n.contains(&format!("thread {} \"Parser\"", a.number)) && n.contains(&format!("thread {} \"Docs\"", b.number)), "{n}");
        assert!(!n.contains("\"CLI\"") && !n.contains("\"Done\""), "{n}");
        assert!(n.contains("message_worker"), "{n}");
        assert!(!n.contains("\"Exiting\""), "{n}");
        // Reported once; the one still exiting is kept and reported once it has stopped.
        check_with(&st, &sink, Some(mem(10, 12))).await;
        assert_eq!(held(&st).len(), 1);
        assert!(has_pauses(&st));
        st.store.set_run_status(&e.id, e.generation, "stopped", None).unwrap();
        check_with(&st, &sink, Some(mem(10, 12))).await;
        let notes = held(&st);
        assert_eq!(notes.len(), 2, "{notes:?}");
        assert!(notes[1].contains("1 worker you stopped to save resources is still stopped") && notes[1].contains("\"Exiting\""), "{notes:?}");
        assert!(!has_pauses(&st));
    }
}
