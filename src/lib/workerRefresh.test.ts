// @vitest-environment jsdom
// How worker events refresh the worker list: which reads they cause, and that the last update always shows.
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { projects } from "./projects.svelte";
import { api, type Thread, type ThreadEvent, type ThreadStatus, type WorkerRow } from "./api.svelte";

let emit: (event: ThreadEvent) => void;
let reconnect: () => void;
vi.mock("./api.svelte", () => ({
  remoteState: { offline: false },
  onEvent: async (name: string, callback: typeof emit) => {
    if (name === "thread-event") emit = callback;
    if (name === "remote-reconnected") reconnect = callback as () => void;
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

it("backs off while reads fail, however many events come in, and shows the last update without another one", async () => {
  list.mockImplementation(async () => { throw new Error("offline"); });
  // A minute of failed reads under constant events: 1, 2, 4 and then 8 seconds apart.
  for (let i = 0; i < 200; i++) {
    status(`w${i % 30}`, i % 2 ? "working" : "waiting_for_you");
    activity(`w${(i + 7) % 30}`, `step ${i}`);
    await settle(300);
  }
  status("w0", "failed");
  expect(list.mock.calls.length).toBeGreaterThan(5);
  expect(list.mock.calls.length).toBeLessThanOrEqual(11);
  // The burst is over and nothing else will be sent. The connection returns.
  list.mockReset().mockImplementation(async () => snapshot());
  await settle(8300);
  expect(list).toHaveBeenCalledTimes(1);
  expect(projects.workers).toEqual(saved);
});

it("starts the backoff over after a read succeeds", async () => {
  for (let round = 0; round < 2; round++) {
    list.mockClear().mockRejectedValueOnce(new Error("offline")).mockRejectedValueOnce(new Error("offline"));
    status("w0", round ? "failed" : "waiting_for_you");
    await settle(300 + 1000 + 2000);
    expect(list).toHaveBeenCalledTimes(3);
    expect(projects.workers).toEqual(saved);
  }
});

it("reads at once when Remote reconnects, instead of sitting out the backoff", async () => {
  list.mockImplementation(async () => { throw new Error("offline"); });
  status("w0", "failed");
  await settle(20_000);
  list.mockReset().mockImplementation(async () => snapshot());
  reconnect();
  await settle(0);
  expect(list).toHaveBeenCalledTimes(1);
  expect(projects.workers).toEqual(saved);
});

it("still reports a failed read to whoever asked for it", async () => {
  list.mockRejectedValueOnce(new Error("offline"));
  await expect(projects.loadWorkers()).rejects.toThrow("offline");
});

it("recovers from a read that never answers without another event", async () => {
  const reads = slowly();
  status("w0", "failed");
  await settle(300);
  expect(reads).toHaveLength(1);
  await settle(4900);
  expect(reads).toHaveLength(1);
  await settle(100);
  expect(reads).toHaveLength(2);
  reads[1].arrive();
  await settle(0);
  expect(projects.workers).toEqual(saved);
  await settle(120_000);
  expect(reads).toHaveLength(2);
  reads[0].arrive();
  await settle(0);
  expect(projects.workers).toEqual(saved);
});

it("never has more than four reads under way, whoever asks, and answers all of them", async () => {
  const reads = slowly();
  for (let i = 0; i < 400; i++) {
    status(`w${i % 30}`, i % 2 ? "working" : "waiting_for_you");
    await settle(300);
  }
  // Two minutes without any answer.
  expect(reads).toHaveLength(4);
  const asked = Array.from({ length: 10 }, () => projects.loadWorkers());
  expect(reads).toHaveLength(4);
  status("w0", "failed");
  reads[0].fail();
  await settle(0);
  // One read, started after all ten had asked, answers them.
  expect(reads).toHaveLength(5);
  reads[4].arrive();
  await Promise.all(asked);
  await settle(300);
  for (const read of reads) read.arrive();
  await settle(0);
  expect(shown("w0")?.status).toBe("failed");
  expect(projects.workers).toEqual(saved);
});

it("a late reply doesn't put older activity over what is already shown", async () => {
  const reads = slowly();
  activity("w5", "old");
  status("w0", "waiting_for_you");
  await settle(300);
  activity("w5", "newer");
  activity("w6", "newest");
  await settle(300);
  expect(shown("w5")?.last_activity).toBe("newer");
  // Asked for before both, arrives after they are on screen.
  reads[0].arrive();
  await settle(0);
  expect(shown("w0")?.status).toBe("waiting_for_you");
  expect(shown("w5")?.last_activity).toBe("newer");
  expect(shown("w6")?.last_activity).toBe("newest");
  expect(shown("w6")!.updated_at!).toBeGreaterThan(shown("w5")!.updated_at!);
});

it("a late reply keeps newer activity when a later read is still under way or fails", async () => {
  const reads = slowly();
  status("w0", "waiting_for_you");
  await settle(300);
  activity("w5", "newer");
  await settle(300);
  const asked = projects.loadWorkers().catch(() => "failed");
  reads[0].arrive();
  await settle(0);
  expect(shown("w5")?.last_activity).toBe("newer");
  reads[1].fail();
  expect(await asked).toBe("failed");
  expect(shown("w5")?.last_activity).toBe("newer");
  await settle(1000);
  reads[2].arrive();
  await settle(0);
  expect(projects.workers).toEqual(saved);
});

it("a late reply to an unanswered read keeps activity shown since", async () => {
  const reads = slowly();
  status("w0", "waiting_for_you");
  await settle(5300);
  activity("w5", "after both reads began");
  await settle(300);
  expect(reads).toHaveLength(2);
  reads[0].arrive();
  await settle(0);
  expect(shown("w5")?.last_activity).toBe("after both reads began");
  reads[1].arrive();
  await settle(0);
  expect(shown("w5")?.last_activity).toBe("after both reads began");
  await settle(3300);
  reads[2].arrive();
  await settle(0);
  expect(projects.workers).toEqual(saved);
});

it("doesn't carry activity over a turn's end or into a new run", async () => {
  const reads = slowly();
  status("w0", "waiting_for_you");
  await settle(300);
  activity("w5", "of the old turn");
  status("w5", "idle");
  activity("w6", "of the old run");
  reads[0].arrive();
  await settle(300);
  Object.assign(row("w6"), { generation: 2, last_activity: null });
  const asked = projects.loadWorkers();
  reads.at(-1)!.arrive();
  await asked;
  expect(shown("w5")?.last_activity).toBeNull();
  expect(shown("w6")).toEqual(row("w6"));
  for (const read of reads) read.arrive();
});

it("a late reply doesn't bring back the activity of a turn that has ended", async () => {
  const reads = slowly();
  activity("w5", "last step");
  status("w0", "waiting_for_you");
  await settle(300);
  status("w5", "idle");
  // Asked for before the turn ended, so it still has the activity.
  reads[0].arrive();
  await settle(0);
  expect(shown("w0")?.status).toBe("waiting_for_you");
  expect(shown("w5")?.last_activity).toBeNull();
  // The read that covers the end fails. The next one settles it.
  await settle(300);
  reads[1].fail();
  await settle(0);
  expect(shown("w5")?.last_activity).toBeNull();
  await settle(1000);
  reads[2].arrive();
  await settle(0);
  expect(projects.workers).toEqual(saved);
  // Later activity shows again.
  status("w5", "working");
  activity("w5", "next turn");
  await settle(300);
  expect(shown("w5")?.last_activity).toBe("next turn");
  reads[3].arrive();
  await settle(0);
  expect(projects.workers).toEqual(saved);
});

it("a late reply doesn't bring back the activity of a run that was replaced", async () => {
  const reads = slowly();
  activity("w5", "of the first run");
  status("w0", "waiting_for_you");
  await settle(300);
  row("w5").generation = 2;
  status("w5", "starting");
  reads[0].arrive();
  await settle(0);
  expect(shown("w5")?.last_activity).toBeNull();
  await settle(300);
  reads[1].arrive();
  await settle(0);
  expect(projects.workers).toEqual(saved);
});

it.each([0, 1])("shows a final waiting_for_you after three reads that were never answered (reconnects: %s)", async reconnects => {
  const reads = slowly();
  status("w0", "idle");
  await settle(300 + 5000 + 10_000);
  expect(reads).toHaveLength(3);
  // The last event there is. Nothing else will ask for a read.
  status("w0", "waiting_for_you");
  if (reconnects) reconnect();
  await settle(reconnects ? 0 : 15_000);
  expect(reads).toHaveLength(4);
  reads[3].arrive();
  await settle(0);
  expect(shown("w0")?.status).toBe("waiting_for_you");
  expect(projects.workers).toEqual(saved);
  // The three keep their places, and later events still read one at a time.
  status("w1", "failed");
  await settle(300);
  expect(reads).toHaveLength(5);
  reads[4].arrive();
  await settle(0);
  expect(projects.workers).toEqual(saved);
  for (const read of reads) read.arrive();
});

it("keeps the limit across any number of reconnects while requests can't be ended", async () => {
  const reads = slowly();
  status("w0", "failed");
  let asked!: Promise<void>;
  for (let i = 0; i < 20; i++) {
    reconnect();
    asked = projects.loadWorkers();
    await settle(20_000);
    expect(reads.length).toBeLessThanOrEqual(4);
  }
  expect(reads).toHaveLength(4);
  status("w0", "waiting_for_you");
  // One place comes free: the queued read takes it, and shows the last update.
  reads[1].fail();
  await settle(0);
  expect(reads).toHaveLength(5);
  reads[4].arrive();
  await asked;
  expect(shown("w0")?.status).toBe("waiting_for_you");
  await settle(300);
  for (const read of reads) read.arrive();
  await settle(0);
  expect(projects.workers).toEqual(saved);
});

/** Requests that end when they are given up, as fetch does. */
function cancellable() {
  const reads: { arrive: () => void; ended: boolean }[] = [];
  list.mockImplementation(signal => new Promise((resolve, reject) => {
    const rows = snapshot();
    const read = { ended: false, arrive: () => { read.ended = true; resolve(rows); } };
    signal!.addEventListener("abort", () => { read.ended = true; reject("Cancelled"); });
    reads.push(read);
  }));
  return { reads, open: () => reads.filter(r => !r.ended).length };
}

it("gives up lost requests on a reconnect, and one read answers everybody who was waiting", async () => {
  const { reads, open } = cancellable();
  status("w0", "waiting_for_you");
  await settle(20_000);
  const asked = [projects.loadWorkers(), projects.loadWorkers()];
  expect(open()).toBe(4);
  reconnect();
  await settle(0);
  // Only the new one: answers from before the gap would be dropped.
  expect(open()).toBe(1);
  expect(reads).toHaveLength(5);
  // Again before the answer: still one.
  reconnect();
  await settle(0);
  expect(open()).toBe(1);
  reads.at(-1)!.arrive();
  await Promise.all(asked);
  expect(projects.workers).toEqual(saved);
  await settle(60_000);
  expect(reads).toHaveLength(6);
});

it("keeps trying within the limit when no read is ever answered, and shows the last update once one is", async () => {
  const { reads, open } = cancellable();
  status("w0", "waiting_for_you");
  for (let i = 0; i < 600; i++) {
    await settle(1000);
    expect(open()).toBeLessThanOrEqual(4);
  }
  expect(reads.length).toBeGreaterThan(4);
  // No faster than one every 15 seconds once it is at the limit.
  expect(reads.length).toBeLessThan(600 / 15 + 5);
  reads.at(-1)!.arrive();
  await settle(0);
  // The older ones can't add anything, so they are given up.
  expect(open()).toBe(0);
  expect(projects.workers).toEqual(saved);
  // Nothing more is read, however long it waits.
  const asked = reads.length;
  await settle(7_200_000);
  expect(reads).toHaveLength(asked);
});

it("stops reading once this device isn't paired any more", async () => {
  list.mockImplementation(async () => { throw "This device isn't paired with Council."; });
  status("w0", "failed");
  await settle(300);
  expect(list).toHaveBeenCalledTimes(1);
  await settle(600_000);
  // The event stream can outlive the pairing for a while.
  for (let i = 0; i < 100; i++) {
    status(`w${i % 30}`, "waiting_for_you");
    activity(`w${(i + 7) % 30}`, "still sent");
    await settle(300);
  }
  expect(list).toHaveBeenCalledTimes(1);
  expect(vi.getTimerCount()).toBe(0);
  // Whoever asks still gets the answer, and a read that works starts it again.
  await expect(projects.loadWorkers()).rejects.toContain("isn't paired");
  list.mockReset().mockImplementation(async () => snapshot());
  await projects.loadWorkers();
  status("w0", "stopped");
  await settle(300);
  expect(list).toHaveBeenCalledTimes(2);
  expect(projects.workers).toEqual(saved);
});

it("shows what was missed when a device is paired and connected again", async () => {
  list.mockRejectedValueOnce("This device isn't paired with Council.");
  status("w0", "failed");
  await settle(60_000);
  expect(list).toHaveBeenCalledTimes(1);
  reconnect();
  await settle(0);
  expect(list).toHaveBeenCalledTimes(2);
  expect(projects.workers).toEqual(saved);
});

it.each(["restarted", "requeued at generation 0"])("keeps an ended run's activity away while a new run reports, through a late reply and a failed read (%s)", async how => {
  row("w5").generation = 4;
  await projects.loadWorkers();
  const reads = slowly();
  activity("w5", "of the old run");
  status("w0", "waiting_for_you");
  await settle(300);
  const t = row("w5");
  if (how === "restarted") {
    t.generation = 5;
    status("w5", "starting");
  } else {
    Object.assign(t, { generation: 0, status: "queued", last_activity: null });
    emit({ thread_id: "w5", kind: "process", generation: 0, running: false, requeued: true });
    emit({ thread_id: "w5", kind: "status", status: "queued", project_id: t.project_id });
  }
  status("w5", "working");
  activity("w5", "of the new run");
  // Asked for before the restart: its row is still the old run's.
  reads[0].arrive();
  await settle(0);
  expect(shown("w5")).toMatchObject({ generation: 4, last_activity: null });
  await settle(300);
  reads[1].fail();
  await settle(0);
  expect(shown("w5")).toMatchObject({ generation: 4, last_activity: null });
  activity("w5", "more of the new run");
  await settle(1000);
  expect(shown("w5")?.last_activity).toBeNull();
  reads[2].arrive();
  await settle(0);
  expect(projects.workers).toEqual(saved);
  expect(shown("w5")?.last_activity).toBe("more of the new run");
  await settle(3300);
  for (const read of reads) read.arrive();
});

it("takes a new run's activity as the end of the old one, even when the start was missed", async () => {
  const reads = slowly();
  activity("w5", "of the old run");
  status("w0", "waiting_for_you");
  await settle(300);
  row("w5").generation = 2;
  activity("w5", "of the new run");
  reads[0].arrive();
  await settle(0);
  expect(shown("w5")).toMatchObject({ generation: 1, last_activity: null });
  await settle(300);
  reads[1].arrive();
  await settle(0);
  expect(projects.workers).toEqual(saved);
});

/** Every reply takes `ms`, and carries the state from when it was asked for. Giving a request up ends it. */
function taking(ms: number) {
  const seen = { asked: 0, open: 0, peak: 0, givenUp: 0 };
  list.mockImplementation(signal => new Promise((resolve, reject) => {
    const rows = snapshot();
    seen.asked++;
    seen.peak = Math.max(seen.peak, ++seen.open);
    const reply = setTimeout(() => { seen.open--; resolve(rows); }, ms);
    signal!.addEventListener("abort", () => {
      clearTimeout(reply);
      seen.open--;
      seen.givenUp++;
      reject("Cancelled");
    }, { once: true });
  }));
  return seen;
}

it.each([6_000, 30_000, 90_000, 300_000])("shows a last update when every reply takes %i ms, and then stops reading", async ms => {
  const seen = taking(ms);
  status("w0", "failed");
  await settle(300 + ms * 2);
  expect(shown("w0")?.status).toBe("failed");
  // It comes while older reads are still on their way.
  status("w1", "waiting_for_you");
  await settle(40_000);
  status("w2", "failed");
  await settle(ms * 6);
  expect(projects.workers).toEqual(saved);
  expect(seen.peak).toBeLessThanOrEqual(4);
  expect(seen.open).toBe(0);
  // Quiet again: no reads without a reason.
  const asked = seen.asked;
  await settle(3_600_000);
  expect(seen.asked).toBe(asked);
});

it("keeps up with a steady stream of events when every reply takes 90 seconds", async () => {
  const seen = taking(90_000);
  let changed = 0, late = 0;
  const waiting = new Map<string, number>();
  for (let second = 0; second < 1800; second++) {
    if (second % 60 === 0) {
      const id = `w${changed++ % 30}`;
      status(id, changed % 2 ? "failed" : "waiting_for_you");
      waiting.set(id, second);
    }
    activity(`w${(second * 7) % 30}`, `step ${second}`);
    await settle(1000);
    for (const [id, since] of waiting) {
      if (shown(id)?.status === row(id).status) waiting.delete(id);
      else late = Math.max(late, second - since);
    }
  }
  expect(late).toBeLessThan(300);
  expect(seen.peak).toBeLessThanOrEqual(4);
  await settle(600_000);
  expect(projects.workers).toEqual(saved);
});

it.each([15_000, 20_000, 45_000])("marks the rows as out of date while Remote reconnects every %i ms and replies take 90 seconds, then shows the last update", async every => {
  const seen = taking(90_000);
  status("w0", "failed");
  for (let waited = 0; waited < 600_000; waited += every) {
    reconnect();
    await settle(every);
    // An answer from before a reconnect may miss changes, so none counts as current.
    expect(projects.workersStale).toBe(true);
    expect(seen.open).toBeLessThanOrEqual(4);
  }
  status("w13", "waiting_for_you");
  // The connection holds: the reply under way ends the gap, and the one after it has the last event.
  await settle(180_300);
  expect(projects.workersStale).toBe(false);
  expect(shown("w0")?.status).toBe("failed");
  expect(shown("w13")?.status).toBe("waiting_for_you");
  expect(seen.peak).toBeLessThanOrEqual(4);
  await settle(600_000);
  expect(projects.workers).toEqual(saved);
  expect(seen.open).toBe(0);
});

it("still notices a lost request within minutes after a reply that took hours", async () => {
  const reads = slowly();
  status("w0", "failed");
  await settle(300);
  await settle(4 * 3_600_000);
  for (const read of reads) read.arrive();
  await settle(0);
  const before = reads.length;
  // This one is lost. Nothing else happens.
  status("w1", "failed");
  await settle(300);
  await settle(600_000);
  expect(reads.length).toBeGreaterThan(before + 1);
  list.mockReset().mockImplementation(async () => snapshot());
  for (const read of reads) read.arrive();
  await settle(0);
  expect(projects.workers).toEqual(saved);
  // Let the timer planned for the slow reads run out.
  await settle(1_200_000);
});

it("shows what changed entirely during a short disconnect, in its own project only", async () => {
  // Nothing is being read and nothing is due: no event says that anything changed.
  await settle(60_000);
  expect(list).not.toHaveBeenCalled();
  const inProject = (id: string) => structuredClone(projects.workers.filter(w => w.thread.project_id === id));
  const untouched = Array.from({ length: 12 }, (_, i) => `p${i}`).filter(id => id !== "p5" && id !== "p6");
  const before = untouched.map(inProject);
  Object.assign(row("w5"), { status: "waiting_for_you", updated_at: ++clock });
  Object.assign(row("w6"), { status: "failed", updated_at: ++clock });
  reconnect();
  await settle(0);
  expect(list).toHaveBeenCalledTimes(1);
  expect(shown("w5")).toMatchObject({ project_id: "p5", status: "waiting_for_you" });
  expect(shown("w6")).toMatchObject({ project_id: "p6", status: "failed" });
  expect(untouched.map(inProject)).toEqual(before);
  expect(projects.workers).toEqual(saved);
});

it("a reply from before a disconnect can't put any project back", async () => {
  const reads = slowly();
  activity("w5", "before the disconnect");
  status("w6", "waiting_for_you");
  await settle(300);
  expect(reads).toHaveLength(1);
  // Missed: one project's worker ended, another project's worker moved on.
  Object.assign(row("w5"), { status: "idle", last_activity: null, updated_at: ++clock });
  Object.assign(row("w6"), { status: "working", last_activity: "after the answer", updated_at: ++clock });
  reconnect();
  await settle(0);
  expect(reads).toHaveLength(2);
  reads[1].arrive();
  await settle(0);
  expect(projects.workers).toEqual(saved);
  reads[0].arrive();
  await settle(0);
  expect(projects.workers).toEqual(saved);
});

it("tries again by itself when the read after a disconnect fails", async () => {
  Object.assign(row("w5"), { status: "failed", updated_at: ++clock });
  list.mockRejectedValueOnce(new Error("offline"));
  reconnect();
  await settle(0);
  expect(shown("w5")?.status).toBe("working");
  await settle(1000);
  expect(projects.workers).toEqual(saved);
  expect(list).toHaveBeenCalledTimes(2);
});
