//! Track only local CLI groups created with process_group(0). Never search
//! the process table by program name, parent PID or user account.
//!
//! A worker's commands can leave its group: `timeout` and some shells start their own group or
//! session, and the CLIs run tool commands that way. So each local launch also gets a random run
//! id in RUN_VAR, which everything it starts inherits, and stopping the worker also ends every
//! process of this user whose starting environment holds exactly that id. Nothing else is
//! matched, so no other process can be hit.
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

/// The variable that marks everything a local worker launch starts.
pub(crate) const RUN_VAR: &str = "COUNCIL_WORKER_RUN";

/// A new run id for one local launch, for RUN_VAR.
pub(crate) fn new_run() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

#[derive(Default)]
struct Registry {
    groups: HashSet<i32>,
    runs: HashSet<String>,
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

/// Signal every process of this user, other than Council, whose starting environment has
/// RUN_VAR set to exactly `run`. Each one is opened as a pidfd before its environment is read
/// and is signalled through that pidfd, so a recycled PID is never signalled. Linux only.
pub(crate) fn signal_run(run: &str, sig: i32) -> usize {
    #[cfg(target_os = "linux")]
    {
        if run.is_empty() {
            return 0;
        }
        let want = format!("{RUN_VAR}={run}");
        let me = std::process::id();
        let Ok(dir) = std::fs::read_dir("/proc") else { return 0 };
        let mut hit = 0;
        for pid in dir.flatten().filter_map(|e| e.file_name().to_str()?.parse::<i32>().ok()) {
            if pid <= 1 || pid as u32 == me {
                continue;
            }
            // SAFETY: plain syscalls; the fd is closed below.
            let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) } as i32;
            if fd < 0 {
                continue;
            }
            // Another user's process, or one that is gone, can't be read: skipped.
            let marked = std::fs::read(format!("/proc/{pid}/environ"))
                .map(|env| env.split(|b| *b == 0).any(|e| e == want.as_bytes()))
                .unwrap_or(false);
            if marked && unsafe { libc::syscall(libc::SYS_pidfd_send_signal, fd, sig, std::ptr::null::<libc::siginfo_t>(), 0) } == 0 {
                hit += 1;
            }
            unsafe { libc::close(fd) };
        }
        hit
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (run, sig);
        0
    }
}

/// Declare after Child, and disarm BEFORE the first wait/try_wait. That
/// guarantees the OS cannot recycle the group leader's PID under this guard.
/// With a run id, it also ends what the worker started outside its group.
pub(crate) struct LocalGroup(Option<i32>, Option<String>);

impl LocalGroup {
    pub(crate) fn new(child: Option<u32>, run: Option<String>) -> Self {
        let group = child.and_then(|n| i32::try_from(n).ok()).filter(|&g| g > 1);
        let mut r = registry();
        if let Some(g) = group {
            if r.exiting {
                signal(g, libc::SIGTERM);
            }
            r.groups.insert(g);
        }
        if let Some(run) = &run {
            r.runs.insert(run.clone());
        }
        Self(group, run)
    }

    pub(crate) fn terminate(&self) {
        if let Some(g) = self.0 {
            signal(g, libc::SIGTERM);
        }
        if let Some(run) = &self.1 {
            signal_run(run, libc::SIGTERM);
        }
    }
}

impl Drop for LocalGroup {
    fn drop(&mut self) {
        let mut r = registry();
        if let Some(g) = self.0 {
            // Also cover cancellation during the graceful shutdown interval.
            signal(g, libc::SIGKILL);
            r.groups.remove(&g);
        }
        if let Some(run) = self.1.take() {
            signal_run(&run, libc::SIGKILL);
            r.runs.remove(&run);
        }
    }
}

pub(crate) fn shutdown() {
    {
        let mut r = registry();
        r.exiting = true;
        if r.groups.is_empty() && r.runs.is_empty() {
            return;
        }
        for &g in &r.groups {
            signal(g, libc::SIGTERM);
        }
        for run in &r.runs {
            signal_run(run, libc::SIGTERM);
        }
    }
    // Called on Tauri's exit thread only. Never hold the registry while waiting.
    std::thread::sleep(Duration::from_secs(1));
    let r = registry();
    for &g in &r.groups {
        signal(g, libc::SIGKILL);
    }
    for run in &r.runs {
        signal_run(run, libc::SIGKILL);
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
        let group = LocalGroup::new(Some(child.id()), None);
        group.terminate();
        drop(group);
        assert!(!child.wait().unwrap().success());
        assert!(other.try_wait().unwrap().is_none());
        other.kill().unwrap();
        other.wait().unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn stopping_ends_what_left_the_group_and_nothing_else() {
        use std::{os::unix::process::CommandExt, process::Command};
        let run = new_run();
        // Another run's process and an unmarked one must survive.
        let mut other_run = Command::new("sleep").arg("30").env(RUN_VAR, new_run()).process_group(0).spawn().unwrap();
        let mut unmarked = Command::new("sleep").arg("30").process_group(0).spawn().unwrap();
        let mut child = Command::new("sh").args(["-c", "setsid sleep 30 & echo $!; wait"]).env(RUN_VAR, &run)
            .stdout(std::process::Stdio::piped()).process_group(0).spawn().unwrap();
        let mut line = String::new();
        std::io::BufRead::read_line(&mut std::io::BufReader::new(child.stdout.take().unwrap()), &mut line).unwrap();
        let escaped: i32 = line.trim().parse().unwrap();
        let group = LocalGroup::new(Some(child.id()), Some(run.clone()));
        group.terminate();
        drop(group);
        let _ = child.wait();
        let deadline = Instant::now() + Duration::from_secs(5);
        while std::path::Path::new(&format!("/proc/{escaped}")).exists()
            && !std::fs::read_to_string(format!("/proc/{escaped}/stat")).unwrap_or_default().contains(") Z ")
        {
            assert!(Instant::now() < deadline, "the process that left the group is still running");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(other_run.try_wait().unwrap().is_none());
        assert!(unmarked.try_wait().unwrap().is_none());
        assert!(!registry().runs.contains(&run));
        for mut c in [other_run, unmarked] {
            c.kill().unwrap();
            c.wait().unwrap();
        }
    }
}
