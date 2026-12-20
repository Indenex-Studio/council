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
    // Eight procfs inputs, memory.current and two limits at each of nine
    // levels cost at most 27 opens and under 52 KiB of input in total.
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
        mut clock: impl FnMut() -> Stamp,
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

    fn row<'a>(text: &'a str, key: &str) -> Option<std::str::SplitAsciiWhitespace<'a>> {
        text.lines().find_map(|line| {
            let mut fields = line.split_ascii_whitespace();
            (fields.next()? == key).then_some(fields)
        })
    }

    fn kib(text: &str, key: &str, unit: Option<&str>) -> Option<u64> {
        let mut fields = row(text, key)?;
        let n = fields.next()?.parse::<u64>().ok()?;
        if fields.next() != unit || fields.next().is_some() {
            return None;
        }
        n.checked_mul(1024)
    }

    fn io_bytes(text: &str) -> Option<[u64; 2]> {
        Some([kib(text, "pgpgin", None)?, kib(text, "pgpgout", None)?])
    }

    fn avg10(text: &str, kind: &str) -> Option<f64> {
        let mut fields = row(text, kind)?;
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

    #[cfg(test)]
    mod tests {
        use super::*;

        const NET1: &str = "Inter-| Receive | Transmit\n face |bytes |bytes
 lo: 999 0 0 0 0 0 0 0 999 0 0 0 0 0 0 0
 lan0: 10 1 0 0 0 0 0 0 20 1 0 0 0 0 0 0
 lan1: 30 1 0 0 0 0 0 0 40 1 0 0 0 0 0 0\n";
        const NET2: &str = "Inter-| Receive | Transmit\n face |bytes |bytes
 lan1: 50 1 0 0 0 0 0 0 80 1 0 0 0 0 0 0
 lan0: 15 1 0 0 0 0 0 0 30 1 0 0 0 0 0 0\n";

        fn fixture(path: &str, second: bool) -> Option<String> {
            let s = match path {
                "/proc/stat" if second => "cpu 12 0 3 104 2 0 1 0 2 0\n",
                "/proc/stat" => "cpu 10 0 2 100 0 0 0 0 0 0\ncpu0 1 2\n",
                "/proc/vmstat" if second => "pgpgin 12\npgpgout 22\n",
                "/proc/vmstat" => "pgpgin 9\npgpgout 20\n",
                "/proc/net/dev" if second => NET2,
                "/proc/net/dev" => NET1,
                "/proc/meminfo" => "MemTotal: 1024 kB\nMemFree: 3 kB\nMemAvailable: 100 kB\n",
                "/proc/pressure/cpu" => "some avg10=1.25 avg60=5.0 total=50\n",
                "/proc/pressure/memory" => "some avg10=0.00\nfull avg10=0.00\n",
                "/proc/pressure/io" => "some avg10=4.00\nfull avg10=2.00\n",
                "/proc/self/cgroup" => "0::/team/session\n",
                "/sys/fs/cgroup/team/session/memory.current" => "500\n",
                "/sys/fs/cgroup/team/session/memory.max" => "max\n",
                "/sys/fs/cgroup/team/session/cpu.max" => "25000 100000\n",
                "/sys/fs/cgroup/team/memory.max" => "1024\n",
                "/sys/fs/cgroup/team/cpu.max" => "200000 100000\n",
                _ => return None,
            };
            bounded_text(path, s.as_bytes())
        }

        fn later(when: Stamp, seconds: u64) -> Stamp {
            let d = Duration::from_secs(seconds);
            Stamp {
                instant: when.instant + d,
                wall: when.wall + d,
            }
        }

        fn take(last: &mut Option<Counters>, at: Stamp, second: bool) -> Value {
            measure(last, at, &|p| fixture(p, second), None, || at).value()
        }

        #[test]
        fn two_snapshots_compute_aggregate_deltas_and_keep_sources_private() {
            let mut last = None;
            let start = Stamp::now();
            let first = take(&mut last, start, false);
            for key in [
                "cpu_percent",
                "io_read_bytes_delta",
                "network_rx_bytes_delta",
                "interval_ms",
                "gpu_percent",
                "filesystem_available_bytes",
            ] {
                assert_eq!(first.get(key), Some(&Value::Null));
            }
            assert_eq!(first["memory_available_bytes"], 102400);
            assert_eq!(first["memory_total_bytes"], 1048576);
            assert_eq!(first["pressure"]["cpu_some_avg10"], 1.25);
            assert_eq!(first["pressure"]["io_full_avg10"], 2.0);
            assert_eq!(first["pressure"]["memory_some_avg10"], 0.0);
            assert_eq!(
                first["cgroup"],
                json!({
                    "cpu_max_cores": 0.25, "memory_current_bytes": 500, "memory_max_bytes": 1024
                })
            );
            let next = take(&mut last, later(start, 2), true);
            assert_eq!(next["interval_ms"], 2000);
            assert_eq!(next["cpu_percent"], 40.0);
            assert_eq!(next["io_read_bytes_delta"], 3072);
            assert_eq!(next["io_write_bytes_delta"], 2048);
            assert_eq!(next["network_rx_bytes_delta"], 25);
            assert_eq!(next["network_tx_bytes_delta"], 50);
            for private in ["lan0", "session", "/proc", "/sys"] {
                assert!(!next.to_string().contains(private));
            }
        }

        #[test]
        fn stale_suspend_missing_and_slow_samples_do_not_replay_data() {
            let start = Stamp::now();
            let mut last = None;
            take(&mut last, start, false);
            let stale = take(&mut last, later(start, 31), false);
            assert!(stale["interval_ms"].is_null());
            assert!(stale["io_read_bytes_delta"].is_null());
            assert_eq!(stale["memory_available_bytes"], 102400);
            let next = take(&mut last, later(start, 32), true);
            assert_eq!(next["cpu_percent"], 40.0);
            let resumed = Stamp {
                instant: later(start, 33).instant,
                wall: later(start, 90).wall,
            };
            assert!(take(&mut last, resumed, true)["network_tx_bytes_delta"].is_null());
            let at = later(resumed, 1);
            let missing = measure(&mut last, at, &|_| None, None, || at).value();
            assert!(missing["memory_available_bytes"].is_null());
            assert!(take(&mut last, later(at, 1), true)["cpu_percent"].is_null());
            let slow = measure(&mut last, at, &|p| fixture(p, true), None, || later(at, 31));
            assert_eq!(slow.value(), Report::default().value());
            assert!(last.is_none());
        }

        #[test]
        fn counter_rollbacks_churn_and_overflow_are_unknown() {
            assert!(busy_percent([0; 8], [0; 8]).is_none());
            assert!(busy_percent([u64::MAX; 8], [0; 8]).is_none());
            let mut prev = [0; 8];
            prev[4] = 2;
            assert!(busy_percent([1; 8], prev).is_none());
            assert_eq!(delta([4, 11], [5, 9]), None);
            let original = network(NET1).unwrap();
            for changed in [NET2.replace("lan0", "lan2"), NET2.replace("15 ", "1 ")] {
                assert_eq!(network_delta(&network(&changed).unwrap(), &original), None);
            }
            let mut over = network(NET2).unwrap();
            over.get_mut("lan0").unwrap()[0] = u64::MAX;
            assert_eq!(network_delta(&over, &original), None);
            assert_eq!(network_delta(&original, &original), Some([0, 0]));
        }

        #[test]
        fn stale_by_completion_and_zero_duration_suppress_deltas() {
            let start = Stamp::now();
            let mut last = None;
            take(&mut last, start, false);
            assert!(take(&mut last, start, false)["cpu_percent"].is_null());
            let at = later(start, 29);
            let mut times = [at, later(start, 31)].into_iter();
            let report = measure(&mut last, at, &|p| fixture(p, true), None, || {
                times.next().unwrap()
            });
            assert_eq!(report.interval_ms, None);
            assert_eq!(report.cpu_percent, None);
            assert_eq!(report.memory_available, Some(102400));
        }

        #[test]
        fn malformed_data_and_invalid_units_are_unknown() {
            assert_eq!(cpu_ticks("cpu0 0 0 0 0 0 0 0 0"), None);
            assert_eq!(cpu_ticks("cpu 1 2 3"), None);
            assert_eq!(io_bytes("pgpgin 1\npgpgout 18446744073709551615"), None);
            assert_eq!(io_bytes("pgpgin 10\npgpgout -1"), None);
            assert_eq!(
                kib("MemAvailable: 50 MB", "MemAvailable:", Some("kB")),
                None
            );
            assert_eq!(kib("MemFree: 50 kB", "MemAvailable:", Some("kB")), None);
            for bad in ["NaN", "inf", "-1", "100.1", ""] {
                assert_eq!(avg10(&format!("some avg10={bad}"), "some"), None);
            }
            assert_eq!(avg10("some avg60=10.00", "some"), None);
            assert_eq!(quota("50000 0"), None);
            assert_eq!(quota("max 100000"), None);
            assert_eq!(network(&NET1.replace("10 1", "10")), None);
        }

        #[test]
        fn bounds_reject_partial_data_and_excess_interfaces() {
            assert_eq!(
                bounded_text("/proc/stat", &b"cpu 1\ncpu0 2\n"[..]).unwrap(),
                "cpu 1\n"
            );
            for path in [
                "/proc/stat",
                "/proc/vmstat",
                "/proc/net/dev",
                "/proc/meminfo",
                "/proc/pressure/cpu",
            ] {
                let mut input = std::io::repeat(b'1').take(32 * 1024);
                assert!(bounded_text(path, &mut input).is_none());
                assert!(input.limit() >= 16 * 1024 - 1);
            }
            assert!(bounded_text("/proc/self/cgroup", &b"0::/part"[..]).is_none());
            let mut net = "Receive\nbytes\n".to_string();
            for i in 0..=MAX_INTERFACES {
                net.push_str(&format!("n{i}: 1 0 0 0 0 0 0 0 2 0 0 0 0 0 0 0\n"));
            }
            assert!(network(&net).is_none());
        }

        #[test]
        fn cgroup_paths_are_bounded_and_root_is_valid() {
            for bad in [
                "5:cpu:/v1",
                "0::/../escape",
                "0::/a//b",
                "0::/a/./b",
                "0::/1/2/3/4/5/6/7/8/9",
            ] {
                cgroup(
                    &|p| {
                        assert_eq!(p, "/proc/self/cgroup");
                        Some(bad.into())
                    },
                    &mut Report::default(),
                );
            }
            let mut report = Report::default();
            cgroup(
                &|p| match p {
                    "/proc/self/cgroup" => Some("0::/".into()),
                    "/sys/fs/cgroup/cpu.max" => Some("150000 100000".into()),
                    "/sys/fs/cgroup/memory.max" => Some("max".into()),
                    _ => None,
                },
                &mut report,
            );
            assert_eq!(report.cpu_limit, Some(1.5));
            assert!(report.memory_limit.is_none());
        }

        #[test]
        fn space_conversions_are_checked_and_zero_available_is_valid() {
            assert_eq!(space_bytes(200, 20, 1024), Some([204800, 20480]));
            assert_eq!(space_bytes(200, 0, 1), Some([200, 0]));
            assert_eq!(space_bytes(200, 201, 1024), None);
            assert_eq!(space_bytes(1, 1, 0), None);
            assert_eq!(space_bytes(u64::MAX, 1, 4096), None);
        }

        #[test]
        fn maximum_cgroup_depth_has_a_fixed_read_budget() {
            let calls = std::cell::Cell::new(0);
            let at = Stamp::now();
            let read = |p: &str| {
                calls.set(calls.get() + 1);
                match p {
                    "/proc/self/cgroup" => Some("0::/1/2/3/4/5/6/7/8\n".to_owned()),
                    "/sys/fs/cgroup/memory.max" => Some("1024\n".to_owned()),
                    _ => None,
                }
            };
            let report = measure(&mut None, at, &read, None, || at);
            assert_eq!(report.memory_limit, Some(1024));
            assert_eq!(calls.get(), 27);
        }

        #[test]
        fn synthetic_cost() {
            // Fixed work, no real telemetry or machine-dependent time assertion.
            let start = Stamp::now();
            let at = later(start, 1);
            let mut ns = [0; 512];
            for elapsed in &mut ns {
                let mut last = None;
                take(&mut last, start, false);
                let begin = Instant::now();
                let result = std::hint::black_box(take(&mut last, at, true));
                *elapsed = begin.elapsed().as_nanos();
                assert_eq!(result["interval_ms"], 1000);
                assert_eq!(result["cpu_percent"], 40.0);
                assert_eq!(result["network_tx_bytes_delta"], 50);
            }
            ns.sort_unstable();
            eprintln!(
                "{} synthetic samples (ns) mean={} p50={} p95={} max={}",
                ns.len(),
                ns.iter().sum::<u128>() / ns.len() as u128,
                ns[ns.len() / 2],
                ns[ns.len() * 95 / 100],
                ns[ns.len() - 1]
            );
        }
    }
}
