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
    threadGet: vi.fn(async (id: string) => workerSnapshot(id, true)), threadRunning: vi.fn(), projectChat: vi.fn(), projectGroupChats: vi.fn(), workersList: vi.fn(async () => []),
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
    emit({ kind: "delta", thread_id: "A", text: "One", turn_id: "same" });
    await first;
    expect(projects.chatLive.A).toBe("One");
    emit({ kind: "status", thread_id: "A", status: "working" });
    await open("B");
    emit({ kind: "delta", thread_id: "A", text: " two", turn_id: "same" });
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
      items: [item], running: true, dirty: null, git_error: null, delivery: null,
      decisions: [], has_older: false, revision: "", unchanged: false,
    });
    await opening;
    expect(projects.view?.thread.status).toBe("done");
    expect(projects.view?.running).toBe(false);
    expect(projects.view?.items.map(i => i.text)).toEqual(["complete", "second"]);
    expect(projects.live).toBe("");
    expect(get.mock.calls).toEqual([["worker"], ["worker", 0]]);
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
    running: true, dirty: null, git_error: null, delivery: null,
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
  expect(get.mock.calls).toEqual(order === "event first" ? [[id], [id, 0]] : [[id]]);
  await projects.openThread(null);
});

function workerSnapshot(id: string, running: boolean): ThreadView {
  return { thread: { id, status: "working" } as Thread, items: [], running, dirty: null, git_error: null, delivery: null, decisions: [], has_older: false, revision: "", unchanged: false };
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
    expect(get.mock.calls).toEqual([[id], [id, 0]]);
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

it("keeps activity and plan events newer than a delayed status header", async () => {
  await projects.init();
  vi.useFakeTimers();
  try {
    const id = "header";
    const header = deferred<ThreadView>();
    vi.mocked(api.threadGet).mockResolvedValueOnce(workerSnapshot(id, true)).mockReturnValueOnce(header.promise);
    await projects.openThread(id);
    emit({ kind: "status", thread_id: id, status: "working" });
    const plan = [{ text: "new step", status: "in_progress" }];
    emit({ kind: "activity", thread_id: id, text: "new activity" });
    emit({ kind: "plan", thread_id: id, plan });
    const old = workerSnapshot(id, true);
    Object.assign(old.thread, { last_activity: "old", plan: [], title: "updated title" });
    header.resolve(old);
    await vi.advanceTimersByTimeAsync(0);
    expect(projects.view?.thread).toMatchObject({ last_activity: "new activity", plan, title: "updated title" });
  } finally {
    await projects.openThread(null);
    await vi.advanceTimersByTimeAsync(300);
    vi.useRealTimers();
  }
});

it.each(["failed", "usage_limit"] as const)("accepts registry exit after a live %s probe, even without another status", async status => {
  await projects.init();
  vi.useFakeTimers();
  try {
    const id = "exit-" + status;
    vi.mocked(api.threadGet).mockResolvedValueOnce(workerSnapshot(id, true));
    vi.mocked(api.threadRunning).mockResolvedValueOnce(true);
    const opening = projects.openThread(id);
    emit({ kind: "status", thread_id: id, status });
    await opening;
    await vi.advanceTimersByTimeAsync(0);
    expect(projects.view?.running).toBe(true);
    emit({ kind: "process", thread_id: id, generation: 1, running: false });
    expect(projects.view?.running).toBe(false);
    expect(projects.view?.thread.status).toBe(status);
    emit({ kind: "process", thread_id: id, generation: 2, running: true });
    emit({ kind: "delta", thread_id: id, text: "new run" });
    emit({ kind: "process", thread_id: id, generation: 1, running: false });
    expect(projects.view?.running).toBe(true);
    expect(projects.live).toBe("new run");
  } finally {
    await projects.openThread(null);
    await vi.advanceTimersByTimeAsync(300);
    vi.useRealTimers();
  }
});

it.each(["opening", "probe", "header"])("registry exit wins over a stale %s reply", async phase => {
  await projects.init();
  vi.useFakeTimers();
  try {
    const id = "pending-" + phase;
    const header = deferred<ThreadView>();
    const probe = deferred<boolean>();
    vi.mocked(api.threadGet).mockResolvedValueOnce(workerSnapshot(id, true));
    if (phase === "header") vi.mocked(api.threadGet).mockReturnValueOnce(header.promise);
    const check = vi.mocked(api.threadRunning).mockReset();
    if (phase === "probe") check.mockReturnValueOnce(probe.promise);
    const opening = projects.openThread(id);
    if (phase === "header") await opening;
    emit({ kind: "status", thread_id: id, status: "usage_limit" });
    if (phase === "probe") await opening;
    emit({ kind: "process", thread_id: id, generation: 10, running: false });
    emit({ kind: "process", thread_id: id, generation: 10, running: true });
    await opening;
    probe.resolve(true);
    header.resolve(workerSnapshot(id, true));
    await vi.advanceTimersByTimeAsync(0);
    expect(projects.view?.running).toBe(false);
    expect(projects.view?.thread.status).toBe("usage_limit");
    expect(check).toHaveBeenCalledTimes(phase === "probe" ? 1 : 0);
  } finally {
    await projects.openThread(null);
    await vi.advanceTimersByTimeAsync(300);
    vi.useRealTimers();
  }
});

it("applies seat exits during and after a chat read without another history request", async () => {
  await projects.init();
  vi.useFakeTimers();
  try {
    const id = "project-seat";
    app.view = { kind: "project", section: "chat", id };
    const get = vi.mocked(api.projectChat).mockClear().mockResolvedValueOnce({
      coordinator: { id: "coord" } as Thread, reviewer: { id: "review" } as Thread,
      coordinator_running: true, reviewer_running: true, items: [], decisions: [],
      has_older: false, revision: "", unchanged: false,
    });
    const opening = projects.openChat(id);
    emit({ kind: "process", thread_id: "coord", generation: 11, running: false });
    await opening;
    expect(projects.chat?.coordinator_running).toBe(false);
    expect(projects.chat?.reviewer_running).toBe(true);
    emit({ kind: "process", thread_id: "review", generation: 12, running: false });
    expect(projects.chat?.reviewer_running).toBe(false);
    await vi.advanceTimersByTimeAsync(300);
    expect(get).toHaveBeenCalledTimes(1);
  } finally {
    await projects.openChat(null);
    vi.useRealTimers();
  }
});

it.each(["exit first", "header first"])("keeps Git metadata and newer thread events (%s)", async order => {
  await projects.init();
  vi.useFakeTimers();
  try {
    const id = "metadata-" + order;
    const header = deferred<ThreadView>();
    const initial = { ...workerSnapshot(id, true), dirty: false };
    vi.mocked(api.threadGet).mockResolvedValueOnce(initial).mockReturnValueOnce(header.promise);
    await projects.openThread(id);
    emit({ kind: "process", thread_id: id, generation: 1, running: true });
    emit({ kind: "status", thread_id: id, status: "failed", error: "exit" });
    const plan = [{ text: "latest", status: "done" }];
    emit({ kind: "activity", thread_id: id, text: "finished" });
    emit({ kind: "plan", thread_id: id, plan });
    const exit = () => emit({ kind: "process", thread_id: id, generation: 1, running: false });
    if (order === "exit first") exit();
    const delivery = { uncommitted: true, unpushed: 1, pushed: false, commits: 1 };
    header.resolve({ ...workerSnapshot(id, true), dirty: true, delivery });
    await vi.advanceTimersByTimeAsync(0);
    if (order === "header first") exit();
    expect(projects.view?.dirty).toBe(true);
    expect(projects.view?.delivery).toEqual(delivery);
    expect(projects.view?.running).toBe(false);
    expect(projects.view?.thread).toMatchObject({ status: "failed", error: "exit", last_activity: "finished", plan });
  } finally {
    await projects.openThread(null);
    await vi.advanceTimersByTimeAsync(300);
    vi.useRealTimers();
  }
});

it.each(["opening", "header", "probe"])("evicts a missed completion from the stream cache on a stopped %s", async source => {
  await projects.init();
  vi.useFakeTimers();
  try {
    const id = "reconnect-" + source;
    const get = vi.mocked(api.threadGet).mockResolvedValueOnce(workerSnapshot(id, true));
    await projects.openThread(id);
    emit({ kind: "delta", thread_id: id, text: "before disconnect" });
    if (source === "header") {
      get.mockResolvedValueOnce(workerSnapshot(id, false));
      emit({ kind: "status", thread_id: id, status: "working" });
    } else {
      await projects.openThread(null);
      get.mockResolvedValueOnce(workerSnapshot(id, source === "probe"));
      const opening = projects.openThread(id);
      if (source === "probe") {
        vi.mocked(api.threadRunning).mockResolvedValueOnce(false);
        emit({ kind: "status", thread_id: id, status: "usage_limit" });
        emit({ kind: "delta", thread_id: id, text: "late fragment" });
      }
      await opening;
    }
    await vi.advanceTimersByTimeAsync(0);
    expect(projects.view?.running).toBe(false);
    expect(projects.live).toBe("");
    get.mockResolvedValueOnce(workerSnapshot(id, true));
    await projects.openThread(id);
    expect(projects.live).toBe("");
  } finally {
    await projects.openThread(null);
    await vi.advanceTimersByTimeAsync(300);
    vi.useRealTimers();
  }
});

it.each(["opening", "header", "probe"])("a stale stopped %s cannot erase a restarted worker's stream", async phase => {
  await projects.init();
  vi.useFakeTimers();
  try {
    const id = "restart-" + phase;
    const pending = deferred<ThreadView>();
    const probe = deferred<boolean>();
    const get = vi.mocked(api.threadGet);
    if (phase !== "opening") get.mockResolvedValueOnce(workerSnapshot(id, true));
    if (phase !== "probe") get.mockReturnValueOnce(pending.promise);
    else vi.mocked(api.threadRunning).mockReturnValueOnce(probe.promise);
    const opening = projects.openThread(id);
    if (phase === "header") await opening;
    if (phase !== "opening") emit({ kind: "status", thread_id: id, status: "failed" });
    if (phase === "probe") await opening;
    emit({ kind: "delta", thread_id: id, text: "old" });
    emit({ kind: "process", thread_id: id, generation: 2, running: true });
    emit({ kind: "delta", thread_id: id, text: "new" });
    pending.resolve({ ...workerSnapshot(id, false), dirty: true });
    probe.resolve(false);
    await opening;
    await vi.advanceTimersByTimeAsync(0);
    expect(projects.view?.running).toBe(true);
    expect(projects.live).toBe("new");
    if (phase === "header") expect(projects.view?.dirty).toBeNull();
    get.mockResolvedValueOnce(workerSnapshot(id, true));
    await projects.openThread(id);
    expect(projects.live).toBe("new");
  } finally {
    await projects.openThread(null);
    await vi.advanceTimersByTimeAsync(300);
    vi.useRealTimers();
  }
});

it("drops a disconnected seat's stale text but keeps a newer registration during a chat read", async () => {
  await projects.init();
  vi.useFakeTimers();
  try {
    const id = "seat-reconnect";
    app.view = { kind: "project", section: "chat", id };
    const snapshot = (running: boolean): ProjectChat => ({
      coordinator: { id: "missed" } as Thread, reviewer: { id: "restarted" } as Thread,
      coordinator_running: running, reviewer_running: running, items: [], decisions: [],
      has_older: false, revision: "", unchanged: false,
    });
    vi.mocked(api.projectChat).mockResolvedValueOnce(snapshot(false)).mockResolvedValueOnce(snapshot(true));
    emit({ kind: "delta", thread_id: "missed", text: "stale" });
    const opening = projects.openChat(id);
    emit({ kind: "process", thread_id: "restarted", generation: 3, running: true });
    emit({ kind: "delta", thread_id: "restarted", text: "new" });
    await opening;
    expect(projects.chatLive).toEqual({ restarted: "new" });
    await projects.openChat(id);
    expect(projects.chatLive).toEqual({ restarted: "new" });
  } finally {
    await projects.openChat(null);
    await vi.advanceTimersByTimeAsync(300);
    vi.useRealTimers();
  }
});

it.each(["status-exit", "exit-status", "status-only", "exit-only", "answer-only"])(
  "renders before reconciling Git metadata after opening-time completion (%s)", async order => {
    await projects.init();
    vi.useFakeTimers();
    try {
      const id = "completion-" + order;
      const initial = deferred<ThreadView>();
      const metadata = deferred<ThreadView>();
      const get = vi.mocked(api.threadGet).mockReset().mockReturnValueOnce(initial.promise).mockReturnValueOnce(metadata.promise);
      if (order === "status-only") vi.mocked(api.threadRunning).mockResolvedValueOnce(false);
      const opening = projects.openThread(id);
      const exit = () => emit({ kind: "process", thread_id: id, generation: 1, running: false });
      if (order.startsWith("exit")) exit();
      if (order.includes("status")) emit({ kind: "status", thread_id: id, status: "failed", error: "ended" });
      if (order === "status-exit") exit();
      if (order === "answer-only") emit({ kind: "item", thread_id: id,
        item: { id: "done", kind: "assistant", thread_id: id, text: "finished" } as ThreadView["items"][number] });
      initial.resolve({ ...workerSnapshot(id, true), dirty: false });
      await opening;
      await vi.advanceTimersByTimeAsync(0);
      expect(projects.view?.dirty).toBe(false);
      expect(get.mock.calls).toEqual([[id], [id, 0]]);
      const plan = [{ text: "live", status: "done" }];
      emit({ kind: "plan", thread_id: id, plan });
      emit({ kind: "activity", thread_id: id, text: "latest" });
      const delivery = { uncommitted: true, unpushed: 1, pushed: false, commits: 2 };
      metadata.resolve({ ...workerSnapshot(id, order !== "answer-only"), dirty: true, delivery });
      await vi.advanceTimersByTimeAsync(0);
      expect(projects.view).toMatchObject({ dirty: true, delivery, running: order === "answer-only",
        thread: { plan, last_activity: "latest", status: order.includes("status") ? "failed" : "working" } });
      if (order === "answer-only") expect(projects.view?.items[0].text).toBe("finished");
    } finally {
      await projects.openThread(null);
      await vi.advanceTimersByTimeAsync(300);
      vi.useRealTimers();
    }
  },
);

it.each(["reopen", "restart", "new header"])("ignores an obsolete Git check after %s", async change => {
  await projects.init();
  vi.useFakeTimers();
  try {
    const id = "obsolete-" + change;
    const metadata = deferred<ThreadView>();
    const clean = () => ({ ...workerSnapshot(id, true), dirty: false });
    const get = vi.mocked(api.threadGet).mockReset().mockResolvedValueOnce(clean()).mockReturnValueOnce(metadata.promise);
    const opening = projects.openThread(id);
    emit({ kind: "process", thread_id: id, generation: 1, running: false });
    await opening;
    expect(get.mock.calls).toEqual([[id], [id, 0]]);
    if (change === "reopen") {
      get.mockResolvedValueOnce(clean());
      await projects.openThread(id);
    } else if (change === "restart") {
      emit({ kind: "process", thread_id: id, generation: 2, running: true });
    } else {
      get.mockResolvedValueOnce(clean());
      emit({ kind: "status", thread_id: id, status: "working" });
      await vi.advanceTimersByTimeAsync(0);
    }
    metadata.resolve({ ...workerSnapshot(id, false), dirty: true });
    await vi.advanceTimersByTimeAsync(0);
    expect(projects.view).toMatchObject({ running: true, dirty: false });
  } finally {
    await projects.openThread(null);
    await vi.advanceTimersByTimeAsync(300);
    vi.useRealTimers();
  }
});

it.each(["answer", "stop"])("keeps a partial worker reply through approval, navigation and resume until %s", async end => {
  await projects.init();
  vi.useFakeTimers();
  try {
    const id = "approval-" + end;
    vi.mocked(api.threadGet).mockReset().mockImplementation(async key => workerSnapshot(key, true));
    await projects.openThread(id);
    emit({ kind: "delta", thread_id: id, text: "before" });
    emit({ kind: "status", thread_id: id, status: "waiting_for_you" });
    expect(projects.live).toBe("before");
    await projects.openThread("other");
    expect(projects.live).toBe("");
    const reopening = projects.openThread(id);
    emit({ kind: "status", thread_id: id, status: "waiting_for_you" });
    await reopening;
    expect(projects.live).toBe("before");
    emit({ kind: "status", thread_id: id, status: "working" });
    emit({ kind: "delta", thread_id: id, text: " after" });
    await vi.advanceTimersByTimeAsync(0);
    expect(projects.live).toBe("before after");
    await projects.openThread(id);
    expect(projects.live).toBe("before after");
    if (end === "stop") emit({ kind: "process", thread_id: id, generation: 1, running: false });
    else emit({ kind: "item", thread_id: id,
      item: { id: "reply", thread_id: id, kind: "assistant", text: "before after" } as ThreadView["items"][number] });
    expect(projects.live).toBe("");
    await projects.openThread(id);
    expect(projects.live).toBe("");
  } finally {
    await projects.openThread(null);
    await vi.advanceTimersByTimeAsync(300);
    vi.useRealTimers();
  }
});

it("retains a seat's paused response across project switches until the final item", async () => {
  await projects.init();
  vi.useFakeTimers();
  try {
    vi.mocked(api.projectChat).mockReset().mockImplementation(async id => ({
      coordinator: { id, status: "waiting_for_you" } as Thread, reviewer: null,
      coordinator_running: true, reviewer_running: false, items: [], decisions: [],
      has_older: false, revision: "", unchanged: false,
    }));
    const visit = (id: string) => {
      app.view = { kind: "project", section: "chat", id };
      return projects.openChat(id);
    };
    const id = "approval-seat";
    await visit(id);
    emit({ kind: "delta", thread_id: id, text: "before" });
    emit({ kind: "status", thread_id: id, status: "waiting_for_you" });
    expect(projects.chatLive[id]).toBe("before");
    await visit("other-seat");
    expect(projects.chatLive[id]).toBeUndefined();
    await visit(id);
    emit({ kind: "status", thread_id: id, status: "working" });
    emit({ kind: "delta", thread_id: id, text: " after" });
    expect(projects.chatLive[id]).toBe("before after");
    emit({ kind: "item", thread_id: id,
      item: { id: "final", thread_id: id, kind: "assistant", text: "before after" } as ThreadView["items"][number] });
    expect(projects.chatLive[id]).toBeUndefined();
  } finally {
    await projects.openChat(null);
    await vi.advanceTimersByTimeAsync(300);
    vi.useRealTimers();
  }
});

it.each(["worker", "coordinator", "reviewer"])("retires only the old partial on a running idle %s snapshot", async role => {
  await projects.init();
  const id = "idle-" + role;
  const seat = { id, status: "idle" } as Thread;
  const answer = { id: "final", thread_id: id, kind: "assistant", text: "persisted" } as ThreadView["items"][number];
  const worker = role === "worker";
  const live = () => worker ? projects.live : projects.chatLive[id] ?? "";
  const delta = (text: string) => emit({ kind: "delta", thread_id: id, text });
  const open = () => {
    if (worker) {
      vi.mocked(api.threadGet).mockResolvedValueOnce({ ...workerSnapshot(id, true), thread: seat, items: [answer] });
      return projects.openThread(id);
    }
    app.view = { kind: "project", id, section: "chat" };
    vi.mocked(api.projectChat).mockResolvedValueOnce({
      coordinator: role === "coordinator" ? seat : null, reviewer: role === "reviewer" ? seat : null,
      coordinator_running: true, reviewer_running: true, items: [answer], decisions: [],
      has_older: false, revision: "", unchanged: false,
    });
    return projects.openChat(id);
  };
  try {
    delta("missed completion");
    await open();
    expect(live()).toBe("");
    expect((worker ? projects.view : projects.chat)?.items[0].text).toBe("persisted");
    delta("new");
    expect(live()).toBe("new");
    const pending = open();
    delta("fresh");
    await pending;
    expect(live()).toBe("fresh");
    delta(" turn");
    expect(live()).toBe("fresh turn");
  } finally {
    await projects.openThread(null);
    await projects.openChat(null);
  }
});

it("a late idle snapshot preserves a new worker generation, even with identical partial text", async () => {
  await projects.init();
  vi.useFakeTimers();
  try {
    const id = "new-idle-generation";
    const snapshot = workerSnapshot(id, true);
    snapshot.thread.status = "idle";
    vi.mocked(api.threadGet).mockResolvedValueOnce(snapshot);
    emit({ kind: "delta", thread_id: id, text: "same" });
    const opening = projects.openThread(id);
    emit({ kind: "process", thread_id: id, generation: 91, running: true });
    emit({ kind: "delta", thread_id: id, text: "same" });
    await opening;
    expect(projects.live).toBe("same");
  } finally {
    await projects.openThread(null);
    await vi.advanceTimersByTimeAsync(300);
    vi.useRealTimers();
  }
});

it.each(["worker", "coordinator", "reviewer"].flatMap(role =>
  ["idle", "waiting_for_you", "snapshot-only"].flatMap(status =>
    ["new", ""].map(prefix => ({ role, status, prefix })))))(
  "a $status read retires the prior turn when $role pauses with '$prefix'", async ({ role, status, prefix }) => {
    await projects.init();
    vi.useFakeTimers();
    const id = "turn-" + role + status + prefix;
    const worker = role === "worker";
    const live = () => worker ? projects.live : projects.chatLive[id];
    const snapshot = { id, status: status === "snapshot-only" ? "waiting_for_you" : status } as Thread;
    const chat = deferred<ProjectChat>();
    const thread = deferred<ThreadView>();
    try {
      app.view = { kind: "project", section: "chat", id };
      if (worker) vi.mocked(api.threadGet).mockReset().mockReturnValueOnce(thread.promise)
        .mockResolvedValue(workerSnapshot(id, true));
      else vi.mocked(api.projectChat).mockReset().mockReturnValueOnce(chat.promise);
      emit({ kind: "delta", thread_id: id, text: "old" });
      if (status === "snapshot-only") emit({ kind: "status", thread_id: id, status: "working" });
      const opening = worker ? projects.openThread(id) : projects.openChat(id);
      if (status !== "snapshot-only") emit({ kind: "status", thread_id: id, status: "working" });
      if (prefix) emit({ kind: "delta", thread_id: id, text: prefix });
      if (status !== "snapshot-only") emit({ kind: "status", thread_id: id, status: "waiting_for_you" });
      if (worker) thread.resolve({ ...workerSnapshot(id, true), thread: snapshot });
      else chat.resolve({
        coordinator: role === "coordinator" ? snapshot : null, reviewer: role === "reviewer" ? snapshot : null,
        coordinator_running: true, reviewer_running: true, items: [], decisions: [],
        has_older: false, revision: "", unchanged: false,
      });
      await opening;
      expect(live() ?? "").toBe(prefix);
      const seat = role === "coordinator" ? projects.chat?.coordinator : projects.chat?.reviewer;
      expect((worker ? projects.view?.thread : seat)?.status).toBe("waiting_for_you");
      emit({ kind: "status", thread_id: id, status: "working" });
      emit({ kind: "delta", thread_id: id, text: " resumed" });
      expect(live()).toBe(prefix + " resumed");
      emit({ kind: "status", thread_id: id, status: "waiting_for_you" });
      emit({ kind: "status", thread_id: id, status: "working" });
      emit({ kind: "delta", thread_id: id, text: " again" });
      expect(live()).toBe(prefix + " resumed again");
    } finally {
      await projects.openThread(null);
      await projects.openChat(null);
      await vi.advanceTimersByTimeAsync(300);
      vi.useRealTimers();
    }
  },
);

it.each(["worker", "coordinator", "reviewer"].flatMap(role =>
  ["legacy", "new", "missed start", "repeat", "resume"].map(order => ({ role, order }))))(
  "keeps only the current $role turn through working snapshots ($order)", async ({ role, order }) => {
    await projects.init();
    vi.useFakeTimers();
    const id = role + order;
    const worker = role === "worker";
    const live = () => worker ? projects.live : projects.chatLive[id];
    const thread = workerSnapshot(id, true);
    const same = order === "repeat" || order === "resume";
    const turn = order === "legacy" ? undefined : same ? "first" : "second";
    const open = () => worker ? projects.openThread(id) : projects.openChat(id);
    try {
      app.view = { kind: "project", section: "chat", id };
      vi.mocked(api.threadGet).mockReset().mockImplementation(async () => workerSnapshot(id, true));
      vi.mocked(api.projectChat).mockReset().mockResolvedValue({
        coordinator: role === "coordinator" ? thread.thread : null,
        reviewer: role === "reviewer" ? thread.thread : null,
        coordinator_running: true, reviewer_running: true, items: [], decisions: [],
        has_older: false, revision: "", unchanged: false,
      });
      await open();
      emit({ kind: "delta", thread_id: id, text: "OLD", turn_id: order === "legacy" ? undefined : "first" });
      if (order === "resume") emit({ kind: "status", thread_id: id, status: "waiting_for_you", turn_id: "first" });
      if (order !== "missed start") emit({ kind: "status", thread_id: id, status: "working", turn_id: turn });
      emit({ kind: "delta", thread_id: id, text: "NEW", turn_id: turn });
      expect(live()).toBe(same ? "OLDNEW" : "NEW");
      await open();
      expect(live()).toBe(same ? "OLDNEW" : "NEW");
      emit({ kind: "status", thread_id: id, status: "working", turn_id: turn });
      emit({ kind: "delta", thread_id: id, text: "!", turn_id: turn });
      expect(live()).toBe(same ? "OLDNEW!" : "NEW!");
    } finally {
      await projects.openThread(null);
      await projects.openChat(null);
      await vi.advanceTimersByTimeAsync(300);
      vi.useRealTimers();
    }
  },
);

it.each(["worker", "coordinator", "reviewer"].flatMap(role =>
  (["failed", "usage_limit", "working"] as const).flatMap(status =>
    ["snapshot", "during read", "before read", "same message suffix"].map(order => ({ role, status, order })))))(
  "reconciles $role $status without another history read ($order)", async ({ role, status, order }) => {
    await projects.init();
    vi.useFakeTimers();
    const id = [role, status, order].join("-");
    const worker = role === "worker";
    const live = () => worker ? projects.live : projects.chatLive[id] ?? "";
    const delta = (message_id: string, text: string) => emit({
      kind: "delta", thread_id: id, text, message_id,
      turn_id: status === "working" ? "one-turn" : message_id,
    });
    const answer = { id: "first", thread_id: id, kind: "assistant", text: "same" } as ThreadView["items"][number];
    const items = status === "working" ? [answer] : [];
    const thread = { id, status } as Thread;
    const get = vi.mocked(api.threadGet).mockReset();
    const chat = vi.mocked(api.projectChat).mockReset();
    try {
      app.view = { kind: "project", section: "chat", id };
      get.mockResolvedValueOnce({ ...workerSnapshot(id, true), thread, items });
      chat.mockResolvedValueOnce({
        coordinator: role === "coordinator" ? thread : null, reviewer: role === "reviewer" ? thread : null,
        coordinator_running: true, reviewer_running: true, items, decisions: [],
        has_older: false, revision: "", unchanged: false,
      });
      delta("first", "same");
      if (order === "before read") delta("second", "same");
      const opening = worker ? projects.openThread(id) : projects.openChat(id);
      if (order === "during read") delta("second", "same");
      if (order === "same message suffix") delta("first", "suffix");
      await opening;
      expect(worker ? projects.view?.running : role === "coordinator" ?
        projects.chat?.coordinator_running : projects.chat?.reviewer_running).toBe(true);
      const keep = order === "during read" || (order === "before read" && status === "working");
      expect(live()).toBe(keep ? "same" : "");
      delta("second", "next");
      if (status === "working") emit({ kind: "item", thread_id: id, item: answer });
      expect(live()).toBe(keep ? "samenext" : "next");
      expect(get.mock.calls).toEqual(worker ? [[id]] : []);
      expect(chat.mock.calls).toEqual(worker ? [] : [[id]]);
    } finally {
      await projects.openThread(null);
      await projects.openChat(null);
      await vi.advanceTimersByTimeAsync(300);
      vi.useRealTimers();
    }
  },
);

it.each((["failed", "usage_limit"] as const).flatMap(status =>
  [false, true].map(overtaken => ({ status, overtaken }))))(
  "reconciles a live $status header (newer delta: $overtaken)", async ({ status, overtaken }) => {
    await projects.init();
    vi.useFakeTimers();
    const id = "header-" + status;
    const fresh = workerSnapshot(id, true);
    fresh.thread.status = status;
    const get = vi.mocked(api.threadGet).mockReset().mockResolvedValueOnce(workerSnapshot(id, true))
      .mockResolvedValueOnce(fresh).mockResolvedValueOnce(workerSnapshot(id, true));
    try {
      await projects.openThread(id);
      emit({ kind: "delta", thread_id: id, text: "old", turn_id: "turn", message_id: "old" });
      emit({ kind: "status", thread_id: id, status: "working", turn_id: "turn" });
      if (overtaken) emit({ kind: "delta", thread_id: id, text: "new", turn_id: "next", message_id: "new" });
      await vi.advanceTimersByTimeAsync(500);
      expect(projects.live).toBe(overtaken ? "new" : "");
      expect(projects.view).toMatchObject({ running: true, thread: { status: overtaken ? "working" : status } });
    expect(get.mock.calls).toEqual([[id], [id, 0, "old"]]);
    } finally {
      await projects.openThread(null);
      vi.useRealTimers();
    }
});

it.each(["worker", "coordinator", "reviewer"])("repairs a lost answer during initial %s read", async role => {
  await projects.init();
  vi.useFakeTimers();
  const id = "opening-" + role;
  const worker = role === "worker";
  const fresh = workerSnapshot(id, true);
  fresh.thread.status = "idle";
  fresh.items = [{ kind: "assistant", id: "saved", thread_id: id, text: "answer" } as ThreadView["items"][number]];
  const get = vi.mocked(api.threadGet).mockReset().mockImplementation(async (_, limit) =>
    limit === 0 ? fresh : workerSnapshot(id, true));
  const chat = vi.mocked(api.projectChat).mockReset().mockResolvedValue({
    coordinator: role === "coordinator" ? workerSnapshot(id, true).thread : null,
    reviewer: role === "reviewer" ? workerSnapshot(id, true).thread : null,
    coordinator_running: true, reviewer_running: true, items: [], decisions: [],
    has_older: false, revision: "", unchanged: false,
  });
  try {
    app.view = { kind: "project", section: "chat", id };
    const opening = worker ? projects.openThread(id) : projects.openChat(id);
    emit({ kind: "delta", thread_id: id, text: "partial", message_id: "saved", turn_id: "turn" });
    emit({ kind: "status", thread_id: id, status: "idle", turn_id: "turn" });
    await opening;
    await vi.advanceTimersByTimeAsync(500);
    expect((worker ? projects.view : projects.chat)?.items.map(i => i.id)).toEqual(["saved"]);
    expect(get.mock.calls).toEqual(worker ? [[id], [id, 0, "saved"]] : [[id, 0, "saved"]]);
    expect(chat.mock.calls).toEqual(worker ? [] : [[id]]);
  } finally {
    await projects.openThread(null);
    await projects.openChat(null);
    vi.useRealTimers();
  }
});

it("limits each status to two automatic confirmations under sustained deltas", async () => {
  await projects.init();
  vi.useFakeTimers();
  const id = "sustained";
  try {
    const get = vi.mocked(api.threadGet).mockReset().mockResolvedValueOnce(workerSnapshot(id, true))
      .mockImplementation(async () => {
        emit({ kind: "delta", thread_id: id, text: "+" });
        const idle = workerSnapshot(id, true);
        idle.thread.status = "idle";
        return idle;
      });
    await projects.openThread(id);
    emit({ kind: "status", thread_id: id, status: "working" });
    await vi.advanceTimersByTimeAsync(4000);
    expect(get.mock.calls).toEqual([[id], [id, 0], [id, 0], [id, 0]]);
    expect(projects.live).toBe("+++");
    expect(projects.view?.thread.status).toBe("working");
  } finally {
    await projects.openThread(null);
    vi.useRealTimers();
  }
});

it.each(["opening", "scheduled", "in flight"])(
  "unmount cancels worker reads while %s and preserves cached replies", async stage => {
    await projects.init();
    vi.useFakeTimers();
    const id = "leave-" + stage;
    const pending = deferred<ThreadView>();
    const idle = workerSnapshot(id, true);
    idle.thread.status = "idle";
    try {
      const get = vi.mocked(api.threadGet).mockReset()
        .mockReturnValueOnce(stage === "opening" ? pending.promise : Promise.resolve(workerSnapshot(id, true)))
        .mockResolvedValueOnce(idle).mockReturnValueOnce(pending.promise);
      const leave = projects.mountThread(id);
      await vi.advanceTimersByTimeAsync(0);
      if (stage !== "opening") emit({ kind: "status", thread_id: id, status: "working" });
      emit({ kind: "delta", thread_id: id, text: "partial" });
      await vi.advanceTimersByTimeAsync(stage === "in flight" ? 160 : 0);
      leave();
      pending.resolve(idle);
      await vi.advanceTimersByTimeAsync(500);
      expect(projects.view).toBeNull();
      emit({ kind: "status", thread_id: id, status: "waiting_for_you" });
      await vi.advanceTimersByTimeAsync(500);
      const reads = stage === "opening" ? 1 : stage === "scheduled" ? 2 : 3;
      expect(get).toHaveBeenCalledTimes(reads);
      get.mockReset().mockImplementation(async key => workerSnapshot(key, true));
      const leaveOther = projects.mountThread("other");
      const leaveAgain = projects.mountThread(id);
      leaveOther();
      await vi.advanceTimersByTimeAsync(0);
      expect(projects.view?.thread.id).toBe(id);
      expect(projects.live).toBe("partial");
      expect(get.mock.calls).toEqual([["other"], [id]]);
      leaveAgain();
    } finally {
      await projects.openThread(null);
      await vi.advanceTimersByTimeAsync(500);
      vi.useRealTimers();
    }
  },
);

it.each(["idle", "working", "approval", "more text"] as const)(
  "rechecks an idle header overtaken by text without overriding %s", async outcome => {
    await projects.init();
    vi.useFakeTimers();
    const id = "confirm-" + outcome;
    const confirmation = deferred<ThreadView>();
    const idle = workerSnapshot(id, true);
    idle.thread.status = "idle";
    try {
      const get = vi.mocked(api.threadGet).mockReset().mockResolvedValueOnce(workerSnapshot(id, true))
        .mockResolvedValueOnce(idle).mockReturnValueOnce(confirmation.promise)
        .mockReturnValue(outcome === "approval" ? deferred<ThreadView>().promise : Promise.resolve(workerSnapshot(id, true)));
      await projects.openThread(id);
      emit({ kind: "status", thread_id: id, status: "working" });
      emit({ kind: "delta", thread_id: id, text: "last" });
      await vi.advanceTimersByTimeAsync(200);
      expect(get.mock.calls).toEqual([[id], [id, 0], [id, 0]]);
      expect(projects.live).toBe("last");
      if (outcome === "more text") emit({ kind: "delta", thread_id: id, text: " part" });
      if (outcome === "approval") emit({ kind: "status", thread_id: id, status: "waiting_for_you" });
      confirmation.resolve(outcome === "working" ? workerSnapshot(id, true) : idle);
      await vi.advanceTimersByTimeAsync(500);
      expect(projects.view?.thread.status).toBe(outcome === "approval" ? "waiting_for_you" :
        outcome === "more text" ? "working" : outcome);
      expect(projects.live).toBe(outcome === "idle" ? "" : outcome === "more text" ? "last part" : "last");
      expect(get).toHaveBeenCalledTimes(outcome === "approval" || outcome === "more text" ? 4 : 3);
    } finally {
      await projects.openThread(null);
      await vi.advanceTimersByTimeAsync(300);
      vi.useRealTimers();
    }
  },
);

it.each(["none", "approval", "restart", "delta", "next turn"])(
  "an idle header ends busy state unless overtaken by a newer transition (%s)", async transition => {
    await projects.init();
    vi.useFakeTimers();
    const id = "busy-" + transition;
    const header = deferred<ThreadView>();
    const newer = deferred<ThreadView>();
    try {
      vi.mocked(api.threadGet).mockReset().mockResolvedValueOnce(workerSnapshot(id, true))
        .mockReturnValueOnce(header.promise).mockReturnValue(newer.promise);
      await projects.openThread(id);
      emit({ kind: "delta", thread_id: id, text: "old" });
      emit({ kind: "status", thread_id: id, status: "working" });
      if (transition === "approval") emit({ kind: "status", thread_id: id, status: "waiting_for_you" });
      if (transition === "restart") emit({ kind: "process", thread_id: id, generation: 314, running: true });
      if (transition === "next turn") {
        emit({ kind: "status", thread_id: id, status: "idle" });
        emit({ kind: "status", thread_id: id, status: "working" });
      }
      if (["restart", "delta", "next turn"].includes(transition)) emit({ kind: "delta", thread_id: id, text: "new" });
      const result = workerSnapshot(id, true);
      result.thread.status = "idle";
      header.resolve(result);
      await vi.advanceTimersByTimeAsync(0);
      expect(projects.live).toBe(transition === "none" || transition === "approval" ? "" : "new");
      expect(projects.view?.thread.status).toBe(transition === "none" ? "idle" :
        transition === "approval" ? "waiting_for_you" : "working");
      expect(projects.view?.running).toBe(true);
    } finally {
      await projects.openThread(null);
      newer.resolve(workerSnapshot(id, true));
      await vi.advanceTimersByTimeAsync(300);
      vi.useRealTimers();
    }
  },
);

it.each(["pause", "turn"])("a delayed idle read honors the exact %s boundary", async boundary => {
  await projects.init();
  vi.useFakeTimers();
  try {
    const id = "boundary-" + boundary;
    const snapshot = workerSnapshot(id, true);
    snapshot.thread.status = "idle";
    vi.mocked(api.threadGet).mockReset().mockResolvedValueOnce(snapshot);
    emit({ kind: "delta", thread_id: id, text: "one" });
    const opening = projects.openThread(id);
    emit({ kind: "delta", thread_id: id, text: " two" });
    if (boundary === "turn") {
      emit({ kind: "status", thread_id: id, status: "working" });
      emit({ kind: "delta", thread_id: id, text: "three" });
    }
    emit({ kind: "status", thread_id: id, status: "waiting_for_you" });
    await opening;
    expect(projects.live).toBe(boundary === "turn" ? "three" : "one two");
    expect(projects.view?.thread.status).toBe("waiting_for_you");
  } finally {
    await projects.openThread(null);
    await vi.advanceTimersByTimeAsync(300);
    vi.useRealTimers();
  }
});
