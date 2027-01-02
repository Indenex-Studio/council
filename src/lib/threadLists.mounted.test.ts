// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { flushSync, mount, unmount } from "svelte";
import Sidebar from "./Sidebar.svelte";
import WorkersPane from "./WorkersPane.svelte";
import { api, type Project, type Thread, type WorkerRow } from "./api.svelte";
import { workerStatus, projects } from "./projects.svelte";
import { isSavedHistory } from "./codexHistory";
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

it("shows only what runs, and folds the rest away, each with its number", async () => {
  shown = mount(WorkersPane, { target });
  flushSync();
  expect(cards()).toEqual(["T323"]);
  press("▸ Finished");
  expect(cards()).toEqual(["T323", "T400", "T413"]);
  press("▸ Not running");
  expect(cards()).toEqual(["T323", "T376", "T450", "T452", "T451", "T400", "T413"]);
  await unmount(shown);
  shown = mount(WorkersPane, { target });
  flushSync();
  expect(cards(), "the choice is kept").toEqual(["T323", "T376", "T450", "T452", "T451"]);
});

it("keeps a web worker that gave no sign for long, and one that finished, out of what runs now", async () => {
  const web = (n: number, state: string, text: string | null) => row(n, "W" + n, "cloud_pending", { cloud: true, session_id: "s" + n,
    web_session: { state, sign_at: 1, check_in_at: 1, check_in: text, pushed_at: null } as Thread["web_session"] });
  vi.spyOn(api, "workersList").mockResolvedValue([web(1, "working", "reading the service"), web(2, "quiet", "long ago"), web(3, "finished", "all done"), web(4, "stopped", "half way")]);
  await projects.loadWorkers();
  shown = mount(WorkersPane, { target });
  flushSync();
  expect(cards()).toEqual(["T1"]);
  expect(text(target.querySelector(".wrow"))).toMatch(/Running · Checked in at .* “reading the service”/);
  press("▸ Gone quiet");
  expect(cards()).toEqual(["T1", "T2"]);
  expect(text(all(".wrow")[1])).toMatch(/Gone quiet · No sign since/);
  press("▸ Not running");
  expect(cards()).toEqual(["T1", "T2", "T4", "T3"]);
});

it("says what each row is, and which worker a reviewer looks at", () => {
  localStorage.setItem("council.notRunning", "open");
  shown = mount(WorkersPane, { target });
  flushSync();
  expect(all(".wrow .tag").map(text)).toEqual(["Reviewer of T376", "Reviewer"]);
  flushSync(() => target.querySelector<HTMLButtonElement>('[aria-label="Worker details"]')!.click());
  expect(all(".wrow .tag").map(text)).toEqual(["Worker", "Worker", "Reviewer of T376", "Worker", "Reviewer"]);
});

it("shows the open thread even when it is finished", () => {
  app.view = { kind: "thread", id: "t413", projectId: "p" };
  shown = mount(WorkersPane, { target });
  flushSync();
  expect(text(target.querySelector(".wrow.on .num"))).toBe("T413");
});

const names = () => all(".thr").map((b) => [text(b.querySelector(".num")), text(b.querySelector(".t"))].filter(Boolean).join(" "));
const heads = () => all(".grp").map(text);

it("lists work without a board as one row for a worker and its reviews", () => {
  shown = mount(Sidebar, { target });
  flushSync();
  expect(heads().slice(0, 3)).toEqual(["▾Needs you1", "▾In progress1", "▸Older3"]);
  expect(names()).toEqual(["T376 Prepaid land", "T323 CI migration · cloud check runner"]);
  expect(all(".thr")[0].title).toBe("T376 Prepaid land: Waiting for you");
  press("▸Older");
  expect(names().slice(2)).toEqual(["T400 Caves", "T452 Research cave lighting", "T451 Caves"]);
  expect(all(".thr .status").map(text)).toContain("Review · Idle");
});

it("marks the row of the open worker, also when a reviewer is open", () => {
  app.view = { kind: "thread", id: "t450", projectId: "p" };
  shown = mount(Sidebar, { target });
  flushSync();
  expect(all('.thr[aria-current="page"]').map(b => text(b.querySelector(".num")))).toEqual(["T376"]);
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
