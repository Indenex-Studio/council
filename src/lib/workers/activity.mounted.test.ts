// @vitest-environment jsdom
import { afterEach, expect, it, vi } from "vitest";
import { flushSync, mount, unmount } from "svelte";
import WorkersPane from "../WorkersPane.svelte";
import { api, remoteState, type Thread, type WorkerRow } from "../api.svelte";
import { chat } from "../chat.svelte";
import { projects } from "../projects.svelte";
import { app } from "../state.svelte";
import * as work from "./work";

const target = document.createElement("main");
const cards = () => [...target.querySelectorAll<HTMLButtonElement>(".wrow")];
const button = (name: string) => target.querySelector<HTMLButtonElement>(`button[aria-label="${name}"]`)!;
const numbers = () => cards().map(b => b.querySelector(".num")!.textContent);
let pane: ReturnType<typeof mount>;
const now = Date.now();
function worker(number: number, project = "a", status: Thread["status"] = "working"): WorkerRow {
  return {
    project_name: project, account_name: "Test seat", running: status === "working",
    thread: {
      id: project + number, number, title: "Task " + number, project_id: project, kind: "worker",
      backend: "claude", profile: "edit_in_worktree", status, cloud: false,
      updated_at: now - number * 1000, worktree_path: "@studio:/repo", branch: "feature/" + number,
    } as Thread,
  };
}
function open(rows: WorkerRow[]) {
  app.view = { kind: "project", id: "a", section: "chat" };
  projects.workers = rows;
  document.body.append(target);
  pane = mount(WorkersPane, { target });
  flushSync();
}
afterEach(async () => {
  await unmount(pane);
  target.remove();
  target.replaceChildren();
  projects.workers = [];
  app.view = { kind: "ask" };
  remoteState.offline = false;
  chat.now = now;
  localStorage.removeItem("council.notRunning");
  vi.restoreAllMocks();
});

it("bounds each list and follows the open project and selected thread across pages", () => {
  const queued = Array.from({ length: 500 }, (_, i) => worker(i + 1));
  const done = Array.from({ length: 200 }, (_, i) => worker(i + 501, "a", "done"));
  open([worker(801, "b", "failed"), ...queued, ...done]);
  expect(cards()).toHaveLength(12);
  expect(numbers()[0]).toBe("T1");
  flushSync(() => button("Next active page").click());
  expect(numbers()[0]).toBe("T13");
  flushSync(() => { projects.workers = [...projects.workers]; });
  expect(numbers()[0]).toBe("T13");
  flushSync(() => { app.view = { kind: "thread", id: "a699", projectId: "a" }; });
  expect(target.querySelector('.wrow[aria-current="true"] .num')?.textContent).toBe("T699");
  expect(button("Next finished page").disabled).toBe(true);
  flushSync(() => button("Previous finished page").click());
  expect(cards()).toHaveLength(24);
  flushSync(() => { app.view = { kind: "project", id: "b", section: "chat" }; });
  // Nothing runs in b, so the page starts again with what runs elsewhere. What failed is folded away.
  expect(numbers()[0]).toBe("T1");
  expect(cards()).toHaveLength(12);
  flushSync(() => [...target.querySelectorAll("button")].find(b => b.textContent!.includes("Not running"))!.click());
  expect(numbers().at(-1)).toBe("T801");
});

it("keeps thread routes and review details scoped to each worker's project without polling", () => {
  const selectors = vi.spyOn(work, "workItems");
  const fetch = vi.spyOn(api, "orchestrationDashboard");
  const change = vi.spyOn(api, "devicesDefault");
  open([worker(4, "b"), { ...worker(7), review_of: "b4" }]);
  expect(numbers()).toEqual(["T7", "T4"]);
  expect(cards()[0].textContent).not.toContain("T4");
  const calls = selectors.mock.calls.length;
  flushSync(() => { chat.now += 1000; });
  flushSync(() => button("Worker details").click());
  expect(selectors).toHaveBeenCalledTimes(calls);
  expect(cards()[0].textContent).toContain("studio");
  expect(cards()[0].textContent).toContain("Test seat");
  expect(cards()[0].textContent).toContain("feature/7");
  flushSync(() => cards()[1].click());
  expect(app.view).toEqual({ kind: "thread", id: "b4", projectId: "b" });
  expect(fetch).not.toHaveBeenCalled();
  expect(change).not.toHaveBeenCalled();
});

it("keeps cached activity unconfirmed after Remote reconnects until a fresh worker list arrives", () => {
  const before = worker(1);
  open([before]);
  const state = () => cards()[0].querySelector(".status")!.textContent;
  expect(state()).toMatch(/running/i);
  flushSync(() => { remoteState.offline = true; });
  expect(state()).toMatch(/unknown/i);
  flushSync(() => { remoteState.offline = false; });
  expect(state()).toMatch(/unknown/i);
  flushSync(() => { projects.workers = [worker(1)]; });
  expect(state()).toMatch(/running/i);
});
