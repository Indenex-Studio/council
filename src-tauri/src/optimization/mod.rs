//! Observation-only integration. FIFO and all verification gates remain authoritative.
//! Settings → Optimization reads `orchestration::overview`. No page shows this module's snapshots.
//! Snapshot generation uses no persistent store, IPC, worker handles or cross-snapshot state.
//! `DiscoveryReplay` holds private, caller-owned refresh history separately.
//! `catalog::page` plans at most 16 entries in canonical project order.
//!
//! `snapshot(&host)` returns a serializable T206 snapshot, or None when the
//! project list is ambiguous or exceeds 32 entries. See the synthetic two-project
//! summary in mixed-project.snapshot.json, the separate comparison windows
//! in verification.snapshot.json and the complete scheduling replay in
//! scheduling.snapshot.json. Job, device and provider aliases in the latter
//! are scoped to one scheduling report. See evidence.snapshot.json for
//! blocked and unknown T202 evidence using T199's two-check mock plan.
//! The host may omit any optional observations. Budget per project is 64 KiB
//! for T203 and 16 reasons per list. A replay accepts up to 256 jobs, 256 leases,
//! 256 pressure samples, 32 devices and 32 providers. Keys are at most 128 bytes.
//!
//! Studio pins for the unchanged modules and reference contracts
//! - T200 discovery.rs af7f8bc56c54c121db3165ae45f3e5464674b0a8
//! - T201 scheduler.rs ea4e360082447bb4020b0ced2e3ab5d67d93d10a
//! - T202 evidence.rs 9860ec139f35c56f5e17843d5cb32c72f8b026c5
//! - T203 metrics.rs 2031e3a13fc6bdb95cb13cd02ef39ca6876102c3
//! - T203 attempt_metrics.rs ff48b588ba76749c2a2cda02e0e0f13c5f7e1376
//! - T199 docs/verification/v1 8190d326fa1348724210f754a79a8094839ee63b (shadow only)
//! - T206 src/lib/optimization/types.ts a4395c6d75a31773cb975a8e094b5df8af950686
//! - T206 verification and scheduling dashboard and types.ts 221b7d4cf9172dba6b2396f0384edb2fd66994f7
//! - T207 resources.rs 8752971de089cec401746afddf6a2886ea6e9464

// Dispatch adapters for already authorized Council worker threads.
pub(crate) mod admission;
pub(crate) mod completion;
pub(crate) mod dispatch_health;
mod handoff;
pub(crate) mod holds;
pub(crate) mod notices;
pub(crate) mod prerequisites;
mod queue_explain;
mod work_queue;

mod assessment;
mod attempt_metrics;
mod bridge;
pub mod catalog;
mod comparisons;
/// T200 host API. The observation bridge uses only its pure refresh decision.
pub mod discovery;
/// T202 trust types and pure evaluator. Approval belongs to the host authority.
pub mod evidence;
mod metrics;
/// Standalone host sampler. Snapshot composition never calls these entry points.
pub mod resources;
/// T208 projection for an authorized host. No store or IPC access.
pub mod routing;
mod scheduler;
mod scheduling;

pub use assessment::{EvidenceReplay, EvidenceSource};
pub use bridge::{snapshot, DiscoveryReplay, OptimizationSnapshot};
pub use discovery::Refresh;
// Only the input vocabulary is shared. Decisions and raw audits stay private.
pub use scheduler::{Device, Job, Lease, Request, Resources, Scope, State, Verification};
use serde::Serialize;

#[cfg(test)]
mod tests;

/// One coherent sample prepared by the trusted host, never deserialized from a
/// project or a model response. All times are Unix milliseconds. Use stable
/// numeric display aliases, independent of list order, for private identities.
/// None means unobserved, Some(&[]) means observed empty.
pub struct Host<'a> {
    pub now_ms: u64,
    pub captured_at_ms: Option<u64>,
    pub fresh_for_ms: u64,
    pub projects: &'a [Project<'a>],
    /// One host-supplied T207 report for the local machine, shared across
    /// projects. Use either sampler once, outside snapshot composition.
    pub local_resources: Option<&'a serde_json::Value>,
    /// Independently observed devices. Do not repeat the local report here.
    pub devices: Option<&'a [DeviceSample]>,
    pub providers: Option<&'a [ProviderSample<'a>]>,
    /// Up to eight T203 task requests (64 KiB each), one per evidence kind
    /// and comparison window. The host supplies provenance and unique JSON
    /// keys. All rows must belong to listed projects. These windows are
    /// independent of project throughput, account usage and T199 assessments.
    pub verification: Option<&'a [&'a str]>,
    /// Independent status and device observations at capture time, up to 256.
    /// Only matching attempts in this simulation can appear in its table.
    pub job_observations: Option<&'a [JobObservation<'a>]>,
    /// Omit to roll back all advice without changing any observations.
    pub simulation: Option<Simulation<'a>>,
}

#[derive(Default)]
pub struct Project<'a> {
    /// Private canonical key for T200 refreshes, T201 jobs and this T203 batch.
    pub key: &'a str,
    pub alias: u32,
    pub running: Option<u32>,
    pub queued: Option<u32>,
    pub queue_reasons: Option<&'a [Reason]>,
    pub bottlenecks: Option<&'a [Reason]>,
    /// Independent host assessment under T199. Never inferred from metric rows,
    /// self-reported results, scheduling eligibility or repository files.
    pub evidence: Option<EvidenceHealth>,
    /// A current v1 replay takes precedence over the summary above, including
    /// on malformed or untrusted input. Omit it to restore summary-only display.
    pub evidence_replay: Option<EvidenceReplay<'a>>,
    /// T203 request for this project only, with observed baseline and recent
    /// candidate windows. Serialize with unique keys. The host authenticates
    /// provenance and model confirmations. Verification v1 exchanges are
    /// audit-only and cannot supply task metrics or an evidence assessment.
    pub observed_metrics: Option<&'a str>,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum EvidenceHealth {
    Healthy,
    Partial,
    Stale,
    Missing,
    Unknown,
}

/// No free-form queue text or log messages cross the presentation boundary.
#[derive(Clone, Copy, Serialize)]
pub enum Reason {
    Dependencies,
    Review,
    Held,
    Workers,
    Provider,
    Device,
    Builds,
    #[serde(rename = "CPU")]
    Cpu,
    Memory,
    Disk,
    Network,
    Other,
}

#[derive(Clone, Copy, Serialize)]
pub struct Workload {
    pub active: Option<u32>,
    pub capacity: Option<u32>,
}

/// Only measured utilization and host-reported counts, independent of T201's
/// placement estimates. An offline device can have a stale last observation.
#[derive(Default)]
pub struct DeviceSample {
    pub alias: u32,
    pub observed_at_ms: Option<u64>,
    pub cpu_used_pct: Option<f64>,
    pub memory_used_pct: Option<f64>,
    pub expensive_builds: Option<Workload>,
    pub reasoning: Option<Workload>,
}

#[derive(Clone, Copy, Serialize)]
pub enum Provider {
    Claude,
    Codex,
}

pub struct ProviderSample<'a> {
    pub provider: Provider,
    pub account_alias: Option<u32>,
    /// Public model ID independently confirmed by the provider. Leave absent
    /// for requests, defaults, estimates and unrecognized model identities.
    pub confirmed_model: Option<&'a str>,
    /// Independently recognized public IDs for this provider. Never use a
    /// session's reported strings as its own display list.
    pub public_models: &'a [&'a str],
    /// Reported account usage (percent, observation time). No derived quotas.
    pub observed_quota: Option<(f64, u64)>,
}

/// One trusted observation keyed by canonical project and globally unique
/// attempt. Use None for unknown fields, Some("") for the local device.
#[derive(Clone, Copy)]
pub struct JobObservation<'a> {
    pub project: &'a str,
    pub id: &'a str,
    pub status: Option<JobStatus>,
    pub device: Option<&'a str>,
}

/// Council thread statuses only. Never pass through raw worker messages.
#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    CloudPending,
    Queued,
    Starting,
    Working,
    WaitingForYou,
    Idle,
    Done,
    Failed,
    Stopped,
    UsageLimit,
}

/// Complete hypothetical T201 input at captured_at_ms, across all projects.
/// Include every outstanding lease, even if expired or interrupted. Omit this
/// input when inventory is incomplete. No lease or job is changed by replay.
#[derive(Default)]
pub struct Simulation<'a> {
    /// False during recovery or while lease inventory is incomplete.
    pub reconciled: bool,
    pub jobs: &'a [Job<'a>],
    pub leases: &'a [Lease<'a>],
    pub devices: &'a [(&'a str, Device)],
    pub providers: &'a [(&'a str, Option<usize>)],
    pub max_workers: usize,
    pub max_compile_slots: Option<u64>,
    pub coalesce: bool,
    /// Ordered utilization observations sufficient to reconstruct hysteresis
    /// for each scope, including any prior pause still in effect.
    pub pressure_samples: &'a [(Scope<'a>, u8)],
}
