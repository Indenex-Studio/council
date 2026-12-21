//! Track only local CLI groups created with process_group(0). Never search
//! the process table by program name, parent PID or user account.
use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const RETIRE_AFTER: Duration = Duration::from_secs(120);

#[derive(Default)]
pub(crate) struct IdleClock(Option<Instant>);

impl IdleClock {
    pub(crate) fn delay(&mut self, now: Instant, eligible: bool) -> Duration {
        if !eligible {
            self.reset();
            return RETIRE_AFTER;
        }
        RETIRE_AFTER.saturating_sub(now.duration_since(*self.0.get_or_insert(now)))
    }

    pub(crate) fn reset(&mut self) {
        self.0 = None;
    }
}

#[derive(Default)]
struct Registry {
    groups: HashSet<i32>,
    exiting: bool,
}

fn registry() -> std::sync::MutexGuard<'static, Registry> {
    static LIVE: OnceLock<Mutex<Registry>> = OnceLock::new();
    LIVE.get_or_init(Default::default).lock().unwrap_or_else(|p| p.into_inner())
}

pub(crate) fn exiting() -> bool {
    registry().exiting
}

fn signal(group: i32, sig: i32) {
    // SAFETY: the unreaped child pins this PGID, which we created.
    if group > 1 {
        unsafe { libc::killpg(group, sig); }
    }
}

/// Declare after Child, and disarm BEFORE the first wait/try_wait. That
/// guarantees the OS cannot recycle the group leader's PID under this guard.
pub(crate) struct LocalGroup(Option<i32>);

impl LocalGroup {
    pub(crate) fn new(child: Option<u32>) -> Self {
        let group = child.and_then(|n| i32::try_from(n).ok()).filter(|&g| g > 1);
        if let Some(g) = group {
            let mut r = registry();
            if r.exiting {
                signal(g, libc::SIGTERM);
            }
            r.groups.insert(g);
        }
        Self(group)
    }

    pub(crate) fn terminate(&self) {
        if let Some(g) = self.0 {
            signal(g, libc::SIGTERM);
        }
    }
}

impl Drop for LocalGroup {
    fn drop(&mut self) {
        if let Some(g) = self.0 {
            let mut r = registry();
            // Also cover cancellation during the graceful shutdown interval.
            signal(g, libc::SIGKILL);
            r.groups.remove(&g);
        }
    }
}

pub(crate) fn shutdown() {
    {
        let mut r = registry();
        r.exiting = true;
        if r.groups.is_empty() {
            return;
        }
        for &g in &r.groups {
            signal(g, libc::SIGTERM);
        }
    }
    // Called on Tauri's exit thread only. Never hold the registry while waiting.
    std::thread::sleep(Duration::from_secs(1));
    for &g in &registry().groups {
        signal(g, libc::SIGKILL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_cannot_be_kept_alive_by_heartbeats() {
        let mut timer = IdleClock::default();
        let start = Instant::now();
        for i in 0..120 {
            assert_eq!(timer.delay(start + Duration::from_secs(i), true), Duration::from_secs(120 - i));
        }
        assert!(timer.delay(start + RETIRE_AFTER, true).is_zero());
    }

    #[test]
    fn new_work_restarts_the_entire_grace_period() {
        let mut timer = IdleClock::default();
        let start = Instant::now();
        timer.delay(start, true);
        assert_eq!(timer.delay(start + RETIRE_AFTER, false), RETIRE_AFTER);
        assert_eq!(timer.delay(start + RETIRE_AFTER, true), RETIRE_AFTER);
    }

    #[test]
    fn cleanup_only_targets_the_owned_group() {
        use std::{os::unix::process::CommandExt, process::Command};
        let mut other = Command::new("sleep").arg("10").process_group(0).spawn().unwrap();
        let mut child = Command::new("sh").args(["-c", "sleep 10 & wait"]).process_group(0).spawn().unwrap();
        let group = LocalGroup::new(Some(child.id()));
        group.terminate();
        drop(group);
        assert!(!child.wait().unwrap().success());
        assert!(other.try_wait().unwrap().is_none());
        other.kill().unwrap();
        other.wait().unwrap();
    }
}
