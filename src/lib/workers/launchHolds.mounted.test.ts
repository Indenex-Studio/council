// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { flushSync, mount, unmount } from "svelte";
import { api, inTauri, type DashTask, type DispatchHold, type OrchestrationDashboard, type Thread } from "../api.svelte";
import { app } from "../state.svelte";
import { projects } from "../projects.svelte";
import { mockDashboard } from "../dashboardMock";
import Workspace from "./Workspace.svelte";
import WorkersPane from "../WorkersPane.svelte";

// The hold list is read on the desktop only.
vi.hoisted(() => { Object.defineProperty(window, "__TAURI_INTERNALS__", { value: {}, configurable: true }); });

const root = document.createElement("main");
let view: ReturnType<typeof mount> | null = null;
let data: OrchestrationDashboard;
let held: DashTask, other: DashTask;
type Page = Awaited<ReturnType<typeof api.orchestrationHolds>>;

const clean = (e: Element | null | undefined) => (e?.textContent ?? "").replace(/\s+/g, " ").trim();
const row = (t: DashTask) => [...root.querySelectorAll("article")].find(a => a.querySelector(".num")?.textContent === "T" + t.number);
/** The number on a summary tile. */
const count = (label: string) => {
  const tile = [...root.querySelectorAll(".summary button")].find(b => b.querySelector("span:last-child")?.textContent === label)!;
  return Number(tile.querySelector("strong")!.textContent);
};
const hold = (id: string, over: Partial<DispatchHold["hold"]> = {}) => ({
  hold: { project: "p1", id, row: 1, revision: "a".repeat(64), attempt: 1, phase: "uncertain", worker_generation: 0, ...over },
  project_name: "Test", title: "Held", worker_status: "failed", next_action: "Start", provider: "codex", account_id: "a", files: ["."],
}) as DispatchHold;
const page = (holds: DispatchHold[], next: number | null = null): Page => ({ total: holds.length, holds, next });

async function poll() {
  data = { ...data, generated_at: Date.now(), tasks: data.tasks.map(t => ({ ...t })) };
  held = data.tasks.find(t => t.id === held.id)!;
  other = data.tasks.find(t => t.id === other.id)!;
  await vi.advanceTimersByTimeAsync(5000);
  flushSync();
}
async function start() {
  view = mount(Workspace, { target: root, props: { projectId: "p1" } });
  flushSync();
  await vi.advanceTimersByTimeAsync(0);
  flushSync();
}

beforeEach(() => {
  vi.useFakeTimers();
  document.body.append(root);
  data = mockDashboard(Date.now());
  // Only the two tasks under test can be held.
  for (const t of data.tasks) t.queue_phase = null;
  held = data.tasks[5];
  other = data.tasks[2];
  Object.assign(held, { status: "queued", dependencies: [], queue_phase: "launch_unknown" });
  Object.assign(other, { status: "queued", dependencies: [], queue_phase: "queued" });
  vi.spyOn(api, "orchestrationDashboard").mockImplementation(async () => data);
  vi.spyOn(api, "orchestrationHolds").mockResolvedValue(page([]));
  app.view = { kind: "project", section: "orchestration", id: "p1" };
  projects.workers = [];
});
afterEach(async () => {
  if (view) await unmount(view);
  view = null;
  root.remove();
  root.replaceChildren();
  projects.workers = [];
  app.view = { kind: "ask" };
  vi.useRealTimers();
  vi.restoreAllMocks();
});

it.each<[string, () => Promise<Page>]>([
  ["is missing", async () => { throw "Unavailable"; }],
  ["is partial", async () => page([], 7)],
  ["is complete and empty", async () => page([])],
  ["is complete and names another task", async () => page([hold("w3")])],
  ["is complete and names the same ID in another project", async () => page([hold("w6", { project: "p2" })])],
])("keeps an unconfirmed launch on hold while another task launches and the hold list %s", async (_, list) => {
  expect(inTauri).toBe(true);
  const holds = vi.mocked(api.orchestrationHolds).mockImplementation(list);
  await start();
  const before = count("On hold");
  expect(before).toBe(1);
  expect(clean(row(held))).toContain("On hold");
  expect(clean(row(held))).toContain("Launch unconfirmed");
  expect(holds).not.toHaveBeenCalled();

  other.queue_phase = "uncertain";
  for (let i = 0; i < 3; i++) {
    await poll();
    expect(clean(row(held))).toContain("On hold");
    expect(clean(row(held))).toContain("Launch unconfirmed");
    expect(clean(row(held))).not.toContain("Waiting for dispatch");
  }
  expect(holds).toHaveBeenCalledTimes(3);
  expect(count("On hold")).toBe(clean(row(other)).includes("On hold") ? 2 : 1);

  Object.assign(other, { status: "working", queue_phase: "running" });
  await poll();
  expect(count("On hold")).toBe(1);
  expect(clean(row(held))).toContain("Launch unconfirmed");
});

it("ends the hold only when the task's own queue phase changes", async () => {
  other.queue_phase = "uncertain";
  await start();
  expect(count("On hold")).toBe(1);
  held.title = "Renamed";
  await poll();
  expect(count("On hold")).toBe(1);
  held.queue_phase = "queued";
  await poll();
  expect(count("On hold")).toBe(0);
  expect(clean(row(held))).toContain("Queued");
  expect(clean(row(held))).toContain("Waiting for dispatch");
});

it("keeps a stopped task with an unconfirmed launch in the Active list", async () => {
  Object.assign(held, { status: "stopped", stage: "stopped" });
  await start();
  expect(clean(row(held))).toContain("On hold");
  other.queue_phase = "uncertain";
  await poll();
  expect(clean(row(held))).toContain("On hold");
  expect(count("On hold")).toBe(1);
});

it("keeps the hold in the list and in Activity when a newer worker record arrives before the dashboard", async () => {
  await start();
  localStorage.setItem("council.notRunning", "open");
  const pane = mount(WorkersPane, { target: root });
  try {
    flushSync(() => {
      projects.workers = [{ project_name: "Test", account_name: "Test", running: false, thread: {
        id: held.id, number: held.number, title: held.title, status: "stopped", backend: held.backend,
        cloud: held.cloud, updated_at: (held.updated_at ?? 0) + 1, kind: "worker", project_id: "p1",
      } as Thread }];
    });
    expect(count("On hold")).toBe(1);
    expect(clean(root.querySelector(".wrow .status"))).toContain("On hold");
    other.queue_phase = "uncertain";
    await poll();
    expect(count("On hold")).toBe(1);
    expect(clean(root.querySelector(".wrow .status"))).toContain("On hold");
  } finally {
    await unmount(pane);
    localStorage.removeItem("council.notRunning");
  }
});

it.each<[string, () => Promise<Page>]>([
  ["missing", async () => { throw "Unavailable"; }],
  ["partial", async () => page([], 7)],
  ["complete without it", async () => page([])],
])("never says a task with an uncertain launch waits for dispatch when the hold list is %s", async (_, list) => {
  vi.mocked(api.orchestrationHolds).mockImplementation(list);
  held.queue_phase = "queued";
  await start();
  expect(clean(row(other))).toContain("Waiting for dispatch");
  const unknown = count("Unknown");

  other.queue_phase = "uncertain";
  await poll();
  expect(clean(row(other))).toContain("Unknown");
  expect(clean(row(other))).toContain("Delivery unconfirmed");
  expect(clean(row(other))).not.toMatch(/Queued|Waiting/);
  expect(count("On hold")).toBe(0);
  expect(count("Unknown")).toBe(unknown + 1);

  flushSync(() => row(other)!.querySelector<HTMLButtonElement>(".entry")!.click());
  expect(clean(row(other))).toContain("Hold status unknown");
  expect(clean(row(other))).not.toMatch(/Ready to start|Waiting/);
  // Other tasks are still told apart from it.
  expect(clean(row(held))).toContain("Waiting for dispatch");
});

it("doesn't put an uncertain launch back behind its dependencies", async () => {
  Object.assign(other, { queue_phase: "uncertain", dependencies: [held.id] });
  await start();
  expect(clean(row(other))).toContain("Delivery unconfirmed");
  expect(clean(row(other))).not.toMatch(/Blocked|Waiting for/);
});

it("counts an uncertain launch as a hold once the list names it, and releases it when it no longer does", async () => {
  other.queue_phase = "uncertain";
  Object.assign(other, { status: "failed", stage: "failed" });
  const holds = vi.mocked(api.orchestrationHolds).mockResolvedValue(page([hold(other.id)]));
  await start();
  expect(count("On hold")).toBe(2);
  expect(clean(row(other))).toContain("Delivery unconfirmed");
  holds.mockResolvedValue(page([]));
  await poll();
  expect(count("On hold")).toBe(1);
  expect(clean(row(other))).toContain("Failed");
  expect(clean(row(held))).toContain("Launch unconfirmed");
});

const details = () => clean([...root.querySelectorAll("details")].find(d => d.textContent!.includes("Queue details")));

it.each(["uncertain", "launch_unknown"])("leaves a %s launch out of the ready count and the oldest wait in Queue details", async phase => {
  // The dashboard's stage and summary go by the thread, which is still queued.
  const minutes = 60_000;
  Object.assign(held, { queue_phase: "queued", stage: "ready", ready_since: Date.now() - 3 * minutes });
  Object.assign(other, { queue_phase: phase, stage: "ready", ready_since: Date.now() - 50 * minutes });
  Object.assign(data.summary, { free_slots: 4, idle_ready: 2, oldest_ready_ms: 50 * minutes });
  await start();
  expect(details()).toMatch(/ 1 ready but not started\s*· oldest waiting 3m /);
  held.queue_phase = phase;
  await poll();
  expect(details()).toContain(" 0 ready but not started");
  expect(details()).not.toContain("oldest waiting");
  // Back in the queue, it waits again.
  other.queue_phase = "queued";
  await poll();
  expect(details()).toMatch(/ 1 ready but not started\s*· oldest waiting 50m /);
});

it("counts ready local tasks only up to the free slots, and every ready cloud task", async () => {
  data.tasks = data.tasks.slice(0, 6).map((t, i) => ({ ...t, status: "queued", stage: "ready", queue_phase: "queued", cloud: i > 3, dependencies: [] }));
  data.summary.free_slots = 3;
  await start();
  expect(details()).toContain(" 5 ready but not started");
});

it.each(["uncertain", "launch_unknown"])("doesn't draw a %s launch on the Map as waiting for a dependency", async phase => {
  Object.assign(other, { queue_phase: "queued", dependencies: [held.id] });
  await start();
  flushSync(() => [...root.querySelectorAll("button")].find(b => b.textContent!.trim() === "Map")!.click());
  const links = () => root.querySelectorAll("path.waiting, .relation.waiting").length;
  const before = links();
  expect(before).toBeGreaterThan(0);
  other.queue_phase = phase;
  await poll();
  expect(links()).toBeLessThan(before);
});
