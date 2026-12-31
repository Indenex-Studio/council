// @vitest-environment jsdom
import { afterEach, beforeAll, beforeEach, expect, it, vi } from "vitest";
import { flushSync, mount, unmount } from "svelte";
import type { Thread, WorkerRow } from "../api.svelte";

// Council Remote as served: no Tauri, the browser's fetch and one event stream.
// Nothing here writes to the project store. Every row arrives as an answer.
const net = vi.hoisted(() => {
  vi.stubEnv("DEV", false);
  const net = {
    sources: [] as EventSource[],
    calls: [] as string[],
    workers: (): unknown => [],
    projects: (): unknown => ({ ok: [] }),
    /** Ends every request without an answer yet. Until then a given up one may still answer late. */
    end: new Set<() => void>(),
  };
  vi.stubGlobal("EventSource", class extends EventTarget {
    static CLOSED = 2;
    readyState = 1;
    constructor() {
      super();
      net.sources.push(this as unknown as EventSource);
    }
  });
  const ending = async (answer: unknown) => {
    let end!: () => void;
    const ended = new Promise<never>((_, reject) => (end = () => reject(new TypeError("Failed to fetch"))));
    net.end.add(end);
    try { return await Promise.race([answer, ended]); } finally { net.end.delete(end); }
  };
  const empty: Record<string, unknown> = { projects_list: [], decisions_open: [], chats_list: [] };
  vi.stubGlobal("fetch", async (url: string) => {
    const cmd = url.split("/").pop()!;
    net.calls.push(cmd);
    const answer = cmd === "workers_list" ? await ending(net.workers())
      : cmd === "projects_list" ? await net.projects() : { ok: empty[cmd] ?? null };
    return { status: 200, json: async () => answer };
  });
  return net;
});

import { api, isRemote, remoteState } from "../api.svelte";
import { app } from "../state.svelte";
import { projects } from "../projects.svelte";
import WorkersPane from "../WorkersPane.svelte";
import Workspace from "./Workspace.svelte";

const target = document.createElement("main");
let views: ReturnType<typeof mount>[] = [];
const worker = (number: number, status: string, running: boolean): WorkerRow => ({
  project_name: "Test", account_name: "Seat", running,
  thread: { id: "w" + number, number, title: "Task " + number, project_id: "p1", kind: "worker",
    backend: "claude", status, cloud: false, updated_at: 1000 } as Thread,
});
const list = (status = "working", running = true) => ({ ok: [worker(1, status, running), worker(2, "queued", false)] });
const requests = () => net.calls.filter(c => c === "workers_list").length;
const status = (n: number) => [...target.querySelectorAll(".wrow")]
  .find(r => r.querySelector(".num")!.textContent === "T" + n)!.querySelector(".status")!.textContent!.replace(/\s+/g, " ").trim();
const wait = async (ms = 0) => { await vi.advanceTimersByTimeAsync(ms); flushSync(); };
const minutes = 60_000;

const drop = () => { net.sources[0].onerror!(new Event("error")); flushSync(); };
const reopen = () => { net.sources[0].onopen!(new Event("open")); flushSync(); };
async function outage(ms = 2000) {
  drop();
  await wait(ms);
  reopen();
}
function deferred() {
  let resolve!: (answer: unknown) => void, reject!: (e: unknown) => void;
  const promise = new Promise((yes, no) => { resolve = yes; reject = no; });
  return { promise, resolve, reject };
}
function show(component: typeof WorkersPane | typeof Workspace, props = {}) {
  const view = mount(component as typeof Workspace, { target, props: props as { projectId: string } });
  views.push(view);
  flushSync();
}
const unknown = () => {
  expect(status(1)).toBe("Unknown · No current update");
  expect(status(2)).toBe("Unknown · Last recorded as queued");
};
const known = () => {
  expect(status(1)).toBe("Running · Process confirmed");
  expect(status(2)).toContain("Queued");
};

beforeAll(async () => {
  vi.useFakeTimers();
  net.workers = () => list();
  await projects.init();
  net.sources[0].onopen!(new Event("open"));
  expect(isRemote).toBe(true);
});
beforeEach(async () => {
  document.body.append(target);
  // What waits is folded away until it is asked for.
  localStorage.setItem("council.notRunning", "open");
  net.workers = () => list();
  await projects.loadWorkers();
  app.view = { kind: "project", id: "p1", section: "chat" };
  net.calls.length = 0;
});
afterEach(async () => {
  for (const view of views) await unmount(view);
  views = [];
  // Settle whatever a test left failed or lost.
  net.projects = () => ({ ok: [] });
  net.workers = () => list();
  for (const end of net.end) end();
  await outage(10);
  await wait(minutes);
  target.remove();
  target.replaceChildren();
  app.view = { kind: "ask" };
  expect(net.sources).toHaveLength(1);
});

it("asks for the workers once after a short drop, stays Unknown until the answer and then shows it", async () => {
  show(WorkersPane);
  known();
  expect(requests()).toBe(0);
  drop();
  unknown();
  await wait(2000);
  expect(requests()).toBe(0);

  const answer = deferred();
  net.workers = () => answer.promise;
  reopen();
  expect(remoteState.offline).toBe(false);
  await wait(4900);
  expect(requests()).toBe(1);
  unknown();

  answer.resolve(list("idle", false));
  await wait();
  expect(status(1)).toContain("Turn finished");
  expect(status(2)).toContain("Queued");
  // Quiet workers send no events. Nothing polls in their place.
  await wait(10 * minutes);
  expect(requests()).toBe(1);
  expect(status(1)).toContain("Turn finished");
});

it("asks again after the network fails the request, and stops once it is answered", async () => {
  show(WorkersPane);
  let failures = 2;
  net.workers = () => { if (failures-- > 0) throw new TypeError("Failed to fetch"); return list(); };
  await outage();
  await wait();
  expect(requests()).toBe(1);
  expect(remoteState.offline).toBe(true);
  unknown();
  await wait(1000);
  expect(requests()).toBe(2);
  unknown();
  await wait(3000);
  expect(requests()).toBe(3);
  expect(remoteState.offline).toBe(false);
  known();
  await wait(10 * minutes);
  expect(requests()).toBe(3);
});

it("asks again after Council answers the request with an error", async () => {
  show(WorkersPane);
  net.workers = () => ({ error: "Council is busy" });
  await outage();
  await wait();
  expect(remoteState.offline).toBe(false);
  expect(requests()).toBe(1);
  unknown();
  net.workers = () => list();
  await wait(1000);
  expect(requests()).toBe(2);
  known();
  await wait(10 * minutes);
  expect(requests()).toBe(2);
});

it("gives up on a request that keeps failing instead of polling, and recovers on the next reconnect", async () => {
  show(WorkersPane);
  net.workers = () => ({ error: "Council is busy" });
  await outage();
  await wait(minutes);
  const tried = requests();
  expect(tried).toBe(5);
  await wait(30 * minutes);
  expect(requests()).toBe(tried);
  unknown();
  net.workers = () => list();
  await outage();
  await wait();
  expect(requests()).toBe(tried + 1);
  known();
});

it("lets a worker event's own request end the wait, without a second one", async () => {
  show(WorkersPane);
  net.workers = () => ({ error: "Council is busy" });
  await outage();
  await wait();
  net.workers = () => list();
  net.sources[0].onmessage!(new MessageEvent("message", { data: JSON.stringify({ name: "thread-event",
    payload: { kind: "activity", thread_id: "w1", project_id: "p1", account_id: "a", generation: 1, text: "Reading" } }) }));
  await wait(300);
  expect(requests()).toBe(2);
  known();
  await wait(10 * minutes);
  expect(requests()).toBe(2);
});

it("doesn't take an answer requested before the drop as confirmation", async () => {
  show(WorkersPane);
  const before = deferred(), after = deferred();
  net.workers = () => before.promise;
  const early = projects.loadWorkers();
  net.workers = () => after.promise;
  await outage();
  before.resolve(list());
  await early;
  await wait();
  expect(requests()).toBe(2);
  unknown();
  after.resolve(list());
  await wait();
  known();
  expect(requests()).toBe(2);
});

it("asks again when the connection drops a second time before the first answer", async () => {
  show(WorkersPane);
  const first = deferred(), second = deferred();
  net.workers = () => first.promise;
  await outage();
  net.workers = () => second.promise;
  await outage();
  expect(requests()).toBe(2);
  first.resolve(list());
  await wait();
  unknown();
  second.resolve(list("idle", false));
  await wait();
  expect(status(1)).toContain("Turn finished");
  expect(requests()).toBe(2);
});

it("shares one request between the pane and the open monitor", async () => {
  show(WorkersPane);
  show(Workspace, { projectId: "p1" });
  await wait();
  known();
  net.calls.length = 0;
  const answer = deferred();
  net.workers = () => answer.promise;
  await outage();
  await wait();
  expect(requests()).toBe(1);
  unknown();
  answer.resolve(list());
  await wait();
  known();
  expect(target.querySelector(".workspace")!.textContent).toContain("Process confirmed");
  await wait(10 * minutes);
  expect(requests()).toBe(1);
});

it("clears the monitor's failed refresh once the request succeeds", async () => {
  show(Workspace, { projectId: "p1" });
  await wait();
  net.calls.length = 0;
  net.workers = () => ({ error: "Council is busy" });
  await outage();
  await wait();
  const monitor = target.querySelector(".workspace")!;
  expect(monitor.textContent).toContain("Refresh failed.");
  expect(monitor.textContent).not.toContain("Process confirmed");
  net.workers = () => list();
  await wait(1000);
  expect(requests()).toBe(2);
  expect(monitor.textContent).not.toContain("Refresh failed.");
  expect(monitor.textContent).toContain("Process confirmed");
});

it("shows a pane opened during the wait as Unknown too", async () => {
  const answer = deferred();
  net.workers = () => answer.promise;
  await outage();
  show(WorkersPane);
  unknown();
  answer.resolve(list());
  await wait();
  known();
  expect(requests()).toBe(1);
});

it("recovers when another request failed while the event stream stayed open", async () => {
  show(WorkersPane);
  const online = globalThis.fetch;
  vi.stubGlobal("fetch", async () => { throw new TypeError("Failed to fetch"); });
  await expect(api.projectsList()).rejects.toContain("Can't reach Council");
  vi.stubGlobal("fetch", online);
  flushSync();
  unknown();
  await wait(minutes);
  expect(requests()).toBe(0);
  await api.projectsList();
  await wait();
  expect(requests()).toBe(1);
  known();
  await wait(10 * minutes);
  expect(requests()).toBe(1);
});

const event = () => net.sources[0].onmessage!(new MessageEvent("message", { data: JSON.stringify({ name: "thread-event",
  payload: { kind: "activity", thread_id: "w1", project_id: "p1", account_id: "a", generation: 1, text: "Reading" } }) }));
const monitor = () => target.querySelector(".workspace")!.textContent!;

it.each([
  ["a finished status", list("done", false), "reconnect"],
  ["a failed status", list("failed", false), "reconnect"],
  ["no workers", { ok: [] }, "reconnect"],
  ["a finished status", list("done", false), "drop"],
  ["a failed status", list("failed", false), "drop"],
  ["no workers", { ok: [] }, "drop"],
])("drops an answer with %s requested before the drop (%#)", async (_, stale, when) => {
  show(WorkersPane);
  const before = deferred(), after = deferred();
  net.workers = () => before.promise;
  const early = projects.loadWorkers();
  const answer = async () => { before.resolve(stale); await early; await wait(); };
  net.workers = () => after.promise;
  drop();
  if (when === "drop") { await answer(); unknown(); }
  await wait(2000);
  reopen();
  if (when === "reconnect") await answer();
  unknown();
  expect(requests()).toBe(2);
  after.resolve(list());
  await wait();
  known();
  await wait(10 * minutes);
  expect(requests()).toBe(2);
});

it("keeps the newer list when the answer requested before the drop arrives last", async () => {
  show(WorkersPane);
  const before = deferred();
  net.workers = () => before.promise;
  const early = projects.loadWorkers();
  net.workers = () => list();
  await outage();
  await wait();
  known();
  before.resolve({ ok: [] });
  await early;
  await wait();
  known();
  expect(requests()).toBe(2);
});

it.each([
  ["Council's error", (d: ReturnType<typeof deferred>) => d.resolve({ error: "Council is busy" })],
  ["a network failure", (d: ReturnType<typeof deferred>) => d.reject(new TypeError("Failed to fetch"))],
])("ignores %s for a reconnect request that a newer list already answered", async (_, fail) => {
  show(WorkersPane);
  show(Workspace, { projectId: "p1" });
  await wait();
  net.calls.length = 0;
  const older = deferred();
  net.workers = () => older.promise;
  await outage();
  await wait();
  expect(requests()).toBe(1);
  net.workers = () => list();
  event();
  await wait(300);
  expect(requests()).toBe(2);
  fail(older);
  await wait();
  expect(remoteState.offline).toBe(false);
  expect(monitor()).not.toMatch(/Refresh failed|Disconnected/);
  expect(monitor()).toContain("Process confirmed");
  known();
  await wait(10 * minutes);
  expect(requests()).toBe(2);
  known();
});

it.each([
  ["Council's error", (d: ReturnType<typeof deferred>) => d.resolve({ error: "Council is busy" })],
  ["a network failure", (d: ReturnType<typeof deferred>) => d.reject(new TypeError("Failed to fetch"))],
])("ignores %s for a request sent before the drop, once reconnected", async (_, fail) => {
  const older = deferred();
  net.workers = () => older.promise;
  show(WorkersPane);
  show(Workspace, { projectId: "p1" });
  await wait();
  const after = deferred();
  net.workers = () => after.promise;
  await outage();
  fail(older);
  await wait();
  expect(remoteState.offline).toBe(false);
  expect(monitor()).not.toMatch(/Refresh failed|Disconnected/);
  unknown();
  after.resolve(list());
  await wait();
  known();
  expect(monitor()).toContain("Process confirmed");
  await wait(10 * minutes);
  expect(requests()).toBe(2);
});

it("clears an older failure when the newer list arrives after it", async () => {
  show(Workspace, { projectId: "p1" });
  await wait();
  net.calls.length = 0;
  const older = deferred(), newer = deferred();
  net.workers = () => older.promise;
  await outage();
  net.workers = () => newer.promise;
  event();
  await wait(300);
  older.resolve({ error: "Council is busy" });
  await wait();
  expect(monitor()).toContain("Refresh failed.");
  newer.resolve(list());
  await wait();
  expect(monitor()).not.toContain("Refresh failed.");
  expect(monitor()).toContain("Process confirmed");
  await wait(10 * minutes);
  expect(requests()).toBe(2);
});

it("stays Unknown while the stream is down, even if a request gets through", async () => {
  show(WorkersPane);
  drop();
  await projects.loadWorkers();
  await wait();
  expect(remoteState.offline).toBe(false);
  unknown();
  net.calls.length = 0;
  await wait(1000);
  reopen();
  await wait();
  expect(requests()).toBe(1);
  known();
});

const other = async (works: boolean) => {
  const online = globalThis.fetch;
  if (!works) vi.stubGlobal("fetch", async () => { throw new TypeError("Failed to fetch"); });
  try { await api.projectsList().catch(() => {}); } finally { vi.stubGlobal("fetch", online); }
  flushSync();
};
const both = async () => {
  show(WorkersPane);
  show(Workspace, { projectId: "p1" });
  await wait();
  known();
  net.calls.length = 0;
};

it.each([
  ["a finished status", list("done", false)], ["a failed status", list("failed", false)], ["no workers", { ok: [] }],
])("keeps Unknown rows when a list with %s is requested and answered during the drop", async (_, answer) => {
  show(WorkersPane);
  drop();
  net.workers = () => answer;
  await projects.loadWorkers();
  await wait();
  unknown();
  const after = deferred();
  net.workers = () => after.promise;
  await wait(1000);
  reopen();
  await wait();
  unknown();
  after.resolve(list());
  await wait();
  known();
  expect(requests()).toBe(2);
});

it.each([
  ["a finished status", list("done", false)], ["a failed status", list("failed", false)], ["no workers", { ok: [] }],
])("keeps Unknown rows when a list with %s was requested before another request failed", async (_, answer) => {
  show(WorkersPane);
  const before = deferred(), after = deferred();
  net.workers = () => before.promise;
  const early = projects.loadWorkers();
  net.workers = () => after.promise;
  await other(false);
  unknown();
  before.resolve(answer);
  await early;
  await wait();
  expect(remoteState.offline).toBe(false);
  unknown();
  expect(requests()).toBe(2);
  after.resolve(list());
  await wait();
  known();
  await wait(10 * minutes);
  expect(requests()).toBe(2);
});

it("asks once when another request gets through before the stream reopens", async () => {
  await both();
  drop();
  await other(true);
  await wait(1000);
  expect(remoteState.offline).toBe(false);
  expect(requests()).toBe(0);
  unknown();
  reopen();
  await wait();
  known();
  expect(monitor()).toContain("Process confirmed");
  await wait(10 * minutes);
  expect(requests()).toBe(1);
});

it("asks once when a worker event's refresh is what restores the connection", async () => {
  await both();
  await other(false);
  unknown();
  event();
  await wait(300);
  known();
  expect(monitor()).toContain("Process confirmed");
  await wait(10 * minutes);
  expect(requests()).toBe(1);
});

it.each([["during", 1000], ["after", 100]])("asks once when the refresh for an earlier event comes due %s the drop", async (_, ms) => {
  await both();
  event();
  await wait(100);
  await outage(ms);
  await wait(10 * minutes);
  known();
  expect(requests()).toBe(1);
});

it("asks once when another request works while a retry is due", async () => {
  await both();
  net.workers = () => { throw new TypeError("Failed to fetch"); };
  await outage();
  await wait();
  expect(requests()).toBe(1);
  net.workers = () => list();
  await other(true);
  await wait();
  known();
  await wait(10 * minutes);
  expect(requests()).toBe(2);
});

it("doesn't start a second retry when a request from before the drop ends late", async () => {
  const early = deferred();
  net.workers = () => early.promise;
  const late = projects.loadWorkers();
  show(WorkersPane);
  net.calls.length = 0;
  net.workers = () => ({ error: "Council is busy" });
  await outage();
  await wait();
  early.resolve(list());
  await late;
  net.workers = () => list();
  await wait(minutes);
  known();
  expect(requests()).toBe(2);
});

it("shows a newer list in Monitor and Activity while the reconnect request is still waiting", async () => {
  await both();
  const older = deferred();
  net.workers = () => older.promise;
  await outage();
  await wait();
  unknown();
  net.workers = () => list("idle", false);
  event();
  await wait(300);
  expect(status(1)).toContain("Turn finished");
  expect(monitor()).toContain("Turn finished");
  expect(monitor()).not.toMatch(/No current update|Last recorded as queued|Loading/);
  older.resolve(list());
  await wait();
  expect(status(1)).toContain("Turn finished");
  expect(monitor()).toContain("Turn finished");
  expect(requests()).toBe(2);
});

it("opens the monitor with a newer list while its own first request is still waiting", async () => {
  const older = deferred();
  net.workers = () => older.promise;
  show(Workspace, { projectId: "p1" });
  await wait();
  net.workers = () => list();
  event();
  // Nothing is out of date, so an event waits for the read under way until that seems lost.
  await wait(5000);
  expect(monitor()).toContain("Process confirmed");
  older.resolve({ error: "Council is busy" });
  await wait();
  expect(monitor()).toContain("Process confirmed");
  expect(monitor()).not.toContain("Refresh failed.");
});

const changed = () => net.sources[0].onmessage!(new MessageEvent("message", { data: JSON.stringify({ name: "projects-changed", payload: {} }) }));
const current = () => {
  known();
  expect(monitor()).toContain("Process confirmed");
  expect(monitor()).not.toMatch(/No current update|Loading|Refresh failed|Disconnected/);
};

it.each<[string, "answered" | "waiting"]>([["answered", "answered"], ["still waiting", "waiting"]])(
  "asks once when a project refresh from before the drop continues while the reconnect request is %s", async (_, state) => {
  await both();
  const list1 = deferred(), after = deferred();
  net.projects = () => list1.promise;
  changed();
  await wait();
  net.workers = () => after.promise;
  await outage();
  await wait();
  expect(requests()).toBe(1);
  if (state === "answered") { after.resolve(list()); await wait(); }
  list1.resolve({ ok: [] });
  await wait();
  after.resolve(list());
  await wait();
  current();
  await wait(10 * minutes);
  expect(requests()).toBe(1);
});

it("leaves the workers to the reconnect when a project refresh continues during the drop", async () => {
  await both();
  const projectList = deferred();
  net.projects = () => projectList.promise;
  changed();
  await wait();
  drop();
  projectList.resolve({ ok: [] });
  await wait(2000);
  expect(requests()).toBe(0);
  unknown();
  reopen();
  await wait();
  current();
  await wait(10 * minutes);
  expect(requests()).toBe(1);
});

it("covers a waiting worker refresh and a waiting project refresh with one request", async () => {
  await both();
  const projectList = deferred();
  net.projects = () => projectList.promise;
  changed();
  event();
  await wait(100);
  await outage(100);
  projectList.resolve({ ok: [] });
  await wait(10 * minutes);
  current();
  expect(requests()).toBe(1);
});

it("still asks for a project change reported after the reconnect request", async () => {
  await both();
  await outage();
  await wait();
  net.workers = () => list("idle", false);
  changed();
  await wait();
  expect(requests()).toBe(2);
  expect(status(1)).toContain("Turn finished");
});

it("still asks for the workers when the reconnect request fails and the project refresh follows", async () => {
  await both();
  const projectList = deferred();
  net.projects = () => projectList.promise;
  changed();
  await wait();
  net.workers = () => ({ error: "Council is busy" });
  await outage();
  await wait();
  net.workers = () => list();
  projectList.resolve({ ok: [] });
  await wait();
  current();
  await wait(10 * minutes);
  expect(requests()).toBe(2);
});

/** A reconnect request that hangs, and a newer list shown since. */
async function superseded() {
  const older = deferred();
  net.workers = () => older.promise;
  await outage();
  net.workers = () => list();
  event();
  await wait(300);
  known();
  expect(requests()).toBe(2);
  return older;
}
const endings: [string, (d: ReturnType<typeof deferred>) => void][] = [
  ["hangs", () => {}],
  ["fails", d => d.resolve({ error: "Council is busy" })],
  ["loses the network", d => d.reject(new TypeError("Failed to fetch"))],
  ["resolves late", d => d.resolve({ ok: [] })],
];

it.each(endings)("opens Monitor on the newer list when the superseded request %s", async (_, end) => {
  show(WorkersPane);
  const older = await superseded();
  show(Workspace, { projectId: "p1" });
  await wait();
  current();
  expect(requests()).toBe(3);
  end(older);
  await wait();
  current();
  await wait(10 * minutes);
  current();
  expect(requests()).toBe(3);
});

it.each(endings)("shows the newer list in Monitor and Activity at once when the request made on opening %s", async (_, end) => {
  show(WorkersPane);
  await superseded();
  const own = deferred();
  net.workers = () => own.promise;
  show(Workspace, { projectId: "p1" });
  await wait();
  current();
  net.workers = () => list("idle", false);
  event();
  // Nothing is out of date, so an event waits for the read under way until that seems lost.
  await wait(5000);
  end(own);
  await wait();
  expect(status(1)).toContain("Turn finished");
  expect(monitor()).toContain("Turn finished");
  expect(monitor()).not.toMatch(/No current update|Loading|Refresh failed|Disconnected/);
});

it("asks again after the newest request fails while an older one hangs", async () => {
  await both();
  net.workers = () => deferred().promise;
  await outage();
  net.workers = () => ({ error: "Council is busy" });
  event();
  await wait(300);
  expect(requests()).toBe(2);
  unknown();
  net.workers = () => list();
  await wait(1000);
  current();
  await wait(10 * minutes);
  expect(requests()).toBe(3);
});

it("drops the retry when the older request answers first", async () => {
  await both();
  const older = deferred();
  net.workers = () => older.promise;
  await outage();
  net.workers = () => ({ error: "Council is busy" });
  event();
  await wait(300);
  older.resolve(list());
  await wait();
  current();
  await wait(10 * minutes);
  expect(requests()).toBe(2);
});

it("lets whoever waits for a hanging request go on once a newer list is shown", async () => {
  await both();
  net.workers = () => deferred().promise;
  const waiting = vi.fn();
  void projects.loadWorkers().then(waiting);
  await wait(1000);
  expect(waiting).not.toHaveBeenCalled();
  net.workers = () => list();
  event();
  // Nothing is out of date, so an event waits for the read under way until that seems lost.
  await wait(5000);
  expect(waiting).toHaveBeenCalledTimes(1);
  current();
});

it("offers Retry after requests fail while the stream stays open, but not while it is down", async () => {
  const retry = () => [...target.querySelectorAll("button")].find(b => b.textContent === "Retry");
  show(WorkersPane);
  show(Workspace, { projectId: "p1" });
  await wait();
  net.workers = () => Promise.reject(new TypeError("Failed to fetch"));
  event();
  await wait(10 * minutes);
  expect(remoteState.offline).toBe(true);
  unknown();
  expect(retry()!.disabled).toBe(false);
  drop();
  expect(retry()).toBeUndefined();
  net.workers = () => ({ error: "Council is busy" });
  reopen();
  await wait();
  net.workers = () => Promise.reject(new TypeError("Failed to fetch"));
  await wait(10 * minutes);

  net.workers = () => list();
  const asked = requests();
  retry()!.click();
  await wait();
  current();
  expect(retry()).toBeUndefined();
  await wait(10 * minutes);
  expect(requests()).toBe(asked + 1);
});
