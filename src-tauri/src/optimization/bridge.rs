use super::*;
use scheduler::{Action, Block};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub(super) const MAX_PROJECTS: usize = 32;
pub(super) const MAX_RESOURCES: usize = 32;
const LOCAL_SAMPLE_MAX_MS: u64 = 30_000;
const MAX_REASONS: usize = 16;
pub(super) const MAX_ATTEMPTS: usize = 256;
pub(super) const MAX_KEY: usize = 128;
pub(super) const MAX_PUBLIC_MODELS: usize = 128;
pub(super) const MAX_BATCH_BYTES: usize = 64 * 1024;

/// A private, in-memory T200 replay for one host-identified project. It is
/// separate from the serializable dashboard. No scan, recipe or write is
/// triggered by a refresh decision, including an active project without data.
/// The host supplies T200 profiles, never repository-authored state. Accounting
/// charges each JSON value plus key and string bytes against a 512 KiB profile
/// and 2 MiB state budget. Maximum nesting is 32 levels.
pub struct DiscoveryReplay<'a> {
    pub(super) key: &'a str,
    state: Value,
}

// T200 clones its arguments. Bound depth, strings, keys and the number of
// values before calling it. Leave space for overrides and a rollback profile.
const PROFILE_BUDGET: usize = 512 * 1024;
const STATE_BUDGET: usize = 2 * 1024 * 1024;

fn discovery_fits(value: &Value, budget: usize) -> bool {
    fn remaining(value: &Value, budget: usize, depth: u8) -> Option<usize> {
        let depth = depth.checked_sub(1)?;
        let budget = budget.checked_sub(std::mem::size_of::<Value>())?;
        match value {
            Value::String(s) => budget.checked_sub(s.len()),
            Value::Array(items) => items
                .iter()
                .try_fold(budget, |left, v| remaining(v, left, depth)),
            Value::Object(fields) => fields.iter().try_fold(budget, |left, (k, v)| {
                remaining(v, left.checked_sub(k.len())?, depth)
            }),
            _ => Some(budget),
        }
    }
    remaining(value, budget, 32).is_some()
}

impl<'a> DiscoveryReplay<'a> {
    /// Start with null or this project's private saved state. An unavailable
    /// replay leaves the caller's original state untouched.
    pub fn new(project: &Project<'a>, saved: &Value) -> Option<Self> {
        if project.key.len() > MAX_KEY
            || project.key.trim().is_empty()
            || !(saved.is_null() || saved.is_object())
            || !discovery_fits(saved, STATE_BUDGET)
        {
            return None;
        }
        Some(Self {
            key: project.key,
            state: saved.clone(),
        })
    }

    /// The host can resume another in-memory replay from this snapshot.
    /// It may contain private overrides, paths and suggestions. Never send it
    /// to the dashboard or use it to authorize execution.
    pub fn state(&self) -> &Value {
        &self.state
    }

    /// Return true only if the private replay changed. The host binds each
    /// supplied event to its canonical project, independently of fingerprints.
    pub fn observe(&mut self, project: &Project<'_>, event: Refresh<'_>) -> bool {
        if project.key != self.key {
            return false;
        }
        match &event {
            Refresh::Active(Some(profile)) if !discovery_fits(profile, PROFILE_BUDGET) => {
                return false
            }
            Refresh::Rollback => {
                let previous = &self.state["previous"];
                if !previous.is_null() && previous["complete"] != true {
                    return false;
                }
            }
            _ => {}
        }
        let mut result = discovery::refresh_decision(&self.state, event);
        if !matches!(
            result["action"].as_str(),
            Some("adopt" | "refresh" | "rollback")
        ) || !discovery_fits(&result["state"], STATE_BUDGET)
        {
            return false;
        }
        self.state = result["state"].take();
        true
    }
}

/// Serialize directly for T206. The only strings derived from private inputs
/// are numeric aliases, measurements and host-confirmed public model IDs.
#[derive(Serialize)]
pub struct OptimizationSnapshot {
    captured_at_ms: Option<u64>,
    freshness: &'static str,
    projects: Vec<ProjectDiagnostics>,
    devices: Option<Vec<DeviceResources>>,
    providers: Option<Vec<ProviderUsage>>,
    /// Optional desktop deadline for T208 observations, exclusive of the reset.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) provider_expires_at_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    verification: Option<Vec<comparisons::VerificationAggregate>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    scheduling: Option<scheduling::SchedulingReport>,
}

#[derive(Serialize)]
struct ProjectDiagnostics {
    project_id: String,
    project_name: String,
    running: Option<u32>,
    queued: Option<u32>,
    queue_reasons: Option<Vec<Reason>>,
    bottlenecks: Option<Vec<Reason>>,
    recent: Option<Throughput>,
    cohort: Option<Throughput>,
    evidence: Option<assessment::Evidence>,
    recommendations: Option<Vec<Recommendation>>,
}

/// A full independent observation window, including unsuccessful work.
pub(super) struct MeasuredWindow {
    pub(super) ms: u64,
    pub(super) accepted: u64,
}

impl MeasuredWindow {
    pub(super) fn new(ms: u64) -> Option<Self> {
        (1..=100_000_000_000)
            .contains(&ms)
            .then_some(Self { ms, accepted: 0 })
    }

    fn present(&self, label: &str) -> Throughput {
        Throughput {
            label: throughput_label(label, self.ms),
            completed: self.accepted,
            tasks_per_hour: self.accepted as f64 * 3_600_000.0 / self.ms as f64,
        }
    }
}

impl OptimizationSnapshot {
    pub(super) fn measured_attempts(
        &mut self,
        alias: u32,
        baseline: &MeasuredWindow,
        candidate: &MeasuredWindow,
    ) {
        if self.freshness != "fresh" {
            return;
        }
        let id = format!("project-{alias}");
        if let Some(project) = self.projects.iter_mut().find(|p| p.project_id == id) {
            project.recent = Some(candidate.present("recent"));
            project.cohort = Some(baseline.present("baseline"));
        }
    }
}

fn throughput_label(label: &str, window: u64) -> String {
    let duration = if window % 60_000 == 0 {
        format!("{} min", window / 60_000)
    } else {
        format!("{window} ms")
    };
    format!("Observed acceptances · {label} ({duration})")
}

#[derive(Serialize)]
struct Throughput {
    label: String,
    completed: u64,
    tasks_per_hour: f64,
}

#[derive(Serialize)]
struct Recommendation {
    action: String,
    reason: String,
    adoption: &'static str,
    savings: (), // A simulation has no attributable savings, including estimates.
}

#[derive(Serialize)]
struct DeviceResources {
    device: String,
    observed_at_ms: Option<u64>,
    freshness: &'static str,
    cpu_used_pct: Option<f64>,
    memory_used_pct: Option<f64>,
    expensive_builds: Option<Workload>,
    reasoning: Option<Workload>,
}

#[derive(Serialize)]
struct ProviderUsage {
    provider: Provider,
    account: Option<String>,
    confirmed_model: Option<String>,
    observed_quota: Option<Quota>,
}

#[derive(Serialize)]
struct Quota {
    observed_at_ms: u64,
    freshness: &'static str,
    used_pct: f64,
}

/// None is T206's unavailable snapshot. Reject ambiguous project identities.
/// Oversized optional sections become unavailable independently. Never trim
/// a batch, a lease inventory or a set of jobs to make it fit.
pub fn snapshot(host: &Host<'_>) -> Option<OptimizationSnapshot> {
    snapshot_since(host, host.captured_at_ms)
}

// The desktop reads project counts and local counters in sequence. Age the
// snapshot from the first read, while retaining the end of the capture window
// as the upper bound for independently timestamped telemetry.
pub(super) fn snapshot_since(
    host: &Host<'_>,
    started_at_ms: Option<u64>,
) -> Option<OptimizationSnapshot> {
    let mut keys = BTreeSet::new();
    let mut aliases = BTreeSet::new();
    if host.projects.len() > MAX_PROJECTS
        || host.projects.iter().any(|p| {
            p.key.len() > MAX_KEY
                || p.key.trim().is_empty()
                || !keys.insert(p.key)
                || !aliases.insert(p.alias)
        })
    {
        return None;
    }
    let captured_at_ms = timestamp(host, started_at_ms);
    let freshness = freshness(host, captured_at_ms);
    let report = host
        .simulation
        .as_ref()
        .and_then(|s| replay(s, captured_at_ms?, &keys));
    let projects = host
        .projects
        .iter()
        .map(|p| {
            let (recent, cohort) = throughput(p).unzip();
            ProjectDiagnostics {
                project_id: format!("project-{}", p.alias),
                project_name: format!("Project {}", p.alias),
                running: p.running,
                queued: p.queued,
                queue_reasons: reasons(p.queue_reasons),
                bottlenecks: reasons(p.bottlenecks),
                recent,
                cohort,
                evidence: assessment::observe(p, host.now_ms, freshness),
                recommendations: report.as_ref().map(|r| proposals(r, p.key)),
            }
        })
        .collect();
    Some(OptimizationSnapshot {
        captured_at_ms,
        freshness,
        projects,
        devices: devices(host),
        verification: comparisons::verification(host),
        scheduling: report.as_ref().map(|r| scheduling::present(host, r)),
        provider_expires_at_ms: None,
        providers: host
            .providers
            .filter(|p| p.len() <= MAX_RESOURCES)
            .map(|list| list.iter().map(|p| provider(host, p)).collect()),
    })
}

fn reasons(items: Option<&[Reason]>) -> Option<Vec<Reason>> {
    items.filter(|r| r.len() <= MAX_REASONS).map(<[_]>::to_vec)
}

pub(super) fn timestamp(host: &Host<'_>, ms: Option<u64>) -> Option<u64> {
    ms.filter(|&t| {
        t > 0
            && t <= host.now_ms
            && t <= host.captured_at_ms.unwrap_or(host.now_ms)
            && t <= 8_640_000_000_000_000
    })
}

fn freshness(host: &Host<'_>, ms: Option<u64>) -> &'static str {
    match ms {
        None => "unknown",
        Some(t) if host.now_ms - t <= host.fresh_for_ms => "fresh",
        Some(_) => "stale",
    }
}

fn percent(n: f64) -> Option<f64> {
    (0.0..=100.0).contains(&n).then_some(n)
}

fn devices(host: &Host<'_>) -> Option<Vec<DeviceResources>> {
    if host.devices.is_none() && host.local_resources.is_none() {
        return None;
    }
    let others = host.devices.unwrap_or_default();
    let mut aliases = BTreeSet::new();
    if others.len() + usize::from(host.local_resources.is_some()) > MAX_RESOURCES
        || others.iter().any(|d| !aliases.insert(d.alias))
    {
        return None;
    }
    let local = host
        .local_resources
        .map(|sample| local_device(host, sample));
    Some(
        local
            .into_iter()
            .chain(others.iter().map(|d| device(host, d)))
            .collect(),
    )
}

// T207's clock and 30 s lifetime are independent of other host telemetry.
// Never infer workloads, GPU usage or scheduler capacity from system counters.
fn local_device(host: &Host<'_>, report: &Value) -> DeviceResources {
    let observed_at_ms = timestamp(host, report["sampled_at_ms"].as_u64());
    let (freshness, sample) = match observed_at_ms {
        Some(t) if host.now_ms - t <= LOCAL_SAMPLE_MAX_MS => ("fresh", report),
        Some(_) => ("stale", &Value::Null),
        None => ("unknown", &Value::Null),
    };
    // CPU needs a valid delta interval. RAM is an independent point reading.
    let cpu_used_pct = sample["interval_ms"]
        .as_u64()
        .filter(|ms| (1..=LOCAL_SAMPLE_MAX_MS).contains(ms))
        .and_then(|_| percent(sample["cpu_percent"].as_f64()?));
    let memory_used_pct = sample["memory_total_bytes"]
        .as_u64()
        .filter(|&total| total > 0)
        .and_then(|total| {
            let used = total.checked_sub(sample["memory_available_bytes"].as_u64()?)?;
            Some(used as f64 / total as f64 * 100.0)
        });
    DeviceResources {
        device: "Local".into(),
        observed_at_ms,
        freshness,
        cpu_used_pct,
        memory_used_pct,
        expensive_builds: None,
        reasoning: None,
    }
}

fn device(host: &Host<'_>, d: &DeviceSample) -> DeviceResources {
    let time = timestamp(host, d.observed_at_ms);
    DeviceResources {
        device: format!("Device {}", d.alias),
        observed_at_ms: time,
        freshness: freshness(host, time),
        cpu_used_pct: time.and(d.cpu_used_pct).and_then(percent),
        memory_used_pct: time.and(d.memory_used_pct).and_then(percent),
        expensive_builds: time.and(d.expensive_builds),
        reasoning: time.and(d.reasoning),
    }
}

pub(super) fn public_model(model: &str) -> bool {
    !model.is_empty()
        && model.len() <= 64
        && model
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        && !matches!(
            model.to_ascii_lowercase().as_str(),
            "auto"
                | "unknown"
                | "default"
                | "requested"
                | "unconfirmed"
                | "cli_default"
                | "cli-default"
        )
}

fn provider(host: &Host<'_>, p: &ProviderSample<'_>) -> ProviderUsage {
    ProviderUsage {
        provider: p.provider,
        account: p.account_alias.map(|a| format!("Account {a}")),
        confirmed_model: p
            .confirmed_model
            .filter(|m| {
                public_model(m)
                    && p.public_models.len() <= MAX_PUBLIC_MODELS
                    && p.public_models.contains(m)
            })
            .map(str::to_owned),
        observed_quota: p.observed_quota.and_then(|(pct, ms)| {
            let time = timestamp(host, Some(ms))?;
            Some(Quota {
                observed_at_ms: time,
                freshness: freshness(host, Some(time)),
                used_pct: percent(pct)?,
            })
        }),
    }
}

// T203 pairs by ID inside one batch. Check ownership BEFORE aggregation, so
// the same task ID in two projects can never produce a cross-project pair.
// A partial comparison must not turn unknowns into measured zero completions.
fn throughput(project: &Project<'_>) -> Option<(Throughput, Throughput)> {
    let input = project
        .observed_metrics
        .filter(|s| s.len() <= MAX_BATCH_BYTES)?;
    let batch: Value = serde_json::from_str(input).ok()?;
    // T203's verification exchange is a separate audit. Even a mixed envelope
    // with otherwise valid task rows cannot contribute to dashboard rates.
    if batch.get("verification_v1").is_some() {
        return None;
    }
    let rows = batch["rows"].as_array()?;
    if batch["compare_models"] == true
        || rows.iter().any(|row| {
            row["project"] != project.key
                || row["kind"] != "observed"
                || row["model_confirmed"] != true
                || !row["model"].as_str().is_some_and(public_model)
                || !matches!(
                    row["outcome"].as_str(),
                    Some("accepted" | "merged" | "failed")
                )
        })
    {
        return None;
    }
    let report = metrics::aggregate(input).ok()?;
    let side = |name: &str, label: &str, window: u64| {
        let stats = &report[name];
        if stats["tasks"].as_u64()? * 2 != rows.len() as u64 {
            return None;
        }
        Some(Throughput {
            label: throughput_label(label, window),
            completed: stats["accepted"].as_u64()?,
            tasks_per_hour: stats["accepted_per_hour"].as_f64()?,
        })
    };
    Some((
        side(
            "candidate",
            "recent",
            batch["candidate_window_ms"].as_u64()?,
        )?,
        side(
            "baseline",
            "baseline",
            batch["baseline_window_ms"].as_u64()?,
        )?,
    ))
}

fn bounded_request(r: &Request<'_>) -> bool {
    r.device.len() <= MAX_KEY
        && r.provider
            .into_iter()
            .chain(r.exclusive)
            .all(|s| s.len() <= MAX_KEY)
}

fn replay<'a>(
    sim: &Simulation<'a>,
    captured_at_ms: u64,
    projects: &BTreeSet<&str>,
) -> Option<scheduler::Report<'a>> {
    let mut leases = BTreeSet::new();
    let mut attempts = BTreeSet::new();
    if !sim.reconciled
        || sim.jobs.len() > MAX_ATTEMPTS
        || sim.leases.len() > MAX_ATTEMPTS
        || sim.pressure_samples.len() > MAX_ATTEMPTS
        || sim.devices.len() > MAX_RESOURCES
        || sim.providers.len() > MAX_RESOURCES
        || sim.devices.iter().any(|(k, _)| k.len() > MAX_KEY)
        || sim.providers.iter().any(|(k, _)| k.len() > MAX_KEY)
        || sim.leases.iter().any(|l| {
            l.id.len() > MAX_KEY
                || l.id.trim().is_empty()
                || !leases.insert(l.id)
                || !bounded_request(&l.request)
        })
        || sim.jobs.iter().any(|j| {
            j.id.len() > MAX_KEY
                || j.id.trim().is_empty()
                || !attempts.insert(j.id)
                || j.domain.len() > MAX_KEY
                || j.project.len() > MAX_KEY
                || !projects.contains(j.project)
                || !bounded_request(&j.request)
                || j.verification
                    .and_then(|v| v.isolated_output)
                    .is_some_and(|s| s.len() > MAX_KEY)
        })
    {
        return None;
    }

    let mut model = scheduler::Snapshot {
        now_ms: captured_at_ms,
        enabled: true,
        reconciled: sim.reconciled,
        max_workers: sim.max_workers,
        max_compile_slots: sim.max_compile_slots,
        coalesce: sim.coalesce,
        devices: sim.devices.iter().copied().collect(),
        providers: sim.providers.iter().copied().collect(),
        leases: sim.leases.to_vec(),
        ..Default::default()
    };
    if model.devices.len() != sim.devices.len() || model.providers.len() != sim.providers.len() {
        return None;
    }
    for &(scope, pct) in sim.pressure_samples {
        if matches!(scope, Scope::Provider(k) | Scope::DeviceBuilds(k) if k.len() > MAX_KEY) {
            return None;
        }
        model.pressure.observe(scope, pct);
    }
    Some(scheduler::allocate(&model, sim.jobs))
}

// Project summaries and the redacted scheduling table describe the same replay.
fn proposals(report: &scheduler::Report<'_>, key: &str) -> Vec<Recommendation> {
    let (mut ready, mut waiting, mut deferred) = (0, 0, 0);
    let mut limits = BTreeMap::new();
    for decision in report.decisions.iter().filter(|d| d.project == key) {
        match decision.action {
            Action::Admit => ready += 1,
            Action::WaitFor(_) => waiting += 1,
            Action::Skip(_) => continue,
            Action::Defer(block) => {
                deferred += 1;
                let (_, reason) = block_labels(block);
                *limits.entry(reason).or_insert(0) += 1;
            }
        }
    }
    if ready + waiting + deferred == 0 {
        return vec![];
    }
    let mut reason = String::from("FIFO remains authoritative.");
    for (name, count) in limits {
        reason.push_str(&format!(" {name} ({count})."));
    }
    vec![Recommendation {
        action: format!(
            "Simulation only · {ready} ready, {waiting} waiting for shared results, {deferred} deferred"
        ),
        reason,
        adoption: "proposed",
        savings: (),
    }]
}

// Keep the T206 wire tag and project summary label exhaustive over T201.
pub(super) fn block_labels(block: Block) -> (&'static str, &'static str) {
    match block {
        Block::Disabled => ("Disabled", "Simulation unavailable"),
        Block::Recovery => ("Recovery", "Simulation unavailable"),
        Block::Invalid => ("Invalid", "Simulation unavailable"),
        Block::NotReady => ("NotReady", "Not ready"),
        Block::Outstanding => ("Outstanding", "Outstanding lease"),
        Block::Workers => ("Workers", "Worker limit"),
        Block::GlobalCompile => ("GlobalCompile", "Shared build limit"),
        Block::BuildPressure => ("BuildPressure", "Build pressure"),
        Block::DeviceBuildPressure => ("DeviceBuildPressure", "Build pressure"),
        Block::ProviderPressure => ("ProviderPressure", "Provider pressure"),
        Block::AgingReservation => ("AgingReservation", "Reserved for older work"),
        Block::Device => ("Device", "Device unavailable"),
        Block::UnknownProvider => ("UnknownProvider", "Unknown provider capacity"),
        Block::Provider => ("Provider", "Provider limit"),
        Block::Exclusive => ("Exclusive", "Exclusive resource"),
        Block::Cpu => ("Cpu", "CPU"),
        Block::Memory => ("Memory", "Memory"),
        Block::Disk => ("Disk", "Disk"),
        Block::Io => ("Io", "I/O"),
        Block::Gpu => ("Gpu", "GPU"),
        Block::Network => ("Network", "Network"),
        Block::Compile => ("Compile", "Device build limit"),
    }
}
