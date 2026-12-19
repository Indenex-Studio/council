// @vitest-environment jsdom
import { expect, it, vi } from "vitest";
import { app } from "./state.svelte";
import { projects } from "./projects.svelte";
import { api, type Chat, type ProjectChat, type Thread, type ThreadEvent, type ThreadView, type WorkerRow } from "./api.svelte";

let emit: (event: ThreadEvent) => void;
vi.mock("./api.svelte", () => ({
  onEvent: async (name: string, callback: typeof emit) => {
    if (name === "thread-event") emit = callback;
  },
  api: {
    projectsList: async () => [], decisionsOpen: async () => [],
    threadGet: vi.fn(), threadRunning: vi.fn(), projectChat: vi.fn(), projectGroupChats: vi.fn(), workersList: vi.fn(async () => []),
  },
}));

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>(done => { resolve = done; });
  return { promise, resolve };
}

it("retains seat deltas during navigation and cancels the departing project's timer", async () => {
  await projects.init();
  vi.useFakeTimers();
  try {
    const snapshot = (id: string): ProjectChat => ({
      coordinator: { id, project_id: id } as Thread, reviewer: null,
      coordinator_running: true, reviewer_running: false, items: [], decisions: [],
      has_older: false, revision: "", unchanged: false,
    });
    const open = (id: string) => {
      app.view = { kind: "project", section: "chat", id };
      return projects.openChat(id);
    };
    vi.mocked(api.projectChat).mockImplementation(async id => snapshot(id));
    const first = open("A");
    emit({ kind: "delta", thread_id: "A", text: "One" });
    await first;
    expect(projects.chatLive.A).toBe("One");
    emit({ kind: "status", thread_id: "A", status: "working" });
    await open("B");
    emit({ kind: "delta", thread_id: "A", text: " two" });
    await projects.openChat("A"); // a send completed in the old component
    await vi.advanceTimersByTimeAsync(160);
    expect(api.projectChat).toHaveBeenCalledTimes(2);
    expect(projects.chatProject).toBe("B");
    expect(projects.chatLive.A).toBeUndefined();
    await open("A");
    expect(projects.chatLive.A).toBe("One two");
    emit({ kind: "status", thread_id: "A", status: "done" });
    expect(projects.chatLive.A).toBeUndefined();
    await vi.advanceTimersByTimeAsync(300);
    expect(api.projectChat).toHaveBeenCalledTimes(4);
    expect(api.workersList).toHaveBeenCalledTimes(2);
    await projects.openChat(null);
  } finally {
    vi.useRealTimers();
  }
});

it("keeps the newer group and worker snapshots when earlier reads finish last", async () => {
  const groups = deferred<Chat[]>();
  const workers = deferred<WorkerRow[]>();
  vi.mocked(api.projectGroupChats).mockReturnValueOnce(groups.promise).mockResolvedValueOnce([{ id: "new" } as Chat]);
  vi.mocked(api.workersList).mockReturnValueOnce(workers.promise).mockResolvedValueOnce([
    { thread: { id: "worker", project_id: "A", status: "done" } } as WorkerRow,
  ]);
  const old = Promise.all([projects.loadGroupChats("A", true), projects.loadWorkers()]);
  await Promise.all([projects.loadGroupChats("A"), projects.loadWorkers()]);
  groups.resolve([]);
  workers.resolve([]);
  await old;
  expect(projects.groupChats.A[0].id).toBe("new");
  expect(projects.threads.A[0].status).toBe("done");
  expect(projects.workers[0].thread.id).toBe("worker");
});

it("keeps the newest worker thread and deltas delivered before its snapshot", async () => {
  await projects.init();
  const old = deferred<ThreadView>();
  const view = (id: string, title: string) => ({ thread: { id, title }, items: [] } as unknown as ThreadView);
  vi.mocked(api.threadGet).mockReturnValueOnce(old.promise)
    .mockResolvedValueOnce(view("B", "middle")).mockResolvedValueOnce(view("A", "latest"));
  const first = projects.openThread("A");
  const second = projects.openThread("B");
  const last = projects.openThread("A");
  emit({ kind: "delta", thread_id: "A", text: "stream" });
  await Promise.all([second, last]);
  old.resolve(view("A", "old"));
  await first;
  expect(projects.view?.thread.title).toBe("latest");
  expect(projects.live).toBe("stream");
  await projects.openThread(null);
});

it("merges completion into a delayed worker snapshot once, without fetching another history", async () => {
  await projects.init();
  vi.useFakeTimers();
  try {
    const snapshot = deferred<ThreadView>();
    const get = vi.mocked(api.threadGet).mockClear().mockReturnValueOnce(snapshot.promise);
    const opening = projects.openThread("worker");
    const item = { id: "answer", thread_id: "worker", kind: "assistant", text: "result" } as ThreadView["items"][number];
    emit({ kind: "delta", thread_id: "worker", text: "partial" });
    emit({ kind: "item", thread_id: "worker", item });
    emit({ kind: "item_updated", thread_id: "worker", item: { ...item, text: "complete" } });
    emit({ kind: "item", thread_id: "worker", item: { ...item, id: "next", text: "second" } });
    emit({ kind: "status", thread_id: "worker", status: "done" });
    snapshot.resolve({
      thread: { id: "worker", status: "working" } as Thread,
      items: [item], running: true, dirty: null, delivery: null,
      decisions: [], has_older: false, revision: "", unchanged: false,
    });
    await opening;
    expect(projects.view?.thread.status).toBe("done");
    expect(projects.view?.running).toBe(false);
    expect(projects.view?.items.map(i => i.text)).toEqual(["complete", "second"]);
    expect(projects.live).toBe("");
    expect(get).toHaveBeenCalledTimes(1);
  } finally {
    await projects.openThread(null);
    await vi.advanceTimersByTimeAsync(300);
    vi.useRealTimers();
  }
});

it("publishes slow seat refreshes during sustained activity and drains one trailing refresh", async () => {
  await projects.init();
  vi.useFakeTimers();
  try {
    const snapshot = (title: string): ProjectChat => ({
      coordinator: { id: "seat", project_id: "P", title } as Thread, reviewer: null,
      coordinator_running: true, reviewer_running: false, items: [], decisions: [],
      has_older: false, revision: "", unchanged: false,
    });
    const reads = Array.from({ length: 4 }, () => deferred<ProjectChat>());
    const get = vi.mocked(api.projectChat).mockReset().mockResolvedValueOnce(snapshot("initial"));
    for (const read of reads) get.mockReturnValueOnce(read.promise);
    app.view = { kind: "project", section: "chat", id: "P" };
    await projects.openChat("P");
    const activity = async () => {
      emit({ kind: "status", thread_id: "seat", status: "working" });
      await vi.advanceTimersByTimeAsync(160);
    };
    await activity();
    for (let i = 0; i < reads.length; i++) {
      if (i < reads.length - 1) {
        await activity();
        await activity();
      }
      expect(get).toHaveBeenCalledTimes(i + 2);
      reads[i].resolve(snapshot(String(i)));
      await vi.advanceTimersByTimeAsync(160);
      expect(projects.chat?.coordinator?.title).toBe(String(i));
    }
    await vi.advanceTimersByTimeAsync(500);
    expect(get).toHaveBeenCalledTimes(5);
  } finally {
    await projects.openChat(null);
    vi.useRealTimers();
  }
});

it.each(["event first", "snapshot first"])("deduplicates worker completions and preserves edits (%s)", async order => {
  await projects.init();
  const id = "delivery-" + order;
  const snapshot = deferred<ThreadView>();
  const get = vi.mocked(api.threadGet).mockClear().mockReturnValueOnce(snapshot.promise);
  const opening = projects.openThread(id);
  const item = { id: "answer", thread_id: id, kind: "assistant", text: "original" } as ThreadView["items"][number];
  const create = () => emit({ kind: "item", thread_id: id, item });
  const update = (text: string) => emit({ kind: "item_updated", thread_id: id, item: { ...item, text } });
  emit({ kind: "delta", thread_id: id, text: "partial" });
  if (order === "event first") {
    create();
    update("edited");
    create();
  }
  snapshot.resolve({
    thread: { id } as Thread, items: [{ ...item, text: "persisted" }],
    running: true, dirty: null, delivery: null,
      decisions: [], has_older: false, revision: "", unchanged: false,
  });
  await opening;
  create();
  create();
  expect(projects.live).toBe("");
  expect(projects.view?.items.map(i => i.text)).toEqual([order === "event first" ? "edited" : "persisted"]);
  update("latest");
  create();
  const next = { ...item, id: "next", text: "second" };
  emit({ kind: "item", thread_id: id, item: next });
  emit({ kind: "item", thread_id: id, item: next });
  expect(projects.view?.items.map(i => [i.id, i.text])).toEqual([["answer", "latest"], ["next", "second"]]);
  expect(get).toHaveBeenCalledTimes(1);
  await projects.openThread(null);
});

function workerSnapshot(id: string, running: boolean): ThreadView {
  return { thread: { id, status: "working" } as Thread, items: [], running, dirty: null, delivery: null, decisions: [], has_older: false, revision: "", unchanged: false };
}

it.each([
  ["failed", true, false], ["failed", true, true], ["failed", false, true], ["failed", false, false],
  ["usage_limit", true, false], ["usage_limit", true, true], ["usage_limit", false, true], ["usage_limit", false, false],
] as const)("reconciles %s after opening (snapshot=%s, registered=%s)", async (status, running, registered) => {
  await projects.init();
  vi.useFakeTimers();
  try {
    const id = "liveness";
    const snapshot = deferred<ThreadView>();
    const check = deferred<boolean>();
    const get = vi.mocked(api.threadGet).mockClear().mockReturnValueOnce(snapshot.promise);
    const probe = vi.mocked(api.threadRunning).mockClear().mockReturnValueOnce(check.promise);
    const opening = projects.openThread(id);
    emit({ kind: "status", thread_id: id, status, error: "turn ended" });
    snapshot.resolve(workerSnapshot(id, running));
    await opening;
    expect(projects.view?.thread.status).toBe(status);
    expect(projects.view?.thread.error).toBe("turn ended");
    expect(projects.view?.running).toBe(running);
    expect(probe).toHaveBeenCalledExactlyOnceWith(id);
    check.resolve(registered);
    await vi.advanceTimersByTimeAsync(0);
    expect(projects.view?.running).toBe(registered);
    expect(projects.view?.thread.status).toBe(status);
    expect(get).toHaveBeenCalledTimes(1);
  } finally {
    await projects.openThread(null);
    await vi.advanceTimersByTimeAsync(300);
    vi.useRealTimers();
  }
});

it.each(["reopen", "status"])("discards obsolete liveness replies after %s", async change => {
  await projects.init();
  vi.useFakeTimers();
  try {
    const check = deferred<boolean>();
    const probe = vi.mocked(api.threadRunning).mockClear().mockReturnValueOnce(check.promise);
    vi.mocked(api.threadGet).mockImplementation(async id => workerSnapshot(id, true));
    const opening = projects.openThread("A");
    emit({ kind: "status", thread_id: "A", status: "failed" });
    await opening;
    if (change === "reopen") {
      await projects.openThread("B");
      await projects.openThread("A");
    } else {
      emit({ kind: "status", thread_id: "A", status: "working" });
    }
    check.resolve(false);
    await vi.advanceTimersByTimeAsync(0);
    expect(probe).toHaveBeenCalledExactlyOnceWith("A");
    expect(projects.view?.thread.status).toBe("working");
    expect(projects.view?.running).toBe(true);
  } finally {
    await projects.openThread(null);
    await vi.advanceTimersByTimeAsync(300);
    vi.useRealTimers();
  }
});

it("skips liveness checks for cached failures and superseded transitions", async () => {
  await projects.init();
  vi.useFakeTimers();
  try {
    const probe = vi.mocked(api.threadRunning).mockClear();
    const snapshot = workerSnapshot("A", true);
    snapshot.thread.status = "failed";
    vi.mocked(api.threadGet).mockResolvedValueOnce(snapshot).mockResolvedValueOnce(workerSnapshot("B", true));
    await projects.openThread("A");
    const opening = projects.openThread("B");
    emit({ kind: "status", thread_id: "B", status: "usage_limit" });
    emit({ kind: "status", thread_id: "B", status: "stopped" });
    await opening;
    expect(projects.view?.running).toBe(false);
    expect(probe).not.toHaveBeenCalled();
  } finally {
    await projects.openThread(null);
    await vi.advanceTimersByTimeAsync(300);
    vi.useRealTimers();
  }
});
