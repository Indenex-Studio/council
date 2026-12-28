// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { flushSync, mount, unmount } from "svelte";
import { fromStore, writable } from "svelte/store";
import { invoke } from "@tauri-apps/api/core";
import type { Decision, Project, WorkerRow } from "../lib/api.svelte";
import { projects } from "../lib/projects.svelte";
import { app } from "../lib/state.svelte";
import WorkspaceTimeline from "./WorkspaceTimeline.svelte";

const listeners = vi.hoisted(() => {
  Object.defineProperty(window, "__TAURI_INTERNALS__", { value: {}, configurable: true });
  return new Map<string, Set<(event: { payload: unknown }) => void>>();
});
vi.mock("@tauri-apps/api/core", async original => ({
  ...await original<typeof import("@tauri-apps/api/core")>(), invoke: vi.fn(),
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: async (name: string, cb: (event: { payload: unknown }) => void) => {
    if (!listeners.has(name)) listeners.set(name, new Set());
    listeners.get(name)!.add(cb);
    return () => listeners.get(name)!.delete(cb);
  },
}));

const ipc = vi.mocked(invoke);
const target = document.createElement("main");
const props = writable<{ project: Project; section: "timeline" | "inbox" }>();
const current = fromStore(props);
const sha = "a".repeat(40);
const now = Date.now();
const worker = (id: string, number: number, extra = {}) => ({
  thread: { id, project_id: id[0], number, title: "Layout " + id, kind: "worker", backend: "claude", status: "idle", updated_at: now - number, generation: 1, ...extra },
  running: false, archived: false, review_of: null,
}) as unknown as WorkerRow;
const decision = (id: string, extra = {}) => ({
  id, project_id: "p", thread_id: "seat", asked_by: "Coordinator", question: "Include common names?\nIt adds two pages.", options: ["Yes", "No"],
  recommended: 1, answer: null, ts: now - 5000, images: [], signoff_for: null, signoff_sha: null, concept_only: false, ...extra,
}) as Decision;
const item = (id: string, thread_id: string, kind: string, text: string, created_at: number) =>
  ({ id, thread_id, kind, text, created_at, label: "Council", data: null, status: null, ref: null });
const settle = async () => { for (let i = 0; i < 4; i++) await new Promise(done => setTimeout(done, 0)); flushSync(); };
const body = () => target.textContent!;
const titles = () => [...target.querySelectorAll("h3")].map(h => h.textContent);
const tabs = () => [...target.querySelectorAll<HTMLElement>("[role=tab]")];
const button = (text: string, at = 0) => [...target.querySelectorAll("button")].filter(b => b.textContent.trim() === text)[at];
const emit = (name: string, payload: unknown) => { for (const cb of listeners.get(name) ?? []) cb({ payload }); flushSync(); };

let mounted: ReturnType<typeof mount>;
let answers: Record<string, (args: { projectId: string; id: string }) => unknown>;
const start = async (section: "timeline" | "inbox" = "timeline") => {
  props.set({ project: { id: "p", name: "Print" } as Project, section });
  mounted = mount(WorkspaceTimeline, { target, props: { get project() { return current.current.project; }, get tab() { return current.current.section === "inbox" ? "inbox" as const : "activity" as const; } } });
  await settle();
};

beforeEach(() => {
  document.body.append(target);
  app.view = { kind: "project", id: "p", section: "timeline" };
  app.focusItem = null;
  projects.workers = [worker("p1", 1), worker("x1", 9)];
  projects.threads = { p: [projects.workers[0].thread], x: [projects.workers[1].thread] };
  projects.openDecisions = [decision("d1"), decision("d2", { signoff_for: "p1", signoff_sha: sha, question: "Is the index ready?", ts: now - 1000 }),
    decision("dx", { project_id: "x", question: "Private question" })];
  projects.decisionsStale = false;
  answers = {
    project_chat: ({ projectId }) => ({ coordinator: { id: "seat", project_id: projectId, status: "idle", backend: "claude", kind: "coordinator" }, reviewer: null,
      coordinator_running: false, reviewer_running: false, revision: "r", unchanged: false, has_older: false,
      items: [item("talk", "seat", "assistant", "Just talking", now - 100), item("n1", "seat", "note", projectId + " note", now - 2000)],
      decisions: [decision("closed", { question: "Closed since" })] }),
    thread_get: ({ id }) => ({ thread: projects.workers.find(w => w.thread.id === id)!.thread, running: false, revision: "r", unchanged: false, has_older: false,
      items: [item("e1", id, "error", "Font missing", now - 3000)], decisions: [], dirty: null }),
    visuals_list: ({ projectId }) => [{ id: "v1", project_id: projectId, thread_id: null, kind: "final", caption: projectId + " index", by_label: "Layout", status: "new", created_at: now - 4000 }],
    parked_list: ({ projectId }) => [
      { id: "k1", project_id: projectId, title: "Autumn edition", detail: "", status: "parked", by_label: "You", created_at: now - 3 * 86_400_000 },
      { id: "k2", project_id: projectId, title: "No date", detail: "", status: "parked", by_label: "You", created_at: 0 }],
    orchestration_dashboard: ({ projectId }) => ({ project_id: projectId, generated_at: now, tasks: [], seats: [], actions: [], summary: {} }),
  };
  ipc.mockReset().mockImplementation(async (cmd, args) => {
    if (!answers[cmd]) throw Error("Unexpected command " + cmd);
    return answers[cmd](args as { projectId: string; id: string });
  });
});
afterEach(async () => {
  await unmount(mounted);
  target.remove();
  expect([...listeners.values()].every(l => !l.size)).toBe(true);
  // Reading never answers, launches or changes anything.
  expect(ipc.mock.calls.filter(([cmd]) => !["project_chat", "thread_get", "visuals_list", "parked_list", "orchestration_dashboard"].includes(cmd))).toEqual([]);
});

it("lists recorded activity newest first, by day, without the conversation itself", async () => {
  await start();
  expect(titles()).toEqual(["Is the index ready?", "p note", "Error", "p index", "Include common names?", "Autumn edition", "No date"]);
  const days = [...target.querySelectorAll("h2")].map(h => h.textContent);
  expect(days[0]).toMatch(/^Today/);
  expect(days.at(-1)).toBe("Time not recorded");
  expect(body()).not.toMatch(/Just talking|Closed since|Private/);
  // Each read names its limit.
  expect(ipc.mock.calls.find(([cmd]) => cmd === "project_chat")![1]).toMatchObject({ limit: 200 });
  expect(ipc.mock.calls.filter(([cmd]) => cmd === "thread_get").map(([, a]) => a)).toMatchObject([{ id: "p1", limit: 60 }]);
});

it("opens each entry where it was recorded", async () => {
  await start();
  button("Open thread").click();
  expect([app.view, app.focusItem]).toEqual([{ kind: "thread", id: "p1", projectId: "p" }, "e1"]);
  button("Full conversation").click();
  expect([app.view, app.focusItem]).toEqual([{ kind: "project", id: "p", section: "chat" }, "n1"]);
  button("Open in Studio").click();
  expect([app.view, app.focusItem]).toEqual([{ kind: "project", id: "p", section: "visuals" }, null]);
  button("Open in Parking lot").click();
  expect(app.view).toEqual({ kind: "project", id: "p", section: "parking" });
  flushSync(() => button("Review decision").click());
  expect(tabs()[1].getAttribute("aria-selected")).toBe("true");
  expect(document.activeElement).toBe(tabs()[1]);
});

it("switches tabs by click and arrow keys", async () => {
  await start();
  expect(tabs().map(t => t.textContent)).toEqual(["Activity", "Decision inbox2"]);
  flushSync(() => tabs()[1].click());
  expect(target.querySelectorAll("article").length).toBe(2);
  tabs()[1].focus();
  flushSync(() => tabs()[1].dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowLeft", bubbles: true })));
  expect(document.activeElement).toBe(tabs()[0]);
  expect(tabs().map(t => t.tabIndex)).toEqual([0, -1]);
  expect(target.querySelector("article")).toBeNull();
});

it("shows open decisions with their revision and hands them to the existing cards", async () => {
  await start("inbox");
  expect(titles()).toEqual(["Is the index ready?", "Include common names?"]);
  for (const text of ["Visual approval", sha, "T1 Layout p1", "It adds two pages.", "No (recommended)"]) expect(body()).toContain(text);
  expect(body()).not.toMatch(/Private|Closed since/);
  button("Full conversation").click();
  expect(app.view).toEqual({ kind: "thread", id: "p1", projectId: "p" });
  button("Review visuals").click();
  expect(app.view).toEqual({ kind: "project", id: "p", section: "chat" });
  flushSync(() => { projects.openDecisions = []; });
  expect(body()).toContain("No open decisions or waiting threads.");
});

it("lists a waiting worker without a question", async () => {
  projects.openDecisions = [];
  projects.workers = [worker("p1", 1, { status: "waiting_for_you" })];
  await start("inbox");
  expect(titles()).toEqual(["Layout p1"]);
  button("Open request").click();
  expect(app.view).toEqual({ kind: "thread", id: "p1", projectId: "p" });
});

it("keeps decisions readable but unusable until they are confirmed", async () => {
  projects.decisionsStale = true;
  await start("inbox");
  expect(body()).toContain("Waiting to confirm that these are still open.");
  expect(body()).toContain("Is the index ready?");
  expect(button("Review visuals").disabled).toBe(true);
  expect(button("Full conversation").disabled).toBe(false);
  flushSync(() => { projects.decisionsStale = false; });
  expect(button("Review visuals").disabled).toBe(false);
});

it("drops answers that arrive for the project it left", async () => {
  let late!: (value: unknown) => void;
  const visuals = answers.visuals_list;
  answers.visuals_list = args => args.projectId === "p" ? new Promise(done => late = done) : visuals(args);
  await start();
  props.set({ project: { id: "x", name: "Other" } as Project, section: "timeline" });
  await settle();
  late(visuals({ projectId: "p", id: "" }));
  await settle();
  expect(titles()).toContain("x index");
  expect(body()).not.toMatch(/p index|p note|Is the index ready/);
});

it("names what failed, keeps the rest, and offers newer activity without polling", async () => {
  const visuals = answers.visuals_list;
  answers.visuals_list = () => { throw Error("gone"); };
  await start();
  expect(body()).toContain("Couldn't read: visuals.");
  expect(titles()).toContain("p note");
  answers.visuals_list = visuals;
  button("Retry").click();
  await settle();
  expect(titles()).toContain("p index");
  expect(body()).not.toContain("Couldn't read");
  const calls = ipc.mock.calls.length;
  emit("thread-event", { thread_id: "x1", project_id: "x", kind: "item", item: { kind: "review" } });
  emit("thread-event", { thread_id: "p1", project_id: "p", kind: "item", item: { kind: "assistant" } });
  expect(button("Refresh")).toBeUndefined();
  emit("thread-event", { thread_id: "p1", project_id: "p", kind: "item", item: { kind: "review" } });
  expect(button("Refresh")).toBeTruthy();
  expect(ipc.mock.calls.length).toBe(calls);
});

it("keeps its place when the project list reloads", async () => {
  await start();
  const calls = ipc.mock.calls.length;
  props.set({ project: { id: "p", name: "Renamed" } as Project, section: "timeline" });
  await settle();
  expect(ipc.mock.calls.length).toBe(calls);
  expect(titles()).toContain("p note");
});

it("reads the workers once their list arrives after the page was opened", async () => {
  const threads = projects.threads;
  projects.threads = {};
  await start();
  const reads = () => ipc.mock.calls.filter(([cmd]) => cmd === "thread_get").length;
  const before = reads();
  expect(titles()).not.toContain("Error");
  projects.threads = threads;
  await settle();
  expect(titles()).toContain("Error");
  expect(reads()).toBe(before + 1);
  projects.threads = { ...threads };
  await settle();
  expect(reads()).toBe(before + 1);
});
