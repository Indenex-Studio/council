import { afterEach, expect, it, vi } from "vitest";
import type { Item, ThreadEvent } from "./api.svelte";
import { canApprove, projects } from "./projects.svelte";

const mocks = vi.hoisted(() => ({
  threadGet: vi.fn(),
  connection: (_connected: boolean) => {},
  event: (_e: ThreadEvent) => {},
}));
vi.mock("./api.svelte", () => ({
  api: {
    threadGet: mocks.threadGet,
    projectsList: async () => [],
    workersList: async () => [],
    decisionsOpen: async () => [],
  },
  onEvent: (name: string, cb: typeof mocks.event) => {
    if (name === "thread-event") mocks.event = cb;
    if (name === "remote-stream") mocks.connection = cb as unknown as typeof mocks.connection;
  },
}));

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

const summary: Item = {
  id: "card", thread_id: "worker", kind: "approval", label: "commandExecution",
  text: "Review requested command", status: "open", data: null, ref: null, created_at: 1,
};
const live = { ...summary, data: { live: true, tool: summary.label, input: { command: "private" } } };
it("offers denial only for expanded Codex permissions", () => {
  expect(canApprove({ ...live, label: "permissions", data: {
    live: true, tool: "permissions", input: { permissions: { network: { enabled: true } } },
  } })).toBe(false);
});

const closed = { ...summary, status: "expired" };
const view = (item: Item) => ({ thread: { id: item.thread_id }, items: [item] });

it("retires only the matching card on a failed read and clears stale status controls", async () => {
  vi.useFakeTimers();
  vi.stubGlobal("window", globalThis);
  await projects.init();
  const second = { ...live, id: "still-live" };
  mocks.threadGet.mockResolvedValueOnce({ ...view(live), items: [live, second] });
  await projects.openThread("worker");
  mocks.threadGet.mockRejectedValueOnce(new Error("storage unavailable"));
  mocks.event({ kind: "approval_retired", thread_id: "worker", item_id: live.id });
  await vi.advanceTimersByTimeAsync(0);
  expect(projects.view?.items).toEqual([second]);
  mocks.threadGet.mockRejectedValueOnce(new Error("storage unavailable"));
  mocks.event({ kind: "status", thread_id: "worker", status: "working" });
  await vi.advanceTimersByTimeAsync(0);
  expect(projects.view?.items).toEqual([]);
  await projects.openThread(null);
  await vi.runAllTimersAsync();
});

it("requires live evidence even for an open approval summary", () => {
  expect(canApprove(summary)).toBe(false);
  expect(canApprove(live)).toBe(true);
  expect(canApprove({ ...live, status: "expired" })).toBe(false);
  expect(canApprove({ ...live, data: { ...live.data, input: {} } })).toBe(false);
  const file = { ...summary, label: "fileChange", data: { live: true, tool: "fileChange", fileChange: { verified: false, managed: false } } };
  expect(canApprove(file)).toBe(false);
  file.data.fileChange.verified = true;
  expect(canApprove(file)).toBe(false);
  file.data.fileChange.managed = true;
  expect(canApprove(file)).toBe(true);
});

it("treats streamed cards as invalidations and discards stale loads during reopen", async () => {
  await projects.init();
  mocks.threadGet.mockResolvedValueOnce(view(live));
  await projects.openThread("worker");
  expect(projects.view?.items[0].data.input.command).toBe("private");
  let resolve!: (value: unknown) => void;
  mocks.threadGet.mockReturnValueOnce(new Promise((done) => { resolve = done; }));
  mocks.event({ thread_id: "worker", kind: "item_updated", item: closed });
  expect(projects.view?.items).toHaveLength(0);
  mocks.threadGet.mockResolvedValueOnce(view(closed));
  mocks.event({ thread_id: "worker", kind: "item", item: live });
  await Promise.resolve();
  resolve(view(live));
  await Promise.resolve();
  expect(projects.view?.items).toEqual([closed]);

  mocks.threadGet.mockReturnValueOnce(new Promise((done) => { resolve = done; }));
  const reopening = projects.openThread("worker");
  mocks.threadGet.mockResolvedValueOnce(view(closed));
  mocks.event({ thread_id: "worker", kind: "item_updated", item: closed });
  resolve(view(live));
  await reopening;
  expect(projects.view?.items).toEqual([closed]);
  mocks.threadGet.mockResolvedValueOnce(view(live));
  await projects.openThread("worker");
  mocks.connection(false);
  expect(projects.view?.items).toHaveLength(0);
  mocks.threadGet.mockResolvedValueOnce(view(closed));
  mocks.connection(true);
  await Promise.resolve();
  expect(projects.view?.items).toEqual([closed]);
  await projects.openThread(null);
});
