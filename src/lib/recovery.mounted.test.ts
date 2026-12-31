// @vitest-environment jsdom
import { afterAll, beforeAll, expect, it, vi } from "vitest";
import { flushSync, mount, unmount } from "svelte";
import { invoke } from "@tauri-apps/api/core";
import Sidebar from "./Sidebar.svelte";
import WorkersPane from "./WorkersPane.svelte";
import ThreadView from "../views/ThreadView.svelte";
import { app } from "./state.svelte";
import { chat } from "./chat.svelte";
import { cloudListDetail, projects, workerStatus } from "./projects.svelte";
import { forgetHistory } from "./historyCache";
import type { CloudMonitor, Project, ThreadEvent, ThreadView as Snapshot, WorkerRow } from "./api.svelte";

// Keep the desktop command wrappers. A swallowed IPC error must still fail the no-write check.
const events = vi.hoisted(() => {
  Object.defineProperty(window, "__TAURI_INTERNALS__", { value: {}, configurable: true });
  return new Map<string, (event: { payload: ThreadEvent }) => void>();
});
vi.mock("@tauri-apps/api/core", async original => ({
  ...await original<typeof import("@tauri-apps/api/core")>(), invoke: vi.fn(),
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: async (name: string, cb: (event: { payload: ThreadEvent }) => void) => {
    events.set(name, cb);
    return () => events.delete(name);
  },
}));

const minute = 60_000;
const restart = Date.parse("2026-01-01T12:00:00Z");
const later = restart + 65 * minute;
const progress = restart - 25_000;
const fresh = later - 8_000;
const stamp = (ms: number) => new Date(ms).toLocaleString().replace(/\s+/g, " ");
const project = { id: "fixture", name: "Recovery" } as Project;

function cohort(after: boolean): WorkerRow[] {
  return Array.from({ length: 11 }, (_, index) => {
    const n = index + 1;
    const history = n > 8;
    const live = n === 1 && after;
    const activity = history ? null : live ? fresh : progress;
    const monitor: CloudMonitor = {
      state: live ? "live" : history || !after ? "unknown" : "stale",
      passive: !live, disconnected: !live, warned: after && !live && !history,
      since: activity ?? 0, last_activity: activity, last_event: activity,
      activity: history ? null : live ? "File change" : "Command",
      // Each busy receipt predates restart. One worker has only the legacy local string.
      last_busy: n >= 2 && n <= 7 ? restart - n * 1000 : null,
      last_check: history ? null : restart - 15_000, transport_error: null,
    };
    return {
      project_name: project.name, account_name: "Fixture", running: !history,
      thread: {
        id: "worker-" + n, number: n, project_id: project.id, kind: "worker", generation: 3,
        backend: "codex", cloud: true, cloud_env: null, cloud_monitor: monitor,
        status: history ? "stopped" : "working", profile: history ? "read_only" : "edit_in_worktree",
        title: "Task " + n, task: "Fixture", session_id: "task-" + n, account_id: "seat",
        started_at: restart - 37 * minute, updated_at: live ? fresh : restart,
        last_activity: "busy for 0 min", model: null, branch: "fixture/" + n, base: "main",
        worktree_path: null, visual: false, issue: null, pr_url: null, error: null,
        created_by: "user", plan: null, extra_allow: [],
      },
    };
  });
}

let rows = cohort(false);
const unexpected: string[] = [];
const root = document.createElement("main");
const text = (node: Element) => (node.textContent ?? "").replace(/\s*·\s*/g, " · ").replace(/\s+/g, " ").trim();
const buttons = (selector: string) => [...root.querySelectorAll<HTMLButtonElement>(selector)];
function listEntry(n: number) {
  const title = "Task " + n;
  const sidebar = buttons(".thr").find(b => text(b.querySelector(".t")!) === title)!;
  const pane = buttons(".wrow").find(b => text(b.querySelector(".name")!) === "☁ " + title)!;
  return { sidebar, pane };
}
function visible(n: number) {
  const { sidebar, pane } = listEntry(n);
  const thread = root.querySelector(".thread")!;
  expect(text(thread.querySelector("h1")!)).toBe("Task " + n);
  return {
    list: sidebar.title.replace(/\s+/g, " "), accessible: sidebar.getAttribute("aria-label")?.replace(/\s+/g, " "),
    pane: text(pane), header: text(thread.querySelector("header")!),
    draft: thread.querySelector("textarea")?.value,
  };
}
let opened: ReturnType<typeof mount> | undefined;
async function visit(n: number) {
  if (opened) await unmount(opened);
  listEntry(n).sidebar.click();
  flushSync();
  const view = app.view;
  if (view.kind !== "thread" || view.id !== "worker-" + n) throw Error("Wrong thread selected");
  opened = mount(ThreadView, { target: root, props: { id: view.id } });
  await vi.advanceTimersByTimeAsync(0);
  return visible(n);
}

// Capture a single restart and navigate through the whole cohort once. Each assertion
// below examines the same mounted run, independent of test ordering.
let initial: ReturnType<typeof visible>;
const seen: ReturnType<typeof visible>[] = [];
const lists: ReturnType<typeof mount>[] = [];
beforeAll(async () => {
  vi.useFakeTimers();
  vi.setSystemTime(restart);
  chat.now = restart;
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  HTMLElement.prototype.scrollTo = vi.fn();
  vi.mocked(invoke).mockImplementation(async (cmd, args) => {
    if (cmd === "workers_list") return structuredClone(rows);
    if (cmd === "project_group_chats") return [];
    if (cmd === "project_delivery") return { enabled: true, paused: null, deliverables: [] };
    if (cmd === "thread_get") {
      const row = rows.find(w => w.thread.id === (args as { id: string }).id)!;
      return {
        thread: structuredClone(row.thread), running: row.running, items: [], decisions: [],
        dirty: null, delivery: null, git_error: null, revision: "snapshot", unchanged: false, has_older: false,
      } satisfies Snapshot;
    }
    unexpected.push(cmd);
    throw Error("Unexpected IPC " + cmd);
  });
  app.accounts = [{ id: "seat", name: "Fixture", kind: "codex", folder: null }];
  projects.list = [project];
  app.view = { kind: "project", id: project.id, section: "chat" };
  document.body.appendChild(root);
  await projects.loadWorkers();
  lists.push(mount(Sidebar, { target: root }), mount(WorkersPane, { target: root }));
  flushSync();
  // How long a cloud task has been silent is part of the details.
  buttons('[aria-label="Worker details"]')[0].click();
  flushSync();
  flushSync();
  // Saved reviews fold away in both lists until they're asked for.
  expect(buttons(".wrow")).toHaveLength(8);
  buttons(".fin")[0].click();
  flushSync();
  expect(buttons(".wrow")).toHaveLength(11);
  expect(buttons(".thr")).toHaveLength(8);
  buttons(".grp").find(b => text(b).includes("Recently done"))!.click();
  flushSync();
  expect(buttons(".thr")).toHaveLength(11);
  initial = await visit(1);

  // Only one task gets an independent new provider item. The seven quiet monitors
  // receive status updates without advancing their activity or busy timestamps.
  vi.setSystemTime(later);
  chat.now = later;
  rows = cohort(true);
  for (const { thread: t } of rows.slice(0, 8)) {
    events.get("thread-event")!({ payload: {
      kind: "cloud_monitor", thread_id: t.id, generation: t.generation, project_id: t.project_id,
      account_id: t.account_id, session_id: t.session_id, monitor: t.cloud_monitor!,
    } });
  }
  await projects.loadWorkers();
  flushSync();
  seen.push(visible(1));
  for (let n = 2; n <= 11; n++) seen.push(await visit(n));
});

afterAll(async () => {
  if (opened) await unmount(opened);
  for (const component of lists) await unmount(component);
  root.remove();
  localStorage.removeItem("council.sections");
  forgetHistory(null);
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

it("shows new provider activity for exactly one task across the list, pane and open thread", () => {
  for (const surface of [initial.list, initial.pane, initial.header]) expect(surface).toMatch(/unknown/i);
  const [live] = seen;
  expect(live.accessible).toBe(live.list);
  for (const surface of [live.list, live.pane, live.header]) {
    expect(surface).toContain("Live stream");
    expect(surface).not.toMatch(/local monitor only|stale|busy confirmed/i);
  }
  expect(live.header).toContain("Interrupt");
  expect(live.header).not.toContain("Stop monitor");
  expect(live.pane).toContain("Codex progress less than a minute ago");
  expect(live.header).toContain("Codex progress less than a minute ago · " + stamp(fresh));
  expect(live.header).toContain("File change");
});

it("keeps seven silent tasks stale with 65 minutes of real inactivity", () => {
  for (const task of seen.slice(1, 8)) {
    for (const surface of [task.list, task.pane, task.header]) {
      expect(surface).toMatch(/stale.*unknown/i);
      expect(surface).not.toMatch(/busy for 0 min|live stream|reconnected|resumed|recovered|successful|working/i);
    }
    expect(task.pane).toContain("Last Codex progress 65 min ago");
    expect(task.header).toContain("Last Codex progress 65 min ago · " + stamp(progress));
    expect(task.header).toContain("Local CLI help checked " + stamp(restart - 15_000));
    expect(task.header).toContain("No passive reconnect or replay");
  }
});

it("identifies the restored local monitor separately from cloud status in both lists", () => {
  for (const task of [initial, ...seen.slice(1, 8)]) {
    expect(task.list).toMatch(/local monitor only/i);
    expect(task.accessible).toBe(task.list);
    expect(task.pane).toMatch(/local monitor only/i);
    expect(task.list).toContain(task === initial ? "less than a minute ago" : "65 min ago");
  }
});

it("identifies local-only monitoring on the thread without claiming cloud recovery", () => {
  for (const task of [initial, ...seen.slice(1, 8)]) {
    expect(task.header).toMatch(/local monitor only/i);
    expect(task.header).not.toMatch(/live stream|resumed|recovered|reconnected/i);
  }
});

it("offers to stop a passive monitor without implying that a remote turn can be interrupted", () => {
  for (const task of [initial, ...seen.slice(1, 8)]) {
    expect(task.header).not.toContain("Interrupt");
    for (const surface of [task.pane, task.header]) expect(surface).not.toMatch(/37m|1h 42m/);
    expect(task.header).toContain("Stop monitor");
  }
});

it("keeps each actual busy receipt separate from CLI checks and local busy text", () => {
  for (const key of ["header", "pane", "list"] as const) {
    expect(seen[7][key]).not.toContain("Busy confirmed");
    for (const [index, task] of seen.slice(1, 7).entries()) {
      expect(task[key], key).toContain("Busy confirmed " + stamp(restart - (index + 2) * 1000));
    }
  }
});

it("keeps all three stopped reviews in saved history outside the active cohort", () => {
  for (const task of seen.slice(8)) {
    expect(task.accessible).toBe(task.list);
    for (const surface of [task.list, task.pane, task.header]) {
      expect(surface).toContain("Saved history");
      expect(surface).not.toMatch(/local monitor only|busy confirmed|live stream|restore monitor|retry|resume|interrupt/i);
    }
    expect(task.header).toContain("Current status unknown");
    expect(task.header).toContain("Last Codex progress unknown");
    expect(task.draft).toBeUndefined();
  }
});

it("never invents a recovery draft or submits a turn, retry, resume or other write", () => {
  expect([initial, ...seen.slice(0, 8)].map(t => t.draft)).toEqual(Array(9).fill(""));
  expect(unexpected).toEqual([]);
});

it("never infers busy or progress times from a local clock, a CLI check or an invalid receipt", () => {
  const { thread } = cohort(true)[1];
  for (const at of [null, 0, -1, NaN, Infinity, later + 1]) {
    thread.cloud_monitor = { ...thread.cloud_monitor!, state: "busy", passive: false, last_activity: at, last_busy: at };
    expect(cloudListDetail(thread, later)).toBe("Last Codex progress unknown");
    expect(workerStatus(thread, later).label).toBe("Cloud status unknown");
  }
});
