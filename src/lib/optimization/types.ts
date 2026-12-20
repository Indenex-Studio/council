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
