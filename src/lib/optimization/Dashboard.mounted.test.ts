// @vitest-environment jsdom
import { afterEach, expect, it } from "vitest";
import { flushSync, mount, unmount } from "svelte";
import { fromStore, writable } from "svelte/store";
import Dashboard from "./Dashboard.svelte";
import type { OptimizationSnapshot, ProjectDiagnostics } from "./types";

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
