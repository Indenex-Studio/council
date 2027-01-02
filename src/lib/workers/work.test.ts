// @vitest-environment jsdom
import { expect, it } from "vitest";
import type { CloudMonitor, Thread, WebSession, WorkerRow } from "../api.svelte";
import { mockDashboard } from "../dashboardMock";
import { workItems } from "./work";

const now = 10_000_000;
function worker(over: Partial<Thread> = {}): WorkerRow {
  return { project_name: "Test", account_name: "Local", running: true,
    thread: { id: "w1", number: 1, kind: "worker", project_id: "p1", title: "Index", status: "working",
      backend: "codex", generation: 3, worktree_path: "@studio:/code", updated_at: now, cloud: false, ...over } as Thread };
}
it("requires a live process or a matching confirmed stream and never promotes a local observation", () => {
  const data = (w: WorkerRow, online = true) => workItems("p1", [w], null, now, online)[0];
  expect(data(worker())).toMatchObject({ label: "Running", device: "studio", eventAt: null });
  expect(data({ ...worker(), running: false }).label).toBe("Unknown");
  expect(data(worker(), false).label).toBe("Unknown");
  expect(data(worker({ status: "starting" }))).toMatchObject({ label: "Starting", detail: "Waiting for its first response" });
  expect(data(worker({ status: "cloud_pending", cloud: true, backend: "claude" }))).toMatchObject({ label: "Unknown", detail: "Council can't see this web session" });
  const monitor = { state: "live", stream_generation: 3, last_event: now - 8000, last_check: now, disconnected: false } as CloudMonitor;
  const cloud = (over: Partial<CloudMonitor>) => data(worker({ cloud: true, cloud_monitor: { ...monitor, ...over },
    cloud_status: { connectivity: "confirmed", provider_status: "live" } as Thread["cloud_status"] }));
  expect(cloud({})).toMatchObject({ label: "Running", detail: "Live stream", eventAt: now - 8000 });
  for (const over of [{ stream_generation: 2 }, { passive: true }, { disconnected: true }, { state: "stale" as const }]) {
    expect(cloud(over)).toMatchObject({ label: "Unknown", eventAt: now - 8000 });
  }
  expect(cloud({ last_event: now + 10_000 })).toMatchObject({ label: "Unknown", eventAt: null });
  expect(cloud({ state: "connecting" })).toMatchObject({ label: "Starting", detail: "Connecting to Codex" });
});

it("filters projects, separates conflicts and does not turn tentative delivery into a hold", () => {
  const d = mockDashboard(now);
  const items = () => workItems("p1", [worker(), worker({ id: "other-id", project_id: "other", title: "Other" })], d, now, true);
  d.tasks[0].updated_at = now;
  expect(items()[0]).toMatchObject({ conflict: true, label: "Unknown", title: "Index" });
  expect(workItems("other", [worker()], d, now, true)).toEqual([]);
  d.tasks[5].queue_phase = "uncertain";
  expect(items()[5].hold).toBeNull();
  d.tasks[5].queue_phase = "launch_unknown";
  expect(items()[5].label).toBe("On hold");
  d.generated_at -= 31_000;
  expect(items()[5].hold).toBeNull();
  expect(items()[5].task).toBeUndefined();
});

it("handles a long chain, missing owners, finished edges, loops and self-loops without recursion", () => {
  const d = mockDashboard(now);
  d.tasks = Array.from({ length: 6000 }, (_, i) => ({
    ...d.tasks[4], number: i, id: "a" + i, dependencies: ["a" + (i + 1)],
  }));
  d.tasks[5999].dependencies = ["a5998"];
  d.tasks[0].dependencies = ["a0", "missing"];
  const rows = workItems("p1", [], d, now, true);
  expect(rows.filter(r => r.cycle).map(r => r.number)).toEqual([0, 5998, 5999]);
  expect(rows[0].blockers).toEqual(["a0", "missing"]);
  d.tasks[5999].status = "done";
  expect(workItems("p1", [], d, now, true).filter(r => r.cycle).map(r => r.number)).toEqual([0]);
});

it("never clears a dependency because a worker with a missing result was marked done", () => {
  const d = mockDashboard(now);
  d.tasks[0].queue_phase = "worker_missing";
  const items = workItems("p1", [], d, now, true);
  expect(items[0]).toMatchObject({ label: "On hold", finished: false });
  expect(items[5]).toMatchObject({ blockers: ["w1"], label: "Blocked" });
});

it("expires quiet streams even if a cached provider record still says live", () => {
  const stream = worker({ cloud: true, cloud_monitor: {
    state: "live", stream_generation: 3, last_event: now - 1, last_activity: now - 45 * 60_000, disconnected: false,
  } as CloudMonitor, cloud_status: { connectivity: "confirmed", provider_status: "live" } as Thread["cloud_status"] });
  expect(workItems("p1", [stream], null, now, true)[0]).toMatchObject({ label: "Unknown", detail: "Stale · status unknown" });
});

it("does not route a dependency when its dashboard ID belongs to another project's worker", () => {
  const d = mockDashboard(now);
  const items = workItems("p1", [worker({ project_id: "other" })], d, now, true);
  expect(items.some(w => w.id === "w1")).toBe(false);
  expect(items.find(w => w.id === "w6")?.detail).toBe("Dependency unknown");
});

it("says what a Claude web session last showed, and calls it running only after a recent sign", () => {
  const web = (state: WebSession["state"], over: Partial<WebSession> = {}, online = true) => workItems("p1", [worker({ status: "cloud_pending", cloud: true, backend: "claude", session_id: "session_1",
    web_session: { state, sign_at: now - 1000, check_in_at: now - 1000, check_in: "reading the service", pushed_at: null, ended: null, ...over } })], null, now, online)[0];
  expect(web("working")).toMatchObject({ label: "Running", icon: "run", activity: "reading the service", eventAt: now - 1000, webSession: "session_1" });
  expect(web("working").detail).toMatch(/^Checked in at /);
  expect(web("working", { check_in_at: null, check_in: null, pushed_at: now - 1000 }).detail).toMatch(/^Pushed at /);
  expect(web("starting", { sign_at: null, check_in_at: null, check_in: null })).toMatchObject({ label: "Starting", detail: "Waiting for its first check-in" });
  expect(web("quiet")).toMatchObject({ label: "Gone quiet", icon: "unknown" });
  expect(web("quiet").detail).toMatch(/^No sign since /);
  expect(web("quiet", { sign_at: null }).detail).toBe("No sign since it was started");
  expect(web("asked").label).toBe("Waiting");
  expect(web("messaged").label).toBe("Waiting");
  expect(web("finished").label).toBe("Turn finished");
  expect(web("stopped", { ended: "failed rate_limit" })).toMatchObject({ label: "Stopped", detail: "It reached a usage limit" });
  expect(web("stopped", { ended: "finished" }).detail).toBe("Its turn ended without finishing the work");
  expect(web("unread").label).toBe("Unknown");
  expect(web("working", {}, false).label).toBe("Unknown");
});
