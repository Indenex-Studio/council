// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { flushSync, mount, unmount } from "svelte";
import FeatureBar from "./FeatureBar.svelte";
import Sidebar from "./Sidebar.svelte";
import { api, type Project, type Thread, type WorkerRow } from "./api.svelte";
import type { Plan, PlanCard } from "./design/plan";
import { designEnabled } from "./design/enabled.svelte";
import { planLink } from "./design/openPlan.svelte";
import { features } from "./features.svelte";
import { projects } from "./projects.svelte";
import { app } from "./state.svelte";

// One time for all: rows are sorted by it, so a millisecond between two of them would swap them.
const now = Date.now();
const row = (number: number, title: string, status: string, over: Partial<Thread> = {}): WorkerRow => ({
  project_name: "P", account_name: "A", running: false,
  thread: { id: "t" + number, number, title, status, project_id: "p", kind: "worker", backend: "claude", cloud: false, profile: "edit_in_worktree",
    updated_at: now, started_at: null, last_activity: null, branch: null, worktree_path: null, cloud_monitor: null, issue: null, pr_url: null, ...over } as Thread });
const card = (number: number, title: string, part: string | null, lane: PlanCard["lane"] = "progress"): PlanCard => ({
  id: "c" + number, number, title, url: "https://github.com/a/b/issues/" + number, kind: "issue", open: true, lane, column: null, reason: "", category: null, tags: [], assignees: [], workers: [], waiting: null, part, updated_at: now });
const part = (id: string, parent: string | null, title: string) => ({ id, parent, kind: "System" as const, title, summary: "", by: "You", updated_at: 1 });
const plan: Plan = { auto: true, problem: null, board: { title: "B", url: "u", repo: "a/b" }, columns: [], lanes: {} as Plan["lanes"],
  cards: [card(1, "Hand line", "fish"), card(2, "Tidy the menus", null), card(3, "Night market", null, "planned")],
  docs: [{ id: "d", title: "Fishing doc", version: 2, author: "", updated_at: 1, cards: [1], behind: null, part: "fish" }],
  parts: [part("land", null, "Living off the land"), part("fish", "land", "Fishing")], log: [], fetched_at: 1 };
const target = document.createElement("main");
const all = (s: string) => [...target.querySelectorAll<HTMLElement>(s)];
const text = (e: Element | null) => (e?.textContent ?? "").replace(/\s+/g, " ").trim();
const button = (label: string) => all("button").find(b => text(b).startsWith(label))!;
const settle = async () => { await new Promise(done => setTimeout(done, 20)); flushSync(); };
let shown: ReturnType<typeof mount>[] = [];
async function show() { shown = [mount(Sidebar, { target }), mount(FeatureBar, { target, props: { id: "t1", projectId: "p" } })]; await settle(); }

beforeEach(async () => {
  document.body.append(target);
  localStorage.clear();
  vi.spyOn(api, "projectGroupChats").mockResolvedValue([]);
  vi.spyOn(api, "workersList").mockResolvedValue([row(1, "Work on hand line", "working", { issue: 1 }), row(2, "Menus", "working", { issue: 2 })]);
  vi.spyOn(api, "designPlan").mockResolvedValue(plan);
  vi.spyOn(api, "projectDelivery").mockResolvedValue({ enabled: true, paused: null, deliverables: [] } as never);
  projects.list = [{ id: "p", name: "Hearthwood", board: "a/1" } as Project];
  designEnabled.on = { p: true };
  await projects.loadWorkers();
  app.view = { kind: "thread", id: "t1", projectId: "p" };
});
afterEach(async () => {
  for (const s of shown) await unmount(s);
  features.show(null);
  target.replaceChildren();
  projects.list = []; projects.workers = []; projects.threads = {}; projects.reviewOf = new Map();
  planLink.to = null;
  designEnabled.on = {};
  app.view = { kind: "ask" };
  localStorage.clear();
  vi.restoreAllMocks();
});

it("shows the part of the design tree that is worked on, and links back to it", async () => {
  await show();
  expect(all(".part").map(text)).toEqual(["Fishing"]);
  expect(text(target.querySelector(".in .thr"))).toContain("Hand line");
  expect(all(".thr").map(b => text(b.querySelector(".t")))).toEqual(["Hand line", "Tidy the menus"]);
  target.querySelector<HTMLElement>("button.part")!.click();
  expect(planLink.to).toEqual({ projectId: "p", part: "fish" });
  expect(app.view).toEqual({ kind: "project", id: "p", section: "design" });
});

it("counts what is planned, and opens the board from it", async () => {
  await show();
  button("1 planned on the board").click();
  expect(planLink.to).toEqual({ projectId: "p" });
});

it("names the part without a link while the Design tab is off, and opens the card on GitHub", async () => {
  designEnabled.on = {};
  const github = vi.spyOn(api, "openGithub").mockResolvedValue(undefined as never);
  await show();
  expect(all("span.part").map(text)).toEqual(["Fishing"]);
  expect(all("button.part")).toEqual([]);
  button("#1 on GitHub").click();
  expect(github).toHaveBeenCalledWith("https://github.com/a/b/issues/1");
  expect(planLink.to).toBeNull();
});

it("says above a conversation which feature it is for, with links to its card, part and docs", async () => {
  await show();
  expect(text(target.querySelector(".path"))).toBe("Living off the land › Fishing");
  button("#1 on the board").click();
  expect(planLink.to).toEqual({ projectId: "p", card: "c1" });
  button("Design docs 1").click(); flushSync();
  button("Fishing doc").click();
  expect(planLink.to).toEqual({ projectId: "p", doc: "d" });
});

it("still lists the work when the board can't be read", async () => {
  vi.spyOn(api, "designPlan").mockRejectedValue("offline");
  await show();
  expect(all(".thr .num").map(text)).toEqual(["T1", "T2"]);
});
