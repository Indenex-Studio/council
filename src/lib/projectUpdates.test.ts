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
    threadGet: vi.fn(), projectChat: vi.fn(), projectGroupChats: vi.fn(), workersList: vi.fn(async () => []),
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
