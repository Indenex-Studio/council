//! Background work yields to the person at the computer.
//!
//! Workers, everything they start (their own builds, tests and MCP servers) and
//! verification runs share this computer with Council's own window and the
//! desktop. Left at normal priority, a few workers compiling at once took every
//! core and made the window and the desktop stutter. So:
//!
//! - **Lower priority.** Local worker CLIs start at nice +10 and verification
//!   runs at +10 (light lane) or +15 (heavy lane), all in the lowest
//!   best-effort I/O class. Children inherit both, so a worker's `cargo build`
//!   is lowered too. Idle cores are still used in full: nice only decides who
//!   goes first when the CPU is contended. `COUNCIL_WORKER_NICE` and
//!   `COUNCIL_VERIFY_NICE` (the heavy lane's; the light lane uses the lower of
//!   it and the worker value) change the values; 0 turns lowering off.
//! - **Fewer compiler jobs per worker.** Workers get `CARGO_BUILD_JOBS` set to
//!   half the cores unless it is already set, so several workers building at
//!   once don't each start a compiler per core (`COUNCIL_BUILD_JOBS` overrides).
//! - **Staggered starts.** A worker start brings up the CLI and every
//!   configured MCP server at once. Starts are spaced at least
//!   `COUNCIL_SPAWN_GAP_MS` (default 1500) apart, so a batch of launches is a
//!   ramp instead of a spike. Coordinators and chats are never delayed.

use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const WORKER_NICE: i32 = 10;
pub const VERIFY_HEAVY_NICE: i32 = 15;
#[cfg(not(test))]
pub const SPAWN_GAP: Duration = Duration::from_millis(1500);
/// Tests start many short-lived fake workers; spacing them only slows the suite.
#[cfg(test)]
pub const SPAWN_GAP: Duration = Duration::ZERO;

fn env_num<T: std::str::FromStr>(key: &str) -> Option<T> {
    std::env::var(key).ok().and_then(|v| v.trim().parse().ok())
}

/// How much to lower a local worker CLI (and everything it starts).
pub fn worker_nice() -> i32 {
    env_num("COUNCIL_WORKER_NICE").unwrap_or(WORKER_NICE).clamp(0, 19)
}

/// How much to lower a verification run: heavy (compilers) more than light.
pub fn verify_nice(heavy: bool) -> i32 {
    let h = env_num("COUNCIL_VERIFY_NICE").unwrap_or(VERIFY_HEAVY_NICE).clamp(0, 19);
    if heavy { h } else { h.min(worker_nice()) }
}

/// Compiler jobs for one worker's builds: half the cores, at least one.
pub fn build_jobs() -> usize {
    env_num::<usize>("COUNCIL_BUILD_JOBS").filter(|n| *n > 0).unwrap_or_else(|| {
        let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2);
        (cores / 2).max(1)
    })
}

/// Environment a worker gets so its own builds leave room for others. Only
/// variables not already set in Council's environment, so a person's own
/// choice wins.
pub fn worker_env() -> Vec<(String, String)> {
    let mut v = vec![];
    if std::env::var_os("CARGO_BUILD_JOBS").is_none() {
        v.push(("CARGO_BUILD_JOBS".to_string(), build_jobs().to_string()));
    }
    v
}

/// Start the process `nice` steps below Council and in the lowest best-effort
/// I/O class. Does nothing for 0. Failures are ignored: priority is a courtesy,
/// never a reason not to start.
pub fn lower(c: &mut tokio::process::Command, nice: i32) {
    if nice <= 0 {
        return;
    }
    // SAFETY: the closure runs in the forked child before exec and only makes
    // async-signal-safe syscalls (nice, ioprio_set); it allocates nothing.
    unsafe {
        c.pre_exec(move || {
            lower_self(nice);
            Ok(())
        });
    }
}

/// Lower the calling process (or the forked child, from `pre_exec`).
fn lower_self(nice: i32) {
    // SAFETY: plain syscalls on the calling process.
    unsafe {
        // Relative to the current value, so a Council started at low priority stays lower.
        libc::nice(nice);
        #[cfg(target_os = "linux")]
        {
            const IOPRIO_WHO_PROCESS: libc::c_int = 1;
            const IOPRIO_CLASS_BE: libc::c_int = 2;
            const IOPRIO_CLASS_SHIFT: libc::c_int = 13;
            libc::syscall(libc::SYS_ioprio_set, IOPRIO_WHO_PROCESS, 0, (IOPRIO_CLASS_BE << IOPRIO_CLASS_SHIFT) | 7);
        }
    }
}

static LAST_SPAWN: Mutex<Option<Instant>> = Mutex::new(None);

/// Wait for this start's turn: starts are at least the gap apart. The slot is
/// claimed before waiting, so concurrent callers queue up one gap after another.
pub async fn stagger() {
    let gap = env_num::<u64>("COUNCIL_SPAWN_GAP_MS").map(|ms| Duration::from_millis(ms.min(60_000))).unwrap_or(SPAWN_GAP);
    if let Some(wait) = claim(&LAST_SPAWN, Instant::now(), gap) {
        tokio::time::sleep(wait).await;
    }
}

/// Reserve the next start slot at or after `now`; returns how long to wait for it.
fn claim(last: &Mutex<Option<Instant>>, now: Instant, gap: Duration) -> Option<Duration> {
    let mut l = last.lock().unwrap_or_else(|e| e.into_inner());
    let slot = match *l {
        Some(prev) if prev + gap > now => prev + gap,
        _ => now,
    };
    *l = Some(slot);
    (slot > now).then(|| slot - now)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starts_queue_one_gap_apart() {
        let last = Mutex::new(None);
        let t = Instant::now();
        let gap = Duration::from_millis(1000);
        assert_eq!(claim(&last, t, gap), None, "the first start goes at once");
        assert_eq!(claim(&last, t, gap), Some(gap));
        assert_eq!(claim(&last, t, gap), Some(gap * 2), "a burst becomes a ramp");
        // Long after the last slot, a start goes at once again.
        assert_eq!(claim(&last, t + gap * 10, gap), None);
    }

    #[test]
    fn heavy_verification_is_lowered_most_and_jobs_are_bounded() {
        assert!(verify_nice(true) >= verify_nice(false));
        assert!((0..=19).contains(&worker_nice()));
        assert!(build_jobs() >= 1);
    }

    #[tokio::test]
    async fn a_lowered_child_runs_at_lower_priority() {
        let mine = unsafe { libc::getpriority(libc::PRIO_PROCESS, 0) };
        let mut c = tokio::process::Command::new("sh");
        c.args(["-c", "cut -d' ' -f19 /proc/self/stat"]);
        lower(&mut c, 7);
        let out = c.output().await.unwrap();
        let child: i32 = String::from_utf8_lossy(&out.stdout).trim().parse().unwrap();
        assert_eq!(child, (mine + 7).min(19));
    }
}
