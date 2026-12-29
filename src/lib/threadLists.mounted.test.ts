// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { flushSync, mount, unmount } from "svelte";
import Sidebar from "./Sidebar.svelte";
import WorkersPane from "./WorkersPane.svelte";
import { api, type Project, type Thread, type WorkerRow } from "./api.svelte";
import { workerStatus, projects } from "./projects.svelte";
import { isSavedHistory } from "./codexHistory";
import { titleIn } from "./threadGroups";
import { app } from "./state.svelte";

const row = (number: number, title: string, status: string, over: Partial<Thread> = {}, more: Partial<WorkerRow> = {}): WorkerRow => ({
  project_name: "P", account_name: "A", running: false, ...more,
  thread: { id: "t" + number, number, title, status, project_id: "p", kind: "worker", backend: "claude", cloud: false, profile: "edit_in_worktree",
    updated_at: number, started_at: null, last_activity: null, branch: null, worktree_path: null, cloud_monitor: null, ...over } as Thread,
});
const codexReview = { backend: "codex", cloud: true, profile: "read_only", session_id: "task" } as Partial<Thread>;
const rows = [
  row(323, "CI migration · cloud check runner", "cloud_pending", { cloud: true }),
  row(376, "Prepaid land", "waiting_for_you"),
  row(400, "Caves", "done", { updated_at: 9999 }),
  row(413, "Review: Land claims", "failed", { ...codexReview, updated_at: 9998 }, { review_of: "t376" }),
  row(450, "Second look at the land fix", "queued", codexReview, { review_of: "t376" }),
  row(451, "Review: Caves", "idle", { profile: "read_only" }),
  row(452, "Research cave lighting", "idle", { profile: "read_only" }),
];
const target = document.createElement("main");
const all = (s: string) => [...target.querySelectorAll<HTMLElement>(s)];
const text = (e: Element | null) => (e?.textContent ?? "").replace(/\s+/g, " ").trim();
const cards = () => all(".wrow").map((c) => text(c.querySelector(".num")));
const press = (label: string) => { all("button").find((b) => text(b).startsWith(label))!.click(); flushSync(); };
let shown: ReturnType<typeof mount>;

beforeEach(async () => {
  document.body.append(target);
  localStorage.clear();
  vi.spyOn(api, "projectGroupChats").mockResolvedValue([]);
  vi.spyOn(api, "workersList").mockImplementation(async () => rows);
  projects.list = [{ id: "p", name: "Hearthwood" } as Project];
  await projects.loadWorkers();
  app.view = { kind: "project", id: "p", section: "board" };
});
afterEach(async () => {
  await unmount(shown);
  target.replaceChildren();
  projects.list = [];
  projects.workers = [];
  projects.threads = {};
  projects.reviewOf = new Map();
  app.view = { kind: "ask" };
  localStorage.clear();
  vi.restoreAllMocks();
});

it("puts what needs you first and finished work away, each with its number", () => {
  shown = mount(WorkersPane, { target });
  flushSync();
  expect(cards()).toEqual(["T376", "T323", "T450", "T452", "T451"]);
  press("▸ Finished");
  expect(cards().slice(5)).toEqual(["T400", "T413"]);
});

it("tags workers and reviewers, and filters by them", async () => {
  shown = mount(WorkersPane, { target });
  flushSync();
  expect(all(".wrow .tag").map(text)).toEqual(["Reviewer of T376", "Reviewer"]);
  const details = target.querySelector<HTMLButtonElement>('[aria-label="Worker details"]')!;
  flushSync(() => details.click());
  expect(all(".wrow .tag").map(text)).toEqual(["Worker", "Worker", "Reviewer of T376", "Worker", "Reviewer"]);
  press("Reviewers");
  expect(cards()).toEqual(["T450", "T451"]);
  press("Workers");
  expect(cards()).toEqual(["T376", "T323", "T452"]);
  await unmount(shown);
  shown = mount(WorkersPane, { target });
  flushSync();
  expect(cards(), "the choice is kept").toEqual(["T376", "T323", "T452"]);
});

it("shows the open thread even when it is finished", () => {
  app.view = { kind: "thread", id: "t413", projectId: "p" };
  shown = mount(WorkersPane, { target });
  flushSync();
  expect(text(target.querySelector(".wrow.on .num"))).toBe("T413");
});

it("numbers the sidebar's threads and keeps lost reviews out of the active ones", () => {
  shown = mount(Sidebar, { target });
  flushSync();
  const names = () => all(".thr").map((b) => text(b.querySelector(".num")) + " " + text(b.querySelector(".t")));
  expect(names()).toEqual(["T376 Prepaid land", "T323 CI migration · cloud check runner", "T450 Second look at the land fix"]);
  expect(text(all(".thr")[2].querySelector(".status"))).toBe("Review · Queued");
  // Only what needs a look is written out. The dot and the tooltip tell the rest.
  expect(all(".thr").map(b => !b.querySelector(".status.quiet"))).toEqual([true, false, false]);
  expect(all(".thr")[2].title).toContain("T450 Second look at the land fix: Queued");
  press("▸Reviews");
  expect(names()).toContain("T413 Land claims");
});

it("calls a queued review queued, not saved history", () => {
  expect(workerStatus(rows[4].thread).label).toBe("Queued");
  expect(workerStatus(rows[3].thread).label).toBe("Saved history");
});

it("counts a cloud review as over only when nothing can still come from it", () => {
  const over = (status: string, monitor: object | null, session_id: string | null = "task") =>
    isSavedHistory(row(1, "Review", status, { ...codexReview, session_id, cloud_monitor: monitor as Thread["cloud_monitor"] }).thread);
  expect(over("working", null), "launching").toBe(false);
  for (const state of ["connecting", "busy"]) expect(over("working", { state, passive: false, disconnected: true }), state).toBe(false);
  for (const state of ["live", "stale"]) expect(over("working", { state, passive: false, disconnected: false }), state).toBe(false);
  expect(over("working", { state: "stale", passive: false, disconnected: true })).toBe(true);
  expect(over("working", { state: "stale", passive: true, disconnected: true })).toBe(true);
  for (const status of ["idle", "stopped", "failed"]) expect(over(status, null), status).toBe(true);
  expect(over("failed", null, null), "never launched").toBe(false);
});

it("drops the group's name from a title without leaving its separator", () => {
  expect(titleIn("CI migration · cloud check", "CI")).toBe("migration · cloud check");
  expect(titleIn("Combat · parry", "Combat")).toBe("parry");
  expect(titleIn("Circuit", "Ci")).toBe("Circuit");
  expect(titleIn("Combat", "Combat")).toBe("Combat");
});
