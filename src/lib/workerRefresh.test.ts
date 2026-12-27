// @vitest-environment jsdom
// How worker events refresh the worker list: which reads they cause, and that the last update always shows.
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { projects } from "./projects.svelte";
import { api, type Thread, type ThreadEvent, type ThreadStatus, type WorkerRow } from "./api.svelte";

let emit: (event: ThreadEvent) => void;
vi.mock("./api.svelte", () => ({
  onEvent: async (name: string, callback: typeof emit) => {
    if (name === "thread-event") emit = callback;
  },
  api: { projectsList: async () => [], decisionsOpen: async () => [], workersList: vi.fn(async () => []) },
}));

// What Council has saved. A read returns a copy from when it started, as SQLite would.
let saved: WorkerRow[];
const list = vi.mocked(api.workersList);
const snapshot = () => structuredClone(saved);
const row = (id: string) => saved.find(w => w.thread.id === id)!.thread;
const shown = (id: string) => projects.workers.find(w => w.thread.id === id)?.thread;
const settle = (ms: number) => vi.advanceTimersByTimeAsync(ms);
let clock = 0;

function about(t: Thread) {
  return { thread_id: t.id, generation: t.generation, project_id: t.project_id, account_id: t.account_id, thread_kind: t.kind };
}
function activity(id: string, text: string) {
  const t = row(id);
  Object.assign(t, { last_activity: text, updated_at: ++clock });
  emit({ ...about(t), kind: "activity", text });
}
function status(id: string, value: ThreadStatus) {
  const t = row(id);
  Object.assign(t, { status: value, updated_at: ++clock });
  if (value !== "working" && value !== "waiting_for_you") t.last_activity = null;
  emit({ ...about(t), kind: "status", status: value });
}
/** Replies that arrive when the test says so, each with the state from when it was asked for. */
function slowly() {
  const reads: { arrive: () => void; fail: () => void }[] = [];
  list.mockImplementation(() => new Promise((resolve, reject) => {
    const rows = snapshot();
    reads.push({ arrive: () => resolve(rows), fail: () => reject(new Error("offline")) });
  }));
  return reads;
}

beforeEach(async () => {
  vi.useFakeTimers();
  clock = 1000;
  saved = Array.from({ length: 400 }, (_, i) => ({
    thread: { id: `w${i}`, project_id: `p${i % 12}`, number: i + 1, status: i < 30 ? "working" : "done", generation: 1,
      account_id: "a", kind: "worker", last_activity: null, updated_at: i, branch: null } as Thread,
    project_name: "", account_name: "", running: i < 30, archived: i === 50, review_of: i === 1 ? "w0" : null,
  }) as unknown as WorkerRow);
  list.mockReset().mockImplementation(async () => snapshot());
  await projects.init();
  await projects.loadWorkers();
  list.mockClear();
});
afterEach(async () => {
  // Nothing may be left running for the next test.
  list.mockReset().mockImplementation(async () => snapshot());
  await settle(60_000);
  expect(vi.getTimerCount()).toBe(0);
  vi.useRealTimers();
});

it("shows 30 busy workers' activity without re-reading every worker each time", async () => {
  const idle = shown("w200"), review = projects.reviewOf, archived = projects.archived;
  for (let second = 0; second < 9; second++) {
    for (let i = 0; i < 30; i++) {
      activity(`w${i}`, `step ${second}`);
      await settle(1000 / 30);
    }
  }
  await settle(300);
  // Once every 300 ms would be about 30 reads.
  expect(list.mock.calls.length).toBeLessThanOrEqual(3);
  expect(list.mock.calls.length).toBeGreaterThan(0);
  for (let i = 0; i < 30; i++) expect(shown(`w${i}`)?.last_activity).toBe("step 8");
  await settle(3300);
  expect(projects.workers).toEqual(saved);
  expect(shown("w200")).toEqual(idle);
  expect(projects.reviewOf).toEqual(review);
  expect(projects.archived).toEqual(archived);
});

it("applies activity in event order, to its own project and row only", async () => {
  const before = projects.workers;
  activity("w3", "first");
  activity("w4", "other");
  activity("w3", "second");
  await settle(300);
  expect(list).not.toHaveBeenCalled();
  expect(shown("w3")?.last_activity).toBe("second");
  expect(shown("w4")?.last_activity).toBe("other");
  // The latest event sorts first, as it does with the saved times.
  expect(shown("w3")!.updated_at!).toBeGreaterThan(shown("w4")!.updated_at!);
  expect(shown("w4")!.updated_at!).toBeGreaterThan(Math.max(...before.map(w => w.thread.updated_at!)));
  expect(projects.threads.p3.find(t => t.id === "w3")).toBe(shown("w3"));
  expect(projects.workers.filter((w, i) => w !== before[i]).map(w => w.thread.id)).toEqual(["w3", "w4"]);
});

it("confirms applied activity with one full read, which also shows changes that sent no event", async () => {
  row("w9").branch = "saved/without-an-event";
  activity("w3", "last step");
  await settle(300);
  expect(list).not.toHaveBeenCalled();
  await settle(3000);
  expect(list).toHaveBeenCalledTimes(1);
  expect(projects.workers).toEqual(saved);
  await settle(60_000);
  expect(list).toHaveBeenCalledTimes(1);
});

it.each(["status", "process", "pr", "cloud_monitor"] as const)("a %s event still reads the list within 300 ms", async kind => {
  const t = row("w3");
  activity("w3", "earlier");
  t.status = "waiting_for_you";
  if (kind === "status") status("w3", "waiting_for_you");
  else if (kind === "process") emit({ ...about(t), kind, generation: 1, running: true });
  else if (kind === "pr") emit({ ...about(t), kind, url: "https://example.invalid/1" });
  else emit({ ...about(t), kind, monitor: { state: "live" } as never, session_id: null });
  await settle(300);
  expect(list).toHaveBeenCalledTimes(1);
  expect(projects.workers).toEqual(saved);
});

it.each(["unknown worker", "newer run", "no run"] as const)("reads the list when activity can't be placed (%s)", async which => {
  if (which === "unknown worker") saved.push({ ...structuredClone(saved[0]), thread: { ...row("w0"), id: "new", number: 999 } });
  if (which === "newer run") row("w0").generation = 2;
  const t = row(which === "unknown worker" ? "new" : "w0");
  t.last_activity = "placed by the read";
  emit({ ...about(t), generation: which === "no run" ? undefined : t.generation, kind: "activity", text: "placed by the read" });
  await settle(300);
  expect(list).toHaveBeenCalledTimes(1);
  expect(projects.workers).toEqual(saved);
});

it("doesn't put a seat's activity on the worker list", async () => {
  const before = projects.workers;
  emit({ thread_id: "coordinator", project_id: "p1", generation: 4, thread_kind: "coordinator", kind: "activity", text: "thinking" });
  await settle(300);
  expect(list).not.toHaveBeenCalled();
  expect(projects.workers.map(w => w.thread)).toEqual(before.map(w => w.thread));
});

it("has one background read under way at a time and reads once more for what came in meanwhile", async () => {
  const reads = slowly();
  status("w0", "waiting_for_you");
  await settle(300);
  expect(reads).toHaveLength(1);
  for (let i = 1; i < 12; i++) {
    status(`w${i}`, "waiting_for_you");
    activity(`w${i + 12}`, "meanwhile");
    await settle(300);
  }
  expect(reads).toHaveLength(1);
  reads[0].arrive();
  await settle(0);
  // The slow snapshot shows at once, and the read for the rest has started.
  expect(shown("w0")?.status).toBe("waiting_for_you");
  expect(shown("w11")?.status).toBe("working");
  expect(reads).toHaveLength(2);
  reads[1].arrive();
  await settle(0);
  expect(projects.workers).toEqual(saved);
  await settle(60_000);
  expect(reads).toHaveLength(2);
});

it("keeps activity that arrives during a read on top of the older snapshot", async () => {
  const reads = slowly();
  status("w0", "waiting_for_you");
  await settle(300);
  activity("w5", "newer than the read");
  reads[0].arrive();
  await settle(300);
  expect(reads).toHaveLength(1);
  expect(shown("w0")?.status).toBe("waiting_for_you");
  expect(shown("w5")?.last_activity).toBe("newer than the read");
  await settle(3000);
  reads[1].arrive();
  await settle(0);
  expect(projects.workers).toEqual(saved);
});

it("a read the user asked for starts at once, and an older reply can't replace it", async () => {
  const reads = slowly();
  status("w0", "waiting_for_you");
  await settle(300);
  row("w0").status = "stopped";
  const asked = projects.loadWorkers();
  expect(reads).toHaveLength(2);
  reads[1].arrive();
  await asked;
  expect(shown("w0")?.status).toBe("stopped");
  reads[0].arrive();
  await settle(0);
  expect(shown("w0")?.status).toBe("stopped");
});

it("retries a failed read by itself, so the last update still shows", async () => {
  list.mockRejectedValueOnce(new Error("offline")).mockRejectedValueOnce(new Error("offline"));
  activity("w1", "covered by the failed read");
  status("w0", "failed");
  await settle(300);
  expect(shown("w0")?.status).toBe("working");
  await settle(3000);
  expect(list).toHaveBeenCalledTimes(3);
  expect(projects.workers).toEqual(saved);
  await settle(60_000);
  expect(list).toHaveBeenCalledTimes(3);
});

it("stops retrying after five attempts, and the next event reads again", async () => {
  list.mockImplementation(async () => { throw new Error("offline"); });
  status("w0", "failed");
  await settle(120_000);
  expect(list).toHaveBeenCalledTimes(6);
  list.mockImplementation(async () => snapshot());
  // Even activity alone, which would otherwise need no read.
  activity("w1", "back");
  await settle(300);
  expect(list).toHaveBeenCalledTimes(7);
  expect(projects.workers).toEqual(saved);
});

it("still reports a failed read to whoever asked for it", async () => {
  list.mockRejectedValueOnce(new Error("offline"));
  await expect(projects.loadWorkers()).rejects.toThrow("offline");
});

it("a read that never answers doesn't hold up later ones", async () => {
  const reads = slowly();
  status("w0", "waiting_for_you");
  await settle(300);
  status("w1", "waiting_for_you");
  await settle(4000);
  expect(reads).toHaveLength(1);
  await settle(1000);
  expect(reads).toHaveLength(2);
  reads[1].arrive();
  await settle(0);
  expect(projects.workers).toEqual(saved);
  reads[0].arrive();
  await settle(0);
  expect(projects.workers).toEqual(saved);
});
