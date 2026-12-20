/**
 * Presentation contract for <Dashboard {snapshot} />. The integrator supplies
 * freshness, comparable rates and recommendations. Times are Unix milliseconds.
 * A null snapshot means unavailable. Within a snapshot null means unknown,
 * [] means a reported empty list and 0 is a measurement.
 */
export interface OptimizationSnapshot {
  captured_at_ms: number | null;
  freshness: Freshness;
  projects: readonly ProjectDiagnostics[];
  // Shared resources and account limits are independent of project selection.
  devices: readonly DeviceResources[] | null;
  providers: readonly ProviderUsage[] | null;
  /** A single T201 report replaces the previous advice across all projects. */
  scheduling?: SchedulingReport | null;
  /** One T203 aggregate per evidence kind and window. Totals can span projects. */
  verification?: readonly VerificationAggregate[] | null;
}

export type Freshness = "fresh" | "stale" | "unknown";

export interface ProjectDiagnostics {
  project_id: string;
  project_name: string;
  running: number | null;
  queued: number | null;
  queue_reasons: readonly string[] | null;
  bottlenecks: readonly string[] | null;
  recent: Throughput | null;
  cohort: Throughput | null;
  evidence: {
    health: "healthy" | "partial" | "stale" | "missing" | "unknown";
    detail: string | null;
  } | null;
  recommendations: readonly Recommendation[] | null;
}

export interface Throughput {
  /** Identify the time window or comparison cohort, including its window. */
  label: string;
  completed: number | null;
  tasks_per_hour: number | null;
}

export interface Recommendation {
  action: string;
  reason: string | null;
  adoption: "proposed" | "adopted" | "declined" | "unknown";
  /** Both figures use the same unit and interval. Negative values mean a loss. */
  savings: {
    unit: string;
    observed: number | null;
    estimated: number | null;
  } | null;
}

export interface Workload {
  active: number | null;
  capacity: number | null;
}

export interface Observation {
  observed_at_ms: number | null;
  freshness: Freshness;
}

export interface DeviceResources extends Observation {
  device: string;
  cpu_used_pct: number | null;
  memory_used_pct: number | null;
  expensive_builds: Workload | null;
  reasoning: Workload | null;
}

export interface ProviderUsage {
  provider: string;
  account: string | null;
  /** Only a model confirmed by the provider. Leave requested/default models null. */
  confirmed_model: string | null;
  /** Only a reported account usage percentage (0–100) with its observation time. */
  observed_quota: (Observation & { observed_at_ms: number; used_pct: number }) | null;
}

/**
 * Displayed subset of metrics::aggregate at 448f08d. Pass the returned JSON
 * directly. Only matched cohorts identify models within their evidence kind.
 * Reported labels and simulated comparisons never establish live account usage.
 */
export interface VerificationAggregate {
  kind: "observed" | "projected" | "simulated";
  compare_models: boolean;
  cohorts: readonly VerificationCohort[];
  unconfirmed_models: readonly {
    id: string;
    side: "baseline" | "candidate";
    reported_model: string | null;
  }[];
  matched_merges: number;
  baseline: VerificationTotals;
  candidate: VerificationTotals;
  insufficient_coverage: boolean;
  regressions: readonly string[];
  compute_per_merge_savings_pct: number | null;
  target_30_pct_met: boolean;
}

export interface VerificationCohort {
  project: string;
  cohort: string;
  task: string;
  concurrency: number;
  provider: string;
  subscription: string;
  baseline_model: string;
  candidate_model: string;
}

export interface VerificationTotals {
  accepted_per_hour: number | null;
  merges_per_hour: number | null;
  compute_ms_per_merge: number | null;
  expenditure_usd_micros: number | null;
}

/**
 * Presentation mapping of T201 scheduler::Report at c2165ca (no Rust wire format).
 * Map Action variants as externally tagged values. Use the report's own counts.
 * WaitFor and Skip contribute to neither ready (Admit) nor queued (Defer).
 */
export interface SchedulingReport {
  ready: number | null;
  queued: number | null;
  decisions: readonly SchedulingDecision[] | null;
  reconcile?: readonly string[] | null;
}

export interface SchedulingDecision {
  project: string;
  id: string;
  wait_ms: number | null;
  action: SchedulingAction | null;
  request: {
    /** The empty string is Council's local device. Null is unknown. */
    device: string | null;
    /** Null here means no provider requested. Use request: null for unknown placement. */
    provider: string | null;
    needs: { compile_slots: number | null } | null;
  } | null;
  /** Optional independent observation for this exact attempt, never inferred from advice. */
  actual?: { status: string | null; device: string | null } | null;
}

export type SchedulingAction =
  | "Admit"
  | { WaitFor: string }
  | { Defer: SchedulingBlock }
  | { Skip: "Held" | "Unauthorized" | "Cancelled" | "Superseded" | "Interrupted" };

export type SchedulingBlock =
  | "Disabled" | "Recovery" | "Invalid" | "NotReady" | "Outstanding" | "Workers"
  | "GlobalCompile" | "BuildPressure" | "DeviceBuildPressure" | "ProviderPressure"
  | "AgingReservation" | "Device" | "UnknownProvider" | "Provider" | "Exclusive"
  | "Cpu" | "Memory" | "Disk" | "Io" | "Gpu" | "Network" | "Compile";
