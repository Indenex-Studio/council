//! One-shot Linux telemetry. No polling, process enumeration, or device queries.
//! Both entry points share a baseline. JSON null means unknown. Keep results for
//! at most 30 s from sampled_at_ms (Unix time). interval_ms covers only deltas.
//!
//! CPU is busy percent excluding idle and iowait. PSI avg10 values are percentages.
//! I/O measures system-wide pgpgin/out counters converted to bytes.
//! Network sums non-loopback interfaces in this network namespace. Cgroup limits
//! are the tightest finite v2 ceilings observed in the visible hierarchy (null
//! if none known). Current memory is for the calling cgroup only.

use serde_json::{json, Value};
use std::fs::File;

/// Sample now. Filesystem space and GPU usage are unknown without a data source.
/// First, stale (>30 s), and reset counters yield null deltas. Never sleeps.
pub fn sample() -> Value {
    collect(None)
}

/// Like [sample], with space available to this user on the configured workspace.
/// Pass an already-open local directory. No paths are resolved or returned.
/// Call off the UI thread since even a local filesystem syscall can block.
pub fn sample_for_workspace(workspace: &File) -> Value {
    collect(Some(workspace))
}

#[cfg(target_os = "linux")]
use linux::collect;

#[cfg(not(target_os = "linux"))]
fn collect(_: Option<&File>) -> Value {
    Report::default().value()
}

#[derive(Default)]
struct Report {
    sampled_at_ms: Option<u64>,
    interval_ms: Option<u64>,
    cpu_percent: Option<f64>,
    io: Option<[u64; 2]>,
    net: Option<[u64; 2]>,
    memory_total: Option<u64>,
    memory_available: Option<u64>,
    cpu_some: Option<f64>,
    memory_some: Option<f64>,
    memory_full: Option<f64>,
    io_some: Option<f64>,
    io_full: Option<f64>,
    cpu_limit: Option<f64>,
    memory_limit: Option<u64>,
    memory_current: Option<u64>,
    space: Option<[u64; 2]>,
}

impl Report {
    fn value(self) -> Value {
        json!({
            "sampled_at_ms": self.sampled_at_ms,
            "interval_ms": self.interval_ms,
            "cpu_percent": self.cpu_percent,
            "gpu_percent": null,
            "memory_total_bytes": self.memory_total,
            "memory_available_bytes": self.memory_available,
            "pressure": {
                "cpu_some_avg10": self.cpu_some,
                "memory_some_avg10": self.memory_some,
                "memory_full_avg10": self.memory_full,
                "io_some_avg10": self.io_some,
                "io_full_avg10": self.io_full,
            },
            "io_read_bytes_delta": self.io.map(|v| v[0]),
            "io_write_bytes_delta": self.io.map(|v| v[1]),
            "network_rx_bytes_delta": self.net.map(|v| v[0]),
            "network_tx_bytes_delta": self.net.map(|v| v[1]),
            "cgroup": {
                "cpu_max_cores": self.cpu_limit,
                "memory_max_bytes": self.memory_limit,
                "memory_current_bytes": self.memory_current,
            },
            "filesystem_total_bytes": self.space.map(|v| v[0]),
            "filesystem_available_bytes": self.space.map(|v| v[1]),
        })
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use std::collections::BTreeMap;
    use std::io::{BufRead, BufReader, Read};
    use std::os::fd::AsRawFd;
    use std::sync::Mutex;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    const MAX_AGE: Duration = Duration::from_secs(30);
    const MAX_INTERFACES: usize = 64;
    const MAX_DEPTH: usize = 8;
    type Network = BTreeMap<String, [u64; 2]>;

    #[derive(Clone, Copy)]
    struct Stamp {
        instant: Instant,
        wall: SystemTime,
    }

    impl Stamp {
        fn now() -> Self {
            Self {
                instant: Instant::now(),
                wall: SystemTime::now(),
            }
        }

        fn since(self, before: Self) -> Option<Duration> {
            let elapsed = self.instant.checked_duration_since(before.instant)?;
            // Linux CLOCK_MONOTONIC can stop during suspend.
            let wall = self.wall.duration_since(before.wall).ok()?;
            (elapsed <= MAX_AGE && wall <= MAX_AGE).then_some(elapsed)
        }
    }

    struct Counters {
        at: Stamp,
        cpu: Option<[u64; 8]>,
        io: Option<[u64; 2]>,
        net: Option<Network>,
    }

    pub(super) fn collect(workspace: Option<&File>) -> Value {
        static LAST: Mutex<Option<Counters>> = Mutex::new(None);
        let start = Stamp::now();
        let space = workspace.and_then(workspace_space);
        let Ok(mut last) = LAST.try_lock() else {
            return Report::default().value();
        };
        let report = measure(&mut last, start, &read_file, space, Stamp::now);
        drop(last);
        report.value()
    }

    fn workspace_space(dir: &File) -> Option<[u64; 2]> {
        if !dir.metadata().ok()?.is_dir() {
            return None;
        }
        let mut buf = std::mem::MaybeUninit::zeroed();
        // SAFETY: dir stays open for the call. A successful fstatvfs initializes buf.
        let stat = unsafe {
            if libc::fstatvfs(dir.as_raw_fd(), buf.as_mut_ptr()) != 0 {
                return None;
            }
            buf.assume_init()
        };
        space_bytes(
            stat.f_blocks as u64,
            stat.f_bavail as u64,
            stat.f_frsize as u64,
        )
    }

    fn space_bytes(total: u64, available: u64, size: u64) -> Option<[u64; 2]> {
        if size == 0 || total == 0 || available > total {
            return None;
        }
        Some([total.checked_mul(size)?, available.checked_mul(size)?])
    }

    fn read_file(path: &str) -> Option<String> {
        bounded_text(path, File::open(path).ok()?)
    }

    fn bounded_text(path: &str, file: impl Read) -> Option<String> {
        let mut text = String::new();
        if path == "/proc/stat" {
            // Ignore all per-core lines and potentially large interrupt tables.
            BufReader::with_capacity(512, file.take(512))
                .read_line(&mut text)
                .ok()?;
            return text.ends_with('\n').then_some(text);
        }
        let limit = match path {
            "/proc/net/dev" | "/proc/vmstat" => 16 * 1024,
            "/proc/meminfo" | "/proc/self/cgroup" => 4096,
            _ => 512,
        };
        file.take(limit + 1).read_to_string(&mut text).ok()?;
        (text.len() <= limit as usize && text.ends_with('\n')).then_some(text)
    }

    fn measure(
        last: &mut Option<Counters>,
        start: Stamp,
        read: &impl Fn(&str) -> Option<String>,
        space: Option<[u64; 2]>,
        clock: impl Fn() -> Stamp,
    ) -> Report {
        let at = clock();
        let current = Counters {
            at,
            cpu: read("/proc/stat").as_deref().and_then(cpu_ticks),
            io: read("/proc/vmstat").as_deref().and_then(io_bytes),
            net: read("/proc/net/dev").as_deref().and_then(network),
        };
        let mut report = Report {
            sampled_at_ms: at
                .wall
                .duration_since(UNIX_EPOCH)
                .ok()
                .map(|d| d.as_millis() as u64),
            space,
            ..Report::default()
        };
        if let Some(mem) = read("/proc/meminfo") {
            report.memory_total = kib(&mem, "MemTotal:", Some("kB")).filter(|v| *v > 0);
            report.memory_available = kib(&mem, "MemAvailable:", Some("kB"))
                .filter(|&v| report.memory_total.map_or(true, |total| v <= total));
        }
        if let Some(cpu) = read("/proc/pressure/cpu") {
            report.cpu_some = avg10(&cpu, "some");
        }
        if let Some(memory) = read("/proc/pressure/memory") {
            report.memory_some = avg10(&memory, "some");
            report.memory_full = avg10(&memory, "full");
        }
        if let Some(io) = read("/proc/pressure/io") {
            report.io_some = avg10(&io, "some");
            report.io_full = avg10(&io, "full");
        }
        cgroup(read, &mut report);
        let end = clock();
        if end.since(start).is_none() {
            *last = None;
            return Report::default();
        }
        if let Some(prev) = last.as_ref().filter(|prev| end.since(prev.at).is_some()) {
            if let Some(ms) = at
                .since(prev.at)
                .map(|d| d.as_millis() as u64)
                .filter(|&ms| ms > 0)
            {
                report.interval_ms = Some(ms);
                report.cpu_percent = current
                    .cpu
                    .zip(prev.cpu)
                    .and_then(|(a, b)| busy_percent(a, b));
                report.io = current.io.zip(prev.io).and_then(|(a, b)| delta(a, b));
                report.net = current
                    .net
                    .as_ref()
                    .zip(prev.net.as_ref())
                    .and_then(|(a, b)| network_delta(a, b));
            }
        }
        *last = Some(current);
        report
    }

    fn cpu_ticks(text: &str) -> Option<[u64; 8]> {
        let mut fields = text.lines().next()?.split_ascii_whitespace();
        if fields.next()? != "cpu" {
            return None;
        }
        // Guest and guest_nice are already included in user and nice.
        let mut ticks = [0; 8];
        for t in &mut ticks {
            *t = fields.next()?.parse().ok()?;
        }
        Some(ticks)
    }

    fn delta<const N: usize>(now: [u64; N], prev: [u64; N]) -> Option<[u64; N]> {
        let mut diff = [0; N];
        for i in 0..N {
            diff[i] = now[i].checked_sub(prev[i])?;
        }
        Some(diff)
    }

    fn busy_percent(now: [u64; 8], prev: [u64; 8]) -> Option<f64> {
        let ticks = delta(now, prev)?;
        let total = ticks.into_iter().try_fold(0u64, u64::checked_add)?;
        let busy = total - ticks[3] - ticks[4];
        (total > 0).then(|| busy as f64 * 100.0 / total as f64)
    }

    fn kib(text: &str, key: &str, unit: Option<&str>) -> Option<u64> {
        let mut fields = text
            .lines()
            .map(str::split_ascii_whitespace)
            .find(|f| f.clone().next() == Some(key))?;
        let n = fields.nth(1)?.parse::<u64>().ok()?;
        if fields.next() != unit || fields.next().is_some() {
            return None;
        }
        n.checked_mul(1024)
    }

    fn io_bytes(text: &str) -> Option<[u64; 2]> {
        Some([kib(text, "pgpgin", None)?, kib(text, "pgpgout", None)?])
    }

    fn avg10(text: &str, kind: &str) -> Option<f64> {
        let mut fields = text
            .lines()
            .map(str::split_ascii_whitespace)
            .find(|f| f.clone().next() == Some(kind))?;
        let n: f64 = fields
            .find_map(|s| s.strip_prefix("avg10="))?
            .parse()
            .ok()?;
        (0.0..=100.0).contains(&n).then_some(n)
    }

    fn network(text: &str) -> Option<Network> {
        let mut lines = text.lines();
        if !lines.next()?.contains("Receive") || !lines.next()?.contains("bytes") {
            return None;
        }
        let mut net = Network::new();
        for line in lines {
            let (name, counts) = line.rsplit_once(':')?;
            let name = name.trim();
            if name == "lo" {
                continue;
            }
            if name.is_empty() || name.len() >= libc::IFNAMSIZ || net.len() == MAX_INTERFACES {
                return None;
            }
            let mut fields = counts.split_ascii_whitespace();
            let rx = fields.next()?.parse().ok()?;
            let tx = fields.nth(7)?.parse().ok()?;
            if fields.count() != 7 || net.insert(name.to_owned(), [rx, tx]).is_some() {
                return None;
            }
        }
        (!net.is_empty()).then_some(net)
    }

    fn network_delta(now: &Network, prev: &Network) -> Option<[u64; 2]> {
        if now.len() != prev.len() {
            return None;
        }
        // Check each interface before summing so traffic cannot mask a reset.
        let mut sum = [0u64; 2];
        for (name, &counts) in now {
            let diff = delta(counts, *prev.get(name)?)?;
            for i in 0..2 {
                sum[i] = sum[i].checked_add(diff[i])?;
            }
        }
        Some(sum)
    }

    fn cgroup(read: &impl Fn(&str) -> Option<String>, report: &mut Report) {
        let Some(groups) = read("/proc/self/cgroup") else {
            return;
        };
        let Some(path) = groups.lines().find_map(|line| line.strip_prefix("0::/")) else {
            return;
        };
        // Only the conventional unified mount. Reject paths outside this namespace.
        let mut dir = String::from("/sys/fs/cgroup");
        if !path.is_empty() {
            for (depth, part) in path.split('/').enumerate() {
                if depth >= MAX_DEPTH || matches!(part, "" | "." | "..") || part.len() > 255 {
                    return;
                }
                dir.push('/');
                dir.push_str(part);
            }
        }
        report.memory_current =
            read(&format!("{dir}/memory.current")).and_then(|s| s.trim().parse().ok());
        // A leaf's "max" does not cancel a finite parent limit.
        for _ in 0..=MAX_DEPTH {
            if let Some(cores) = read(&format!("{dir}/cpu.max")).as_deref().and_then(quota) {
                report.cpu_limit = Some(report.cpu_limit.map_or(cores, |n| n.min(cores)));
            }
            if let Some(bytes) =
                read(&format!("{dir}/memory.max")).and_then(|s| s.trim().parse().ok())
            {
                report.memory_limit = Some(report.memory_limit.map_or(bytes, |n| n.min(bytes)));
            }
            if dir == "/sys/fs/cgroup" {
                break;
            }
            let Some(end) = dir.rfind('/') else { break };
            dir.truncate(end);
        }
    }

    fn quota(text: &str) -> Option<f64> {
        let mut fields = text.split_ascii_whitespace();
        let quota = fields.next()?.parse::<u64>().ok()?;
        let period = fields.next()?.parse::<u64>().ok()?;
        (quota > 0 && period > 0 && fields.next().is_none()).then(|| quota as f64 / period as f64)
    }
}
