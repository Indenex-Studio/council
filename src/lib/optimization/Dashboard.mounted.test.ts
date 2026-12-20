// @vitest-environment jsdom
import { afterEach, expect, it } from "vitest";
import { flushSync, mount, unmount } from "svelte";
import { fromStore, writable } from "svelte/store";
import Dashboard from "./Dashboard.svelte";
import type { OptimizationSnapshot, ProjectDiagnostics, SchedulingReport, VerificationAggregate } from "./types";

const time = Date.UTC(2026, 0, 5, 14);
const empty: OptimizationSnapshot = {
  captured_at_ms: null, freshness: "unknown", projects: [], devices: [], providers: [],
};
const unknown: ProjectDiagnostics = {
  project_id: "b", project_name: "Beta", running: null, queued: null,
  queue_reasons: null, bottlenecks: null, recent: null, cohort: null, evidence: null, recommendations: null,
};
const alpha: ProjectDiagnostics = {
  project_id: "a", project_name: "Alpha", running: 2, queued: 1,
  queue_reasons: ["Waiting for a build slot"], bottlenecks: ["Memory pressure"],
  recent: { label: "Last 2 h", completed: 8, tasks_per_hour: 4 },
  cohort: { label: "Similar builds, 24 h", completed: 48, tasks_per_hour: 2 },
  evidence: { health: "partial", detail: "Two missing receipts" },
  recommendations: [
    { action: "Reuse build output", reason: "Repeated builds", adoption: "adopted",
      savings: { observed: 7, estimated: 12, unit: "min" } },
    { action: "Defer tests", reason: null, adoption: "proposed",
      savings: { observed: null, estimated: 8, unit: "min" } },
  ],
};
const snapshot: OptimizationSnapshot = {
  captured_at_ms: time, freshness: "fresh", projects: [alpha, unknown],
  devices: [
    { device: "Desktop", observed_at_ms: time, freshness: "fresh", cpu_used_pct: 40, memory_used_pct: 90,
      expensive_builds: { active: 1, capacity: 1 }, reasoning: { active: 2, capacity: 4 } },
    { device: "Laptop", observed_at_ms: null, freshness: "unknown", cpu_used_pct: null, memory_used_pct: null,
      expensive_builds: null, reasoning: { active: 0, capacity: null } },
  ],
  providers: [
    { provider: "Codex", account: "Work", confirmed_model: "confirmed-a",
      observed_quota: { used_pct: 0, observed_at_ms: time, freshness: "fresh" } },
    { provider: "Claude", account: null, confirmed_model: null, observed_quota: null },
  ],
};

const target = document.createElement("main");
let component: ReturnType<typeof mount>;

function render(initial: OptimizationSnapshot | null) {
  const store = writable(initial);
  const data = fromStore(store);
  component = mount(Dashboard, { target, props: { get snapshot() { return data.current; } } });
  flushSync();
  return (next: OptimizationSnapshot | null) => flushSync(() => store.set(next));
}

afterEach(async () => { await unmount(component); });

function table(name: string) {
  return target.querySelector<HTMLTableElement>(`table[aria-label="${name}"]`)!;
}

function cells(name: string, row = 0) {
  return [...table(name).tBodies[0].rows[row].cells].map(cell => cell.textContent.trim());
}

it("distinguishes unavailable, empty and unmeasured snapshots without placeholder metrics", () => {
  const update = render(null);
  expect(target.textContent).toContain("No optimization snapshot available");
  update(empty);
  expect(target.textContent).toContain("No project diagnostics reported");
  expect(target.textContent).toContain("No devices reported");
  expect(target.querySelector("table")).toBeNull();
  update({ ...empty, projects: [unknown], devices: null, providers: null });
  expect(cells("Project summary")).toEqual(["Beta", "Unknown", "Unknown", "Unknown", "Unknown", "unknown"]);
  expect(target.textContent).toContain("Recommendations unavailable");
  expect(target.textContent).toContain("Device resources unavailable");
  expect(target.textContent).toContain("Provider data unavailable");
  expect(target.textContent).not.toMatch(/\d|NaN|null|undefined/);
});

it("compares supplied rates with their windows, evidence and separate adoption and savings", () => {
  render(snapshot);
  const row = cells("Project summary");
  expect(row.slice(0, 3)).toEqual(["Alpha", "2", "1"]);
  expect(row[3]).toMatch(/4 tasks\/h.*Last 2 h.*Completed 8/);
  expect(row[4]).toMatch(/2 tasks\/h.*Similar builds, 24 h.*Completed 48/);
  expect(row[5]).toMatch(/partial.*Two missing receipts/);
  expect(target.textContent).toContain("Waiting for a build slot");
  expect(target.textContent).toContain("Memory pressure");
  expect(cells("Recommendations")).toEqual([expect.stringContaining("Repeated builds"), "adopted", "7 min", "12 min"]);
  expect(cells("Recommendations", 1)).toEqual(["Defer tests", "proposed", "Unknown", "8 min"]);
});

it("selects by project ID across updates, falls back on removal and keeps shared resources in scope", () => {
  const update = render(snapshot);
  const beta = table("Project summary").querySelectorAll("button")[1];
  flushSync(() => beta.click());
  expect(beta.getAttribute("aria-pressed")).toBe("true");
  expect(target.textContent).not.toContain("Memory pressure");
  expect(target.textContent).toContain("Recommendations unavailable");
  const renamed = { ...unknown, project_name: "Beta 2", bottlenecks: ["Blocked by review"], recommendations: [] };
  update({ ...snapshot, projects: [alpha, renamed] });
  expect(target.textContent).toContain("Blocked by review");
  expect(target.textContent).toContain("No recommendations reported");
  expect(cells("Device resources")[0]).toBe("Desktop");
  expect(cells("Providers")[1]).toBe("Work");
  update({ ...snapshot, projects: [alpha] });
  expect(target.textContent).toContain("Memory pressure");
  expect(target.textContent).not.toContain("Blocked by review");
});

it("separates device workloads and confirmed models, preserving measured zero and missing capacity", () => {
  render(snapshot);
  expect(cells("Device resources")).toEqual(["Desktop", "40%", "90%", "1 / 1", "2 / 4", expect.stringContaining("Fresh")]);
  expect(cells("Device resources", 1)).toEqual(["Laptop", "Unknown", "Unknown", "Unknown", "0 / Unknown", "Freshness unknown"]);
  expect(cells("Providers")).toEqual(["Codex", "Work", "confirmed-a", expect.stringContaining("0%")]);
  expect(cells("Providers", 1)).toEqual(["Claude", "Unknown", "Unknown", "Not observed"]);
});

it("identifies stale snapshots, evidence and old quota readings with the observation time", () => {
  const earlier = time - 86_400_000;
  const stale: OptimizationSnapshot = {
    ...snapshot, freshness: "stale",
    projects: [{ ...alpha, evidence: { health: "stale", detail: "Old receipts" } }],
    providers: [{ provider: "Claude", account: "Lab", confirmed_model: " ",
      observed_quota: { used_pct: 66, observed_at_ms: earlier, freshness: "stale" } }],
  };
  const update = render(stale);
  expect(target.querySelector("header")?.textContent).toContain("Stale");
  expect(cells("Device resources")[5]).toContain("Stale");
  expect(cells("Project summary")[5]).toContain("stale");
  update({ ...stale, freshness: "fresh" });
  expect(cells("Providers")).toEqual(["Claude", "Lab", "Unknown", expect.stringMatching(/66%.*Stale/)]);
  expect(table("Providers").querySelector("time")?.dateTime).toBe(new Date(earlier).toISOString());
});

it("omits the quota column without a dated, valid observation", () => {
  const update = render(snapshot);
  update({ ...empty, providers: [[0, 50], [time, -1], [time, 101], [time, NaN]].map(([observed_at_ms, used_pct]) => ({
    provider: "Codex", account: null, confirmed_model: null,
    observed_quota: { observed_at_ms, used_pct, freshness: "fresh" },
  })) });
  expect(table("Providers").textContent).not.toMatch(/quota|%|NaN/i);
  expect(cells("Providers")).toHaveLength(3);
});

it("keeps signed savings and small rates without coercing invalid measurements to zero", () => {
  render({ ...empty, projects: [{
    ...unknown, running: -1, queued: 0,
    recent: { label: "Week", completed: NaN, tasks_per_hour: 0.0001 },
    cohort: { label: "Month", completed: 0, tasks_per_hour: Infinity },
    recommendations: [{ action: "Cache", reason: null, adoption: "unknown",
      savings: { unit: "min", observed: -2, estimated: 0 } }],
  }] });
  const row = cells("Project summary");
  expect(row.slice(1, 3)).toEqual(["Unknown", "0"]);
  expect(row[3]).toMatch(/0[.,]0001 tasks\/h.*Completed Unknown/);
  expect(row[4]).toMatch(/Unknown.*Completed 0/);
  expect(cells("Recommendations").slice(2)).toEqual(["-2 min", "0 min"]);
});

it("renders untrusted labels and reasons as text", () => {
  const markup = '<img src="x" onerror="alert(1)">';
  render({ ...empty, projects: [{ ...unknown, project_name: markup, queue_reasons: [markup],
    recommendations: [{ action: markup, reason: markup, adoption: "unknown", savings: null }] }] });
  expect(cells("Project summary")[0]).toBe(markup);
  expect(target.querySelector("li")?.textContent).toBe(markup);
  expect(cells("Recommendations")[0]).toContain(markup);
  expect(target.querySelector("img")).toBeNull();
});

// Final T203 output at 448f08d, tests::batch(2) and simulated_sol_vs_sonnet.
// Both reports carry a 30% compute difference. Only the observed fixture has a target hit.
const dimensions = {
  project: "p", cohort: "small", task: "fix", concurrency: 2, provider: "vendor", subscription: "plan",
};
const audit = {
  ...dimensions, required: ["lint", "unit"], planned: null, checks: { lint: "pass", unit: "pass" },
  false_omissions: [], failed_checks: [], unknown_checks: [], unknown_outcome: false,
  insufficient_coverage: false, outcome: "merged", retries: 0, model_confirmed: true,
};
const totals = {
  tasks: 2, accepted: 2, merges: 2, failures: 0, retries: 0,
  latency_median_ms: 200, latency_p95_ms: 200, queue_median_ms: 10, queue_p95_ms: 10,
  interventions: 0, first_pass_rate: 1, first_pass_count: 2, corrections: 0,
  review_caught: 4, review_escaped: 0, review_effectiveness: 1, idle_ms: 10, queue_ms: 20,
  accepted_per_day: 2880, merges_per_day: 2880, accepted_per_hour: 120, merges_per_hour: 120,
  expenditure_usd_micros: 20, projects: 1, adopted_projects: ["p"], duplicates: 0,
  artifact_hits: 2, restore_ms: 10, bottlenecks: { queue: 2 },
};
const baseline = { ...totals, compute_ms: 200, compute_ms_per_accepted: 100, compute_ms_per_merge: 100 };
const candidate = { ...totals, compute_ms: 140, compute_ms_per_accepted: 70, compute_ms_per_merge: 70 };
function matchedModels(baseline_model: string, candidate_model: string) {
  return {
    matched_merges: 2, unconfirmed_models: [], baseline, candidate,
    cohorts: [{ ...dimensions, baseline_model, candidate_model, baseline, candidate }],
    pairs: ["0", "1"].map(id => ({ id, matched: true,
      baseline: { ...audit, model: baseline_model, reported_model: baseline_model, compute_ms: 100 },
      candidate: { ...audit, model: candidate_model, reported_model: candidate_model, compute_ms: 70 },
    })),
    insufficient_coverage: false, regressions: [], compute_per_merge_savings_pct: 30,
  };
}
const twoMerges = {
  ...matchedModels("m", "m"), kind: "observed", compare_models: false, target_30_pct_met: true,
} as const;
const simulated = {
  ...matchedModels("Sonnet", "Sol"), kind: "simulated", compare_models: true, target_30_pct_met: false,
} as const;

const comparison: VerificationAggregate = {
  kind: "observed", matched_merges: 3, compare_models: false, unconfirmed_models: [],
  cohorts: [{ ...dimensions, baseline_model: "m", candidate_model: "m" }],
  baseline: { accepted_per_hour: 4, merges_per_hour: 3, compute_ms_per_merge: 100, expenditure_usd_micros: 0 },
  candidate: { accepted_per_hour: 4, merges_per_hour: 3, compute_ms_per_merge: 70, expenditure_usd_micros: 0 },
  insufficient_coverage: false, regressions: [], compute_per_merge_savings_pct: 30, target_30_pct_met: true,
};

it("treats T203's two-merge target hit as exploratory and keeps audits out of live diagnostics", () => {
  render({ ...empty, verification: [twoMerges] });
  const name = "Verification comparisons";
  expect(cells(name)[0]).toMatch(/Observed.*2 matched merges/);
  expect(cells(name).slice(1, 6)).toEqual(["Exploratory only", "Baseline", "120", "120", "100"]);
  expect(cells(name, 1)).toEqual(["Candidate", "120", "120", "70", expect.stringMatching(/^0[.,]00002$/)]);
  expect(target.textContent).toContain("cannot justify retiring CI checks");
  expect(target.textContent).not.toMatch(/30%|savings|target met|adopted/i);
  expect(table("Providers")).toBeNull();
});

it("keeps synthetic, projected and observed batches separate from project throughput", () => {
  render({ ...empty, projects: [unknown], verification: [
    { ...comparison, kind: "simulated", target_30_pct_met: false },
    { ...comparison, kind: "projected", target_30_pct_met: false },
    comparison,
  ] });
  const groups = [...table("Verification comparisons").tBodies];
  expect(groups.map(group => group.querySelector("th")?.textContent)).toEqual([
    expect.stringContaining("Simulated (synthetic)"), expect.stringContaining("Projected (estimate)"),
    expect.stringContaining("Observed"),
  ]);
  expect(groups[0].textContent).not.toContain("Observed");
  expect(groups[0].textContent).toContain("Simulated (synthetic) · 30% lower");
  expect(groups[1].textContent).toContain("Projected (estimate) · 30% lower");
  expect(groups[2].textContent).toContain("30% lower");
  expect(cells("Verification comparisons", 1)).toEqual(["Candidate", "4", "3", "70", "0"]);
  expect(cells("Project summary").slice(3, 5)).toEqual(["Unknown", "Unknown"]);
});

it("keeps the simulated Sonnet to Sol cohort out of observed results and account usage", () => {
  const update = render({ ...snapshot, verification: [simulated, twoMerges] });
  const [synthetic, observed] = table("Verification comparisons").tBodies;
  expect(synthetic.textContent).toContain("Simulated (synthetic)");
  expect(synthetic.textContent).toContain("Descriptive model comparison only");
  expect(synthetic.textContent).toContain("Exploratory only");
  expect(synthetic.querySelector("li")?.textContent).toContain("fix · Concurrency 2");
  expect(synthetic.querySelector("li")?.textContent).toContain("Baseline Sonnet → Candidate Sol");
  expect(observed.textContent).not.toMatch(/Sonnet|Sol|synthetic/);
  expect(table("Providers").textContent).not.toMatch(/Sonnet|Sol/);
  expect(cells("Providers", 1)[2]).toBe("Unknown");
  update({ ...empty, verification: [{ ...comparison, compare_models: true, target_30_pct_met: false,
    cohorts: [{ ...dimensions, baseline_model: "one", candidate_model: "two" }] }] });
  expect(target.textContent).toContain("Descriptive model comparison only");
  expect(target.textContent).not.toContain("30%");
});

it("counts excluded model rows without promoting reported labels to confirmed usage", () => {
  // unconfirmed_labels_do_not_establish_usage leaves just one matched pair.
  const side = { accepted_per_hour: 60, merges_per_hour: 60, expenditure_usd_micros: 10 };
  const partial: VerificationAggregate = {
    ...comparison, matched_merges: 1, insufficient_coverage: true, target_30_pct_met: false,
    compute_per_merge_savings_pct: null,
    baseline: { ...side, compute_ms_per_merge: 100 }, candidate: { ...side, compute_ms_per_merge: 70 },
    unconfirmed_models: [
      { id: "0", side: "baseline", reported_model: "requested-only" },
      { id: "0", side: "candidate", reported_model: "requested-only" },
      { id: "1", side: "candidate", reported_model: null },
    ],
  };
  render({ ...snapshot, verification: [partial] });
  expect(table("Verification comparisons").textContent).toContain("Rows excluded for unconfirmed models · 3");
  expect(table("Verification comparisons").textContent).toContain("Insufficient data");
  expect(cells("Verification comparisons", 1)[1]).toBe("60");
  expect(cells("Providers", 1)[2]).toBe("Unknown");
  expect(target.textContent).not.toMatch(/requested-only|30%/);
});

it("distinguishes missing expenditure telemetry from measured zero despite a positive target flag", () => {
  const candidate = { ...comparison.candidate, expenditure_usd_micros: null };
  render({ ...empty, verification: [{ ...comparison, candidate }] });
  expect(cells("Verification comparisons")[6]).toBe("0");
  expect(cells("Verification comparisons", 1)[4]).toBe("Unknown");
  expect(target.textContent).toContain("Expenditure telemetry missing");
  expect(target.textContent).not.toContain("30%");
});

it("prioritizes a safety override even with lower compute or insufficient coverage", () => {
  const blocked = { ...comparison, regressions: ["failed_check"], target_30_pct_met: false };
  const update = render({ ...empty, verification: [blocked] });
  expect(target.textContent).toContain("Safety override · failed check");
  expect(target.textContent).not.toContain("30%");
  update({ ...empty, verification: [{ ...blocked, insufficient_coverage: true,
    regressions: ["false_omission"], compute_per_merge_savings_pct: null }] });
  expect(target.textContent).toMatch(/Safety override · false omission.*Insufficient data/);
});

it("shows insufficient data for an unmatched batch without inventing zero throughput", () => {
  const side = { accepted_per_hour: null, merges_per_hour: null, compute_ms_per_merge: null, expenditure_usd_micros: null };
  render({ ...empty, verification: [{ ...comparison, matched_merges: 0, cohorts: [], baseline: side, candidate: side,
    insufficient_coverage: true, compute_per_merge_savings_pct: null, target_30_pct_met: false }] });
  expect(cells("Verification comparisons", 1)).toEqual(["Candidate", "Unknown", "Unknown", "Unknown", "Unknown"]);
  expect(target.textContent).toContain("Insufficient data");
  expect(target.textContent).not.toMatch(/%|NaN|No change/);
});

// T201 c2165ca. One shared compile slot, matching local verifications and a
// remote provider with unknown capacity. Only the owner supplies actual status.
const build = { device: "", provider: null, needs: { compile_slots: 1 } };
const schedule: SchedulingReport = {
  ready: 1, queued: 2, reconcile: [],
  decisions: [
    { project: "a", id: "held", wait_ms: 0, request: build, action: { Skip: "Held" } },
    { project: "a", id: "leader", wait_ms: 8, request: build, action: "Admit",
      actual: { status: "queued", device: null } },
    { project: "b", id: "reason", wait_ms: 6, action: { Defer: "UnknownProvider" },
      request: { device: "remote", provider: "p", needs: { compile_slots: 0 } } },
    { project: "a", id: "join", wait_ms: 4, request: build, action: { WaitFor: "leader" } },
    { project: "b", id: "other", wait_ms: 2, request: { ...build, device: "remote" },
      action: { Defer: "GlobalCompile" } },
  ],
};

it("keeps T201 admission advice, requested placement and actual observations distinct", () => {
  render({ ...empty, projects: [alpha, unknown], scheduling: schedule, verification: [twoMerges] });
  const name = "Scheduling advice";
  expect(target.textContent).toContain("All projects · Ready 1 · Queued 2");
  expect(cells(name, 0)[2]).toBe("Skip · Held");
  expect(cells(name, 1)).toEqual(["leader", "a", "Admit", "queued", "Local", "Unknown", "None", "1", "8"]);
  expect(cells(name, 2)).toEqual(["reason", "b", "Defer · Provider capacity unknown", "Unknown", "remote", "Unknown", "p", "0", "6"]);
  expect(cells(name, 3)[2]).toBe("Wait for leader");
  expect(cells(name, 4)[2]).toBe("Defer · Shared build limit");
  expect(cells("Project summary", 0).slice(1, 3)).toEqual(["2", "1"]);
  expect(cells("Project summary", 1).slice(1, 3)).toEqual(["Unknown", "Unknown"]);
  expect(target.textContent).not.toMatch(/quota/i);
  expect(table("Verification comparisons").textContent).toContain("Exploratory only");
});

it("replaces the whole schedule and never infers status from an outstanding lease", () => {
  const update = render({ ...empty, scheduling: schedule });
  const job = { project: "a", id: "leader", wait_ms: 0, request: build, action: { Defer: "Outstanding" } } as const;
  const report = { ready: 0, queued: 1, reconcile: ["leader"], decisions: [job] };
  update({ ...empty, scheduling: report });
  expect(target.textContent).toContain("Ready 0 · Queued 1");
  expect(target.textContent).toContain("Leases pending reconciliation · 1");
  expect(table("Scheduling advice").tBodies[0].rows).toHaveLength(1);
  expect(cells("Scheduling advice").slice(2, 6)).toEqual(["Defer · Outstanding lease", "Unknown", "Local", "Unknown"]);
  update({ ...empty, scheduling: { ...report, decisions: [{ ...job, actual: { status: "working", device: "" } }] } });
  expect(cells("Scheduling advice").slice(2, 6)).toEqual(["Defer · Outstanding lease", "working", "Local", "Local"]);
});

it("distinguishes unavailable scheduling data, unknown job fields and reported empty advice", () => {
  const update = render({ ...empty, scheduling: null });
  expect(target.textContent).toContain("Scheduling advice unavailable");
  update({ ...empty, scheduling: { ready: null, queued: null, decisions: [
    { id: "pending", project: "a", wait_ms: null, request: null, action: null },
  ] } });
  expect(target.textContent).toContain("Ready Unknown · Queued Unknown");
  expect(cells("Scheduling advice").slice(2)).toEqual(Array(7).fill("Unknown"));
  update({ ...empty, scheduling: { ready: 0, queued: 0, decisions: [] } });
  expect(target.textContent).toContain("Ready 0 · Queued 0");
  expect(target.textContent).toContain("No scheduling decisions reported");
  expect(target.querySelector("table")).toBeNull();
});

// T211 1c4c8032236104969bc854edb2471cefdaea66f4. Use the generated snapshot
// at its integration path, staged in RAM when testing the standalone UI branch.
const [mixedProject] = Object.values(import.meta.glob<OptimizationSnapshot>(
  "../../../src-tauri/src/optimization/mixed-project.snapshot.json", { eager: true, import: "default" },
));

it.runIf(mixedProject)("keeps T211 observations independent of simulation across projects and rollback", () => {
  const update = render(mixedProject);
  const summary = () => [cells("Project summary"), cells("Project summary", 1)];
  const observed = summary();
  expect(observed[0].slice(0, 3)).toEqual(["Project 7", "1", "2"]);
  expect(observed[0][3]).toMatch(/2 tasks\/h.*Observed acceptances · recent \(60 min\).*Completed 2/);
  expect(observed[0][4]).toMatch(/1 tasks\/h.*Observed acceptances · baseline \(120 min\).*Completed 2/);
  expect(observed[0][5]).toBe("partial");
  expect(observed[1]).toEqual(["Project 12", "0", "1", "Unknown", "Unknown", "missing"]);
  expect(table("Project summary").textContent).not.toContain("Simulation");
  expect(target.textContent).toContain("Dependencies");
  expect(cells("Recommendations")).toEqual([
    expect.stringMatching(/Simulation only · 0 ready.*1 deferred.*FIFO remains authoritative.*Shared build limit/),
    "proposed", "Unknown", "Unknown",
  ]);

  expect(cells("Device resources").slice(0, 5)).toEqual(["Device 3", "0%", expect.stringMatching(/^42[.,]5%$/), "0 / 2", "1 / Unknown"]);
  expect(cells("Providers")).toEqual(["Codex", "Account 4", "demo-model", expect.stringMatching(/0%.*Stale/)]);
  expect(cells("Providers", 1)).toEqual(["Claude", "Unknown", "Unknown", "Not observed"]);
  expect(target.innerHTML).not.toMatch(/private-|private@|project-7|project-12|50%/i);

  flushSync(() => table("Project summary").querySelectorAll("button")[1].click());
  expect(summary()).toEqual(observed);
  expect(cells("Recommendations")).toEqual([
    expect.stringMatching(/Simulation only · 1 ready.*0 deferred.*FIFO remains authoritative/),
    "proposed", "Unknown", "Unknown",
  ]);
  expect(target.textContent).not.toMatch(/Dependencies|Shared build limit/);
  expect(target.innerHTML).not.toMatch(/private-|private@|project-7|project-12|50%/i);
  expect(table("Scheduling advice")).toBeNull();
  expect(table("Verification comparisons")).toBeNull();

  // Mirror T211 disabling its simulation without changing any observation.
  update({ ...mixedProject, projects: mixedProject.projects.map(p => ({ ...p, recommendations: null })) });
  expect(summary()).toEqual(observed);
  expect(table("Recommendations")).toBeNull();
  expect(target.textContent).not.toContain("Simulation only");
});
