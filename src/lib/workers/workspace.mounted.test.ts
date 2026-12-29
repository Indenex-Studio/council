// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { flushSync, mount, unmount } from "svelte";
import { api, type OrchestrationDashboard, type Thread } from "../api.svelte";
import { app } from "../state.svelte";
import { projects } from "../projects.svelte";
import { mockDashboard } from "../dashboardMock";
import Workspace from "./Workspace.svelte";
import WorkersPane from "../WorkersPane.svelte";

const root = document.createElement("main");
let view: ReturnType<typeof mount> | null = null;
let data: OrchestrationDashboard;
const text = () => root.textContent!.replace(/\s+/g, " ");
const btn = (name: string) => [...root.querySelectorAll("button")].find(b =>
  b.textContent.trim().startsWith(name) || b.getAttribute("aria-label") === name)!;
const click = (name: string) => flushSync(() => btn(name).click());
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
  vi.spyOn(api, "orchestrationDashboard").mockImplementation(async () => data);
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

it("traces owners without writing, keeps active project and opens the requested thread only", async () => {
  const archive = vi.spyOn(api, "orchestrationArchive");
  const restore = vi.spyOn(api, "orchestrationRestore");
  const send = vi.spyOn(api, "threadSend");
  const ack = vi.spyOn(api, "orchestrationHoldAcknowledge");
  await start();
  click("T5");
  expect(text()).toContain("Automatic completion");
  expect(root.querySelectorAll(".trace")).toHaveLength(2);
  click("Monitor");
  expect(text()).toContain("Last confirmed event");
  click("Operations");
  expect(app.view.kind).toBe("project");
  flushSync(() => root.querySelector<HTMLButtonElement>(".trace button")!.click());
  expect(app.view).toEqual({ kind: "thread", id: "w2", projectId: "p1" });
  for (const action of [archive, restore, send, ack]) expect(action).not.toHaveBeenCalled();
});

it("bounds a large queue and filters by number and role without crossing projects", async () => {
  data.tasks = Array.from({ length: 1500 }, (_, i) => ({
    ...data.tasks[5], id: String(i), number: i, title: "Long ".repeat(50), task_kind: i === 1 ? "review" : null,
  }));
  projects.workers = [{ project_name: "Other", account_name: "Other", running: true,
    thread: { id: "1501", number: 1501, kind: "worker", project_id: "other", title: "Foreign" } as Thread }];
  await start();
  expect(root.querySelectorAll("article")).toHaveLength(12);
  click("Next page");
  expect(text()).toContain("13–24 of 1500");
  const input = root.querySelector("input")!;
  input.value = "t1499";
  flushSync(() => input.dispatchEvent(new Event("input")));
  expect(root.querySelectorAll("article")).toHaveLength(1);
  expect(text()).toContain("T1499");
  expect(text()).not.toContain("Foreign");
  input.value = "";
  flushSync(() => input.dispatchEvent(new Event("input")));
  click("Filter tasks");
  const select = root.querySelector<HTMLSelectElement>('select[aria-label="Role"]')!;
  select.value = "Reviewer";
  flushSync(() => select.dispatchEvent(new Event("change")));
  expect(root.querySelectorAll("article")).toHaveLength(1);
  expect(text()).toContain("T1");
});

it("pauses while hidden, ignores late results, and stops refreshing when unmounted", async () => {
  const hidden = vi.spyOn(document, "hidden", "get").mockReturnValue(false);
  let finish!: (data: OrchestrationDashboard) => void;
  const pending = new Promise<OrchestrationDashboard>(resolve => finish = resolve);
  vi.mocked(api.orchestrationDashboard).mockReturnValueOnce(pending);
  await start();
  await vi.advanceTimersByTimeAsync(10_000);
  expect(api.orchestrationDashboard).toHaveBeenCalledTimes(1);
  hidden.mockReturnValue(true);
  flushSync(() => document.dispatchEvent(new Event("visibilitychange")));
  finish({ ...data, tasks: [] });
  await vi.advanceTimersByTimeAsync(30_000);
  expect(api.orchestrationDashboard).toHaveBeenCalledTimes(1);
  expect(text()).not.toContain("No workers");
  hidden.mockReturnValue(false);
  flushSync(() => document.dispatchEvent(new Event("visibilitychange")));
  await vi.advanceTimersByTimeAsync(1);
  expect(api.orchestrationDashboard).toHaveBeenCalledTimes(2);
  expect(text()).toContain("T5");
  await unmount(view!);
  view = null;
  await vi.advanceTimersByTimeAsync(60_000);
  expect(api.orchestrationDashboard).toHaveBeenCalledTimes(2);
});

it("keeps stale and failed snapshots visibly uncertain until a fresh read", async () => {
  data.generated_at -= 31_000;
  await start();
  expect(text()).toContain("Stale dashboard");
  expect(root.querySelector(".summary")).toBeNull();
  vi.mocked(api.orchestrationDashboard).mockRejectedValueOnce(new Error("Unavailable"));
  await vi.advanceTimersByTimeAsync(5000);
  expect(text()).toContain("Unavailable");
  click("Map");
  expect(text()).toContain("Current status unknown");
  data = mockDashboard(Date.now());
  await vi.advanceTimersByTimeAsync(5000);
  expect(text()).not.toContain("Stale dashboard");
  expect(text()).not.toContain("Unavailable");
});

it("requires explicit selection and submission before archiving and restores only the chosen task", async () => {
  vi.spyOn(api, "orchestrationStale").mockResolvedValue([{
    id: "w8", number: 8, title: "Review", stage: "reviewed", reason: "Finished", pr_url: null, idle_ms: 1000, branch: null, dependents: [],
  }]);
  const archive = vi.spyOn(api, "orchestrationArchive").mockResolvedValue({ archived: ["w8"], skipped: [] });
  const restore = vi.spyOn(api, "orchestrationRestore").mockResolvedValue(1);
  await start();
  click("Review stale tasks");
  await vi.advanceTimersByTimeAsync(0);
  expect(btn("Archive 0").disabled).toBe(true);
  click("Select page");
  expect(archive).not.toHaveBeenCalled();
  click("Archive 1");
  await vi.advanceTimersByTimeAsync(0);
  expect(archive).toHaveBeenCalledWith("p1", ["w8"]);
  const scope = root.querySelector<HTMLSelectElement>('select[aria-label="Task scope"]')!;
  scope.value = "Archived";
  flushSync(() => scope.dispatchEvent(new Event("change")));
  click("T12");
  expect(restore).not.toHaveBeenCalled();
  flushSync(() => root.querySelector<HTMLButtonElement>(".actions button")!.click());
  await vi.advanceTimersByTimeAsync(0);
  expect(restore).toHaveBeenCalledWith("p1", ["w12"]);
});

it("shares the active dashboard's hold evidence with Activity and releases it on exit", async () => {
  const task = data.tasks[5];
  task.queue_phase = "launch_unknown";
  projects.workers = [{ project_name: "Test", account_name: "Test", running: false,
    thread: { id: task.id, number: task.number, title: task.title, status: task.status,
      backend: task.backend, cloud: false, updated_at: task.updated_at, kind: "worker", project_id: "p1" } as Thread }];
  localStorage.setItem("council.notRunning", "open");
  const pane = mount(WorkersPane, { target: root });
  const status = () => root.querySelector(".wrow .status")!.textContent;
  try {
    flushSync();
    expect(status()).toContain("Queued");
    await start();
    expect(status()).toContain("On hold");
    vi.mocked(api.orchestrationDashboard).mockRejectedValueOnce(new Error("Unavailable"));
    await vi.advanceTimersByTimeAsync(5000);
    expect(status()).toContain("Unknown");
    await unmount(view!);
    view = null;
    flushSync();
    expect(status()).toContain("Queued");
    expect(api.orchestrationDashboard).toHaveBeenCalledTimes(2);
  } finally {
    await unmount(pane);
    localStorage.removeItem("council.notRunning");
  }
});
