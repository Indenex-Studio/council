// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { flushSync, mount, unmount } from "svelte";
import { fromStore, writable } from "svelte/store";
import { invoke } from "@tauri-apps/api/core";
import { app } from "../lib/state.svelte";
import type { Project } from "../lib/api.svelte";
import type { SharedReview } from "./reviewEvidence";
import ReviewDashboard from "./ReviewDashboard.svelte";

const listeners = vi.hoisted(() => {
  Object.defineProperty(window, "__TAURI_INTERNALS__", { value: {}, configurable: true });
  return new Map<string, (event: { payload: unknown }) => void>();
});
vi.mock("@tauri-apps/api/core", async original => ({
  ...await original<typeof import("@tauri-apps/api/core")>(), invoke: vi.fn(),
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: async (name: string, cb: (event: { payload: unknown }) => void) => {
    listeners.set(name, cb);
    return () => listeners.delete(name);
  },
}));

const ipc = vi.mocked(invoke);
const target = document.createElement("main");
const project = writable({ id: "p", name: "Print" } as Project);
const current = fromStore(project);
const head = "a".repeat(40);
const old = "b".repeat(40);
const worker = (id: string) => ({ id, project_id: id[0], number: 1, title: "Worker " + id, kind: "worker", branch: "print" });
const review = (commit: string, passed: boolean, at = 2) => ({
  id: "r" + at, kind: "review", thread_id: "p1", label: "Reviewer", created_at: at,
  data: { branch: "print", commit, expected_sha: commit, passed, by_thread: "p2", invalidated: false },
  text: passed ? "Earlier pass" : "R12 [broken_feature] Text overlaps", status: passed ? "passed" : "failed",
});
const request = { id: "d", thread_id: "p1", project_id: "p", signoff_for: "p1", signoff_sha: head,
  images: ["image"], question: "Review the index?", answer: null, concept_only: false, ts: 3 };
const body = () => target.textContent!;
const button = (prefix: string) => [...target.querySelectorAll("button")].find(b => b.textContent.trim().startsWith(prefix))!;
const settle = async () => { await new Promise(done => setTimeout(done, 0)); flushSync(); };
let mounted: ReturnType<typeof mount>;
let items: unknown[], decisions: unknown[], threads: (projectId: string) => unknown[], task: object, others: object[];
let page: (id: string) => Promise<unknown>;
let open: () => Promise<unknown>;
const start = async (reviewFor?: (id: string) => SharedReview | null) => {
  mounted = mount(ReviewDashboard, { target, props: { reviewFor, get project() { return current.current; } } });
  await settle();
};
beforeEach(() => {
  document.body.append(target);
  project.set({ id: "p", name: "Print" } as Project);
  app.view = { kind: "ask" };
  decisions = [request];
  items = [review(old, true, 1), review(head, false)];
  threads = id => [worker(id + "1"), worker(id + "2"), worker("x3")];
  task = {};
  others = [];
  page = async id => ({ thread: worker(id), items });
  open = async () => decisions;
  ipc.mockReset().mockImplementation(async (cmd, args) => {
    const { projectId, id } = (args ?? {}) as { projectId: string; id: string };
    switch (cmd) {
      case "threads_list": return threads(projectId);
      case "decisions_open": return open();
      case "orchestration_holds": return { holds: [{ hold: { id: "p1", project: "p", phase: "uncertain", attempt: 3 }, next_action: "Check dispatch" }], next: null };
      case "orchestration_dashboard": return { project_id: projectId, tasks: [{ id: projectId + "1", blocked_by: [projectId + "2"], untracked: "Manual hold", ...task }, ...others] };
      case "thread_get": return { revision: "snapshot", unchanged: !!(args as { known?: string }).known, ...await page(id) as object };
      case "visual_get": return { id, project_id: "x", mime: "image/png", caption: "Private" };
      default: throw Error(cmd);
    }
  });
});
afterEach(async () => {
  await unmount(mounted);
  target.remove();
  expect(listeners.size).toBe(0);
  expect(ipc.mock.calls.every(([cmd]) => ["orchestration_holds", "threads_list", "decisions_open", "orchestration_dashboard", "thread_get", "visual_get"].includes(cmd))).toBe(true);
});

it("separates worker claims, numbered findings, holds, previous passes and visual decisions", async () => {
  items.push({ id: "proof", kind: "assistant", thread_id: "p1", created_at: 1,
    text: "**Council proof: PASS**\n\nCommit `" + head + "`, tree `" + old + "`, on top of main.\n\n| Check | Result | Time |\n|---|---|---|\n| UI | pass: 42 tests | 1 s |" });
  decisions.push({ ...request, project_id: "x", question: "Private" });
  await start();
  for (const text of ["Reported PASS", "42 tests", "R12", "Failed", "Waiting for you", "Manual hold", "Check dispatch", "Excluded", "Live head unconfirmed"]) expect(body()).toContain(text);
  expect(body()).not.toMatch(/Private|Recorded pass|Worker x3/);
  expect(target.querySelector("img")).toBeNull();
  expect(button("Approve")).toBeUndefined();
  button("Open reviewer").focus();
  expect(document.activeElement).toBe(button("Open reviewer"));
  button("Open reviewer").click();
  expect(app.view).toEqual({ kind: "thread", projectId: "p", id: "p2" });
});

it("excludes invalidated, missing and short revisions without reviving a pass", async () => {
  const revoked = review(head, true, 4);
  revoked.data.invalidated = true;
  items = [review(head, true), revoked, review(head.slice(0, 8), true, 5), review("", true, 6)];
  decisions = [];
  await start();
  expect(body()).not.toContain("Recorded pass");
  expect(body()).toContain("invalidated");
  expect(button("View decision")).toBeUndefined();
});

it("replaces the selected revision and removes old decisions on refresh", async () => {
  await start();
  items = [review(old, false, 7)];
  button("Refresh").click();
  await settle();
  expect(target.querySelector("code")?.textContent).toBe(old);
  expect(body()).toContain("Separate visual request");
  expect(button("View decision")).toBeUndefined();
});

it("ignores a late worker page after the project changes", async () => {
  let release!: (value: unknown) => void;
  page = async id => id === "p1" ? new Promise(done => release = done) : { thread: worker(id), items: [] };
  await start();
  project.set({ id: "q", name: "New" } as Project);
  await settle();
  release({ thread: worker("p1"), items });
  await settle();
  expect(body()).toContain("Worker q1");
  expect(body()).not.toMatch(/R12|Review the index|Worker p1/);
});

it("rejects a mismatched worker response and recovers on refresh", async () => {
  page = async () => ({ thread: worker("x1"), items });
  await start();
  expect(target.querySelector('[role="alert"]')?.textContent).toContain("unconfirmed");
  expect(body()).not.toContain("R12");
  page = async id => ({ thread: worker(id), items });
  button("Refresh").click();
  await settle();
  expect(body()).toContain("R12");
});

it("checks once on double activation and ignores a decision superseded during the read", async () => {
  await start();
  let release!: (value: unknown) => void;
  open = vi.fn(() => new Promise<unknown>(done => release = done));
  const link = button("View decision");
  link.click();
  link.click();
  expect(open).toHaveBeenCalledTimes(1);
  listeners.get("decision")!({ payload: { decision: request } });
  release([request]);
  await settle();
  expect(app.view.kind).toBe("ask");
  expect(link.disabled).toBe(true);
});

it("requires the exact request before handing off to project chat", async () => {
  await start();
  decisions = [{ ...request, signoff_sha: old }];
  button("View decision").click();
  await settle();
  expect(app.view.kind).toBe("ask");
  decisions = [request];
  button("Refresh").click();
  await settle();
  button("View decision").click();
  await settle();
  expect(app.view).toEqual({ kind: "project", id: "p", section: "chat" });
});

it("respects a conflicting T615 selector and a hold without exposing an answer action", async () => {
  items = [review(head, true)];
  await start(id => ({
    worker: { id, projectId: "p", generation: null, hold: { state: "held", phase: "uncertain", nextAction: null } },
    evidence: { workerId: id, binding: "stale", askedSince: false, latest: { revision: old, outcome: "stale" } },
  }));
  expect(body()).toContain("Blocked");
  expect(body()).not.toContain("Recorded pass");
  expect(button("View decision").disabled).toBe(true);
});

it("blocks navigation if the thread snapshot changed without an event", async () => {
  await start();
  page = async id => ({ thread: worker(id), items, revision: "next", unchanged: false });
  button("View decision").click();
  await settle();
  expect(app.view.kind).toBe("ask");
  expect(button("View decision").disabled).toBe(true);
});

it("keeps concept approval separate from a revision and excludes foreign items", async () => {
  decisions = [{ ...request, concept_only: true, signoff_sha: null }];
  items = [{ ...review(head, true), thread_id: "x1" }];
  await start();
  expect(body()).toContain("Concept only");
  expect(body()).not.toMatch(/Earlier pass|Recorded pass|Pending/);
  expect(button("View decision")).toBeUndefined();
});

// Independent review: each reviewer's latest verdict at the shown commit counts.
const third = (id: string) => [worker(id + "1"), worker(id + "2"), worker(id + "3")];
const verdict = (by: unknown, passed: boolean, at: number, text: string, commit = head) => {
  const row = review(commit, passed, at);
  return { ...row, text, data: { ...row.data, by_thread: by } };
};
const message = (at: number) => ({ id: "m" + at, kind: "user", thread_id: "p1", label: "Coordinator", created_at: at, data: null, text: "Please correct R12", status: null });
const report = (commit: string, at: number) => ({ id: "proof" + at, kind: "assistant", thread_id: "p1", created_at: at,
  text: "**Council proof: PASS**\n\nCommit `" + commit + "`, tree `" + old + "`, on top of main.\n" });
const check = (name: string) => [...target.querySelectorAll(".checks > div")].find(d => d.textContent!.trim().startsWith(name))!.querySelector("strong")!.textContent;
const section = (title: string) => [...target.querySelectorAll("h2")].find(h => h.textContent === title)?.nextElementSibling?.textContent ?? "";
const calls = (cmd: string) => ipc.mock.calls.filter(c => c[0] === cmd);

it.each([
  ["before", [verdict("p2", false, 1, "R1 Overlap"), verdict("p3", true, 2, "Looks right")]],
  ["after", [verdict("p3", true, 1, "Looks right"), verdict("p2", false, 2, "R1 Overlap")]],
])("keeps a standing failure and its findings when it was recorded %s another reviewer's pass", async (_, rows) => {
  threads = third;
  items = rows;
  await start();
  expect(check("Independent review")).toBe("Failed");
  expect(section("Blocking findings")).toContain("R1 Overlap");
  expect(section("Blocking findings")).not.toContain("Looks right");
  expect(section("Review notes")).toContain("Looks right");
  expect(body()).not.toMatch(/Recorded pass|Excluded/);
  button("Open reviewer").click();
  expect(app.view).toEqual({ kind: "thread", projectId: "p", id: "p2" });
});

it("shows every reviewer's standing failure", async () => {
  threads = third;
  items = [verdict("p2", false, 1, "R1 Overlap"), verdict("p3", false, 2, "R2 Contrast")];
  await start();
  expect(section("Blocking findings")).toMatch(/R2 Contrast[^]*R1 Overlap/);
});

it("lets only a reviewer's own later verdict at the same commit replace its failure", async () => {
  threads = third;
  items = [verdict("p2", false, 1, "R1 Overlap"), verdict("p3", true, 2, "Looks right"), verdict("p2", true, 3, "R1 is fixed")];
  await start();
  expect(check("Independent review")).toBe("Recorded pass");
  expect(section("Blocking findings")).toBe("");
  expect(section("Review notes")).toMatch(/R1 is fixed[^]*Looks right/);
  expect(section("Review notes")).not.toContain("R1 Overlap");
  items = [verdict("p2", false, 1, "R1 Overlap"), verdict("p2", true, 2, "Other commit", old), verdict("p3", true, 3, "Looks right")];
  button("Refresh").click();
  await settle();
  expect(check("Independent review")).toBe("Failed");
});

it("does not count another commit's failure against the shown commit", async () => {
  threads = third;
  items = [verdict("p2", false, 1, "R1 Overlap", old), verdict("p3", true, 2, "Looks right")];
  await start();
  expect(check("Independent review")).toBe("Recorded pass");
  expect(section("Blocking findings")).toBe("");
});

it.each([undefined, null, "", 7, "p1", "gone", "x3"])("leaves a pass by reviewer %j unconfirmed", async by => {
  items = [verdict(by, true, 2, "Looks right")];
  await start();
  expect(check("Independent review")).toBe("Unconfirmed");
  expect(section("Review notes")).toBe("");
  expect(target.querySelector("details")?.textContent).toMatch(/Unconfirmed or invalidated[^]*Looks right/);
});

it("does not let an unknown reviewer replace a known verdict", async () => {
  items = [verdict("p2", false, 1, "R1 Overlap"), verdict(undefined, true, 2, "Looks right")];
  await start();
  expect(check("Independent review")).toBe("Failed");
  items = [verdict("p2", true, 1, "Looks right"), verdict(undefined, false, 2, "R1 Overlap")];
  button("Refresh").click();
  await settle();
  expect(check("Independent review")).toBe("Unconfirmed");
  expect(body()).toContain("R1 Overlap");
  items = [verdict("p2", true, 1, "Looks right"), verdict(undefined, true, 2, "Fine")];
  button("Refresh").click();
  await settle();
  expect(check("Independent review")).toBe("Recorded pass");
});

it("keeps a failure whose reviewer thread is gone", async () => {
  items = [verdict("gone", false, 1, "R1 Overlap"), verdict("p2", true, 2, "Looks right")];
  await start();
  expect(check("Independent review")).toBe("Failed");
  expect(section("Blocking findings")).toContain("R1 Overlap");
});

it("does not pass over an invalidated or unloaded failure", async () => {
  threads = third;
  const revoked = verdict("p2", false, 1, "R1 Overlap");
  revoked.status = "stale";
  revoked.data.invalidated = true;
  items = [revoked, verdict("p3", true, 2, "Looks right")];
  await start();
  expect(check("Independent review")).toBe("Unconfirmed");
  // The page starts after the failure. Loading it settles the question.
  const all = [verdict("p2", false, 1, "R1 Overlap"), verdict("p3", true, 2, "Looks right")];
  task = { reviews_failed: 1 };
  page = async id => {
    const limit = (calls("thread_get").at(-1)![1] as { limit: number }).limit;
    return { thread: worker(id), items: limit > 100 ? all : all.slice(1), has_older: limit <= 100 };
  };
  button("Refresh").click();
  await settle();
  expect(check("Independent review")).toBe("Unconfirmed");
  button("Load earlier").click();
  await settle();
  expect(check("Independent review")).toBe("Failed");
  expect(section("Blocking findings")).toContain("R1 Overlap");
});

// Council records the account with each verdict, and that account is the reviewer (`critical_verdicts`).
const by = (thread: string, account: string, passed: boolean, at: number, text: string) => {
  const row = verdict(thread, passed, at, text);
  return { ...row, data: { ...row.data, by_account: account } };
};

it("keeps a failure when its reviewer's thread switches accounts and passes", async () => {
  items = [by("p2", "a", false, 1, "R1 Overlap"), by("p2", "b", true, 2, "Looks right")];
  await start();
  expect(check("Independent review")).toBe("Failed");
  expect(section("Blocking findings")).toContain("R1 Overlap");
  expect(section("Review notes")).toContain("Looks right");
  // Only the account that failed it can replace that verdict.
  items.push(by("p2", "a", true, 3, "R1 is fixed"));
  button("Refresh").click();
  await settle();
  expect(check("Independent review")).toBe("Recorded pass");
  expect(section("Blocking findings")).toBe("");
});

it("replaces a failure when the same account reviews again from another thread", async () => {
  threads = third;
  items = [by("p2", "a", false, 1, "R1 Overlap"), by("p3", "a", true, 2, "R1 is fixed")];
  await start();
  expect(check("Independent review")).toBe("Recorded pass");
  expect(section("Blocking findings")).toBe("");
  expect(section("Review notes")).toContain("R1 is fixed");
  expect(target.querySelector("details")?.textContent).toMatch(/Excluded[^]*R1 Overlap/);
  items = [by("p2", "a", true, 1, "Looks right"), by("p3", "a", false, 2, "R2 Contrast")];
  button("Refresh").click();
  await settle();
  expect(check("Independent review")).toBe("Failed");
  expect(section("Review notes")).toBe("");
});

it("does not revive a thread's earlier pass after it switched accounts", async () => {
  const revoked = by("p2", "b", true, 2, "Second look");
  revoked.status = "stale";
  revoked.data.invalidated = true;
  items = [by("p2", "a", true, 1, "Looks right"), revoked];
  await start();
  expect(check("Independent review")).toBe("Unconfirmed");
});

// A failure stands until its reviewer, still eligible, gives a valid verdict on the same commit.
type Verdict = ReturnType<typeof by>;
const change = (row: Verdict, data: object, status = row.status) => ({ ...row, status, data: { ...row.data, ...data } });
it.each<[string, () => unknown]>([
  ["was invalidated", () => change(by("p2", "a", true, 2, "Replacement"), { invalidated: true }, "stale")],
  ["is about another branch", () => change(by("p2", "a", true, 2, "Replacement"), { branch: "other" })],
  ["expected another commit", () => change(by("p2", "a", true, 2, "Replacement"), { expected_sha: old })],
  ["is about another commit", () => change(by("p2", "a", true, 2, "Replacement"), { commit: old, expected_sha: old })],
  ["contradicts itself", () => change(by("p2", "a", true, 2, "Replacement"), {}, "failed")],
  ["has no verdict", () => change(by("p2", "a", true, 2, "Replacement"), { passed: null })],
  ["is by a thread that is gone", () => by("gone", "a", true, 2, "Replacement")],
  ["is by the worker itself", () => by("p1", "a", true, 2, "Replacement")],
  ["is by the coordinator", () => by("p4", "a", true, 2, "Replacement")],
  ["is by a worker that can edit", () => by("p5", "a", true, 2, "Replacement")],
  ["is by a reviewer of another worker", () => by("p6", "a", true, 2, "Replacement")],
])("keeps a standing failure and its findings when its replacement %s", async (_, replacement) => {
  threads = id => [...third(id), { ...worker(id + "4"), kind: "coordinator" }, { ...worker(id + "5"), profile: "edit_in_worktree" }, worker(id + "6")];
  others = [{ id: "p6", blocked_by: [], review_of: "p3" }, { id: "p2", blocked_by: [], review_of: "p1" }];
  items = [by("p2", "a", false, 1, "R1 Overlap"), replacement(), by("p3", "b", true, 3, "Looks right")];
  await start();
  expect(check("Independent review")).toBe("Failed");
  expect(section("Blocking findings")).toContain("R1 Overlap");
  expect(section("Review notes")).not.toContain("Replacement");
  expect([...target.querySelectorAll("details")].map(d => d.textContent).join()).toContain("Replacement");
  items = [...items.slice(0, 2), by("p2", "a", true, 3, "R1 is fixed")];
  button("Refresh").click();
  await settle();
  expect(check("Independent review")).toBe("Recorded pass");
  expect(section("Blocking findings")).toBe("");
});

it("replaces findings by the same reviewer's newer failure", async () => {
  items = [by("p2", "a", false, 1, "R1 Overlap"), by("p2", "a", false, 2, "R2 Contrast")];
  await start();
  expect(section("Blocking findings")).toContain("R2 Contrast");
  expect(section("Blocking findings")).not.toContain("R1 Overlap");
});

// Council never closes a request that a newer one replaced, so older ones stay open.
const newer = { ...request, id: "d2", question: "Review the new index?", ts: 5 };
it.each([
  ["the same commit", request, [request, newer]],
  ["the same commit, listed last", request, [newer, request]],
  ["another commit", { ...request, signoff_sha: old }, [{ ...request, signoff_sha: old }, newer]],
  ["a concept", { ...request, signoff_sha: null, concept_only: true }, [{ ...request, signoff_sha: null, concept_only: true }, newer]],
])("opens the newest request while an older one for %s is still open", async (_, older, rows) => {
  decisions = rows;
  await start();
  expect(section("Visual decision")).toContain("Review the new index?");
  expect(section("Visual decision")).not.toContain("Review the index?");
  expect(section("Other and outdated evidence")).toContain(older.concept_only ? "Concept only" : "Separate visual request");
  expect(ipc.mock.calls.filter(c => c[0] === "visual_get")).toHaveLength(1);
  expect(button("View decision").disabled).toBe(false);
  // The older one closing meanwhile changes nothing.
  decisions = [newer];
  button("View decision").click();
  await settle();
  expect(app.view).toEqual({ kind: "project", id: "p", section: "chat" });
});

it.each([
  ["two requests are equally new", [request, { ...newer, ts: request.ts }]],
  ["a request's time is impossible", [newer, { ...request, ts: Date.now() + 1e9 }]],
  ["a request has no time", [newer, { ...request, ts: 0 }]],
  ["the newest is a concept", [request, { ...newer, signoff_sha: null, concept_only: true }]],
  ["the newest has no visuals", [request, { ...newer, images: [] }]],
  ["the newest has no commit", [request, { ...newer, signoff_sha: null }]],
])("offers no decision when %s", async (_, rows) => {
  decisions = rows;
  await start();
  expect(button("View decision")).toBeUndefined();
  expect(check("Visual sign-off")).toBe("Waiting for you");
  expect(section("Visual decision")).toContain("Check the latest request and visuals in project chat.");
});

it("offers no older request once a later answer was recorded", async () => {
  const answer = (at: number) => ({ id: "s", kind: "signoff", thread_id: "p1", label: "You", created_at: at, status: "changes", text: "You requested changes.",
    data: { branch: "print", commit: head, approved: false, decision: "d9", images: ["image"] } });
  items.push(answer(4));
  await start();
  expect(button("View decision")).toBeUndefined();
  decisions = [request, newer];
  button("Refresh").click();
  await settle();
  expect(button("View decision").disabled).toBe(false);
});

it.each([
  ["a newer request came in", [request, newer, { ...newer, id: "d3", ts: 6 }]],
  ["a newer concept request came in", [request, newer, { ...newer, id: "d3", ts: 6, signoff_sha: null, concept_only: true }]],
  ["another request is as new", [request, newer, { ...newer, id: "d3" }]],
  ["it was answered and only the older one is open", [request]],
  ["its time changed", [request, { ...newer, ts: 6 }]],
  ["its commit changed", [request, { ...newer, signoff_sha: old }]],
  ["its visuals changed", [request, { ...newer, images: ["other"] }]],
])("does not open the newest request when %s", async (_, rows) => {
  decisions = [request, newer];
  await start();
  decisions = rows;
  button("View decision").click();
  await settle();
  expect(app.view.kind).toBe("ask");
  expect(button("View decision").disabled).toBe(true);
  expect(target.querySelector('[role="alert"]')?.textContent).toContain("Refresh");
});

it.each([
  ["a refresh", () => button("Refresh").click()],
  ["another worker was selected", () => {
    const select = target.querySelector("select")!;
    select.value = "p2";
    select.dispatchEvent(new Event("change", { bubbles: true }));
  }],
  ["the project changed", () => project.set({ id: "q", name: "New" } as Project)],
])("ignores a reply that arrives after %s", async (_, act) => {
  decisions = [request, newer];
  await start();
  let release!: (value: unknown) => void;
  open = () => new Promise(done => release = done);
  button("View decision").click();
  open = async () => decisions;
  act();
  await settle();
  release(decisions);
  await settle();
  expect(app.view.kind).toBe("ask");
});

// The first page has 100 messages. "Load earlier evidence" brings in the rows before them.
const paged = (earlier: unknown[], recent: unknown[]) => {
  page = async id => {
    const all = (calls("thread_get").at(-1)![1] as { limit: number }).limit > 100;
    return { thread: worker(id), items: all ? [...earlier, ...recent] : recent, has_older: !all };
  };
};

it.each([[true, null], [false, null], [false, head.slice(0, 8)]])("stays unconfirmed when an older review without a full commit is loaded (passed: %s, commit: %j)", async (passed, commit) => {
  paged([verdict("p2", passed, 1, "No commit", commit as string)], [message(2), report(head, 3)]);
  task = { latest_review: { passed, commit, summary: "", by_thread: "p2", at: 1 }, reviews_failed: passed ? 0 : 1 };
  await start();
  const unconfirmed = () => {
    expect(check("Author proof")).toBe("Unconfirmed");
    expect(check("Independent review")).toBe("Unconfirmed");
    expect(button("View decision").disabled).toBe(true);
  };
  unconfirmed();
  button("Load earlier").click();
  await settle();
  expect(body()).toContain("No commit");
  expect(button("Load earlier")).toBeUndefined();
  unconfirmed();
  button("View decision").click();
  await settle();
  expect(app.view.kind).toBe("ask");
});

it("does not confirm a pass by loading another reviewer's failure without a commit", async () => {
  threads = third;
  const failure = verdict("p2", false, 1, "R1 Overlap", null as unknown as string);
  paged([failure], [verdict("p3", true, 2, "Looks right")]);
  task = { reviews_failed: 1 };
  await start();
  expect(check("Independent review")).toBe("Unconfirmed");
  button("Load earlier").click();
  await settle();
  expect(body()).toContain("R1 Overlap");
  expect(check("Independent review")).toBe("Unconfirmed");
  paged([], [failure, verdict("p3", true, 2, "Looks right"), verdict("p2", true, 3, "R1 is fixed")]);
  button("Refresh").click();
  await settle();
  expect(check("Independent review")).toBe("Recorded pass");
});

// The ordinary correction: a failed review, a message, then a new commit with its own evidence.
const corrected = () => [verdict("p2", false, 1, "R12 Overlap", old), message(2), report(head, 3)];
const usable = () => {
  expect(target.querySelector("code")?.textContent).toBe(head);
  expect(check("Author proof")).toBe("Reported PASS");
  expect(check("Visual sign-off")).toBe("Waiting for you");
  expect(button("View decision").disabled).toBe(false);
};

it("keeps the new commit's proof and sign-off usable after a correction", async () => {
  items = corrected();
  await start();
  usable();
  expect(check("Independent review")).toBe("Unconfirmed");
  expect(section("Blocking findings")).toBe("");
  button("View decision").click();
  await settle();
  expect(app.view).toEqual({ kind: "project", id: "p", section: "chat" });
});

it("ignores an earlier commit's invalidated or unloaded review and its shared evidence", async () => {
  const [failed, ...rest] = corrected();
  items = [{ ...failed, status: "stale", data: { ...(failed as ReturnType<typeof review>).data, invalidated: true } }, ...rest];
  await start(id => ({
    worker: { id, projectId: "p", generation: null, hold: { state: "none" } },
    evidence: { workerId: id, binding: "stale", askedSince: true, latest: { revision: old, outcome: "stale" } },
  }));
  usable();
  items = rest;
  task = { latest_review: { passed: false, commit: old, summary: "", by_thread: "p2", at: 1 } };
  button("Refresh").click();
  await settle();
  usable();
});

it.each([[true, "Unconfirmed"], [false, "Failed"]])("invalidates evidence by a message after the shown commit's own review (passed: %s)", async (passed, state) => {
  items = [...corrected(), verdict("p2", passed, 4, "Second review")];
  await start();
  usable();
  expect(check("Independent review")).toBe(passed ? "Recorded pass" : "Failed");
  items.push(message(5));
  button("Refresh").click();
  await settle();
  expect(check("Independent review")).toBe(state);
  expect(check("Author proof")).toBe("Unconfirmed");
  expect(button("View decision").disabled).toBe(true);
});

it("stays unconfirmed when the latest review is about a commit that isn't shown", async () => {
  items = [...corrected(), verdict("p2", true, 4, "No commit", "")];
  await start();
  expect(check("Author proof")).toBe("Unconfirmed");
  expect(button("View decision").disabled).toBe(true);
  items = corrected();
  task = { latest_review: { passed: false, commit: "c".repeat(40), summary: "", by_thread: "p2", at: 9 } };
  button("Refresh").click();
  await settle();
  expect(button("View decision").disabled).toBe(true);
});

it("keeps the selected worker, its evidence and the page limit when the same project is reloaded", async () => {
  page = async id => ({ thread: worker(id), items: [{ ...review(head, false), thread_id: id, text: "Finding for " + id }], has_older: true });
  await start();
  const select = () => target.querySelector("select")!;
  select().value = "p2";
  select().dispatchEvent(new Event("change", { bubbles: true }));
  await settle();
  button("Load earlier").click();
  await settle();
  expect(ipc).toHaveBeenLastCalledWith("thread_get", expect.objectContaining({ id: "p2", limit: 200 }));
  const before = ipc.mock.calls.length;
  const heading = target.querySelector("h1");
  project.set({ id: "p", name: "Print, renamed" } as Project);
  flushSync();
  expect(target.querySelector("h1")).toBe(heading);
  await settle();
  expect(body()).toContain("Print, renamed");
  expect(select().value).toBe("p2");
  expect(body()).toContain("Finding for p2");
  expect(ipc.mock.calls.length).toBe(before);
  button("Refresh").click();
  await settle();
  expect(select().value).toBe("p2");
  expect(ipc).toHaveBeenLastCalledWith("thread_get", expect.objectContaining({ id: "p2", limit: 200 }));

  project.set({ id: "q", name: "New" } as Project);
  await settle();
  expect(select().value).toBe("q1");
  expect(ipc).toHaveBeenLastCalledWith("thread_get", expect.objectContaining({ id: "q1", limit: 100 }));
  expect(body()).not.toContain("Finding for p2");
  project.set({ id: "p", name: "Print" } as Project);
  await settle();
  expect(select().value).toBe("p1");
});

it("keeps the worker list when the chosen worker can't be read", async () => {
  page = async id => { if (id === "p1") throw Error("gone"); return { thread: worker(id), items: [] }; };
  await start();
  expect(target.querySelector('[role="alert"]')?.textContent).toContain("Review unavailable");
  const select = target.querySelector("select")!;
  select.value = "p2";
  select.dispatchEvent(new Event("change", { bubbles: true }));
  await settle();
  expect(target.querySelector("h1")?.textContent).toBe("Worker p2");
  expect(target.querySelector('[role="alert"]')).toBeNull();
});

it("keeps the page and the focus while earlier evidence loads, fails or runs out", async () => {
  let answer!: (more: boolean | Error) => void;
  page = id => {
    const { limit } = calls("thread_get").at(-1)![1] as { limit: number };
    const result = (has_older: boolean) => ({ thread: worker(id), items: [review(head, false)], has_older });
    return limit === 100 ? Promise.resolve(result(true)) : new Promise((done, fail) =>
      answer = more => more instanceof Error ? fail(more) : done(result(more)));
  };
  await start();
  const heading = target.querySelector("h1");
  const load = button("Load earlier");
  load.focus();
  load.click();
  await settle();
  expect(target.querySelector("h1")).toBe(heading);
  expect(document.activeElement).toBe(load);
  expect(button("View decision").disabled).toBe(true);
  load.click();
  expect(calls("thread_get")).toHaveLength(2);
  answer(Error("offline"));
  await settle();
  expect(body()).toContain("Earlier evidence couldn't be loaded");
  expect(document.activeElement).toBe(load);
  expect(button("View decision").disabled).toBe(false);
  load.click();
  await settle();
  answer(false);
  await settle();
  expect(button("Load earlier")).toBeUndefined();
  expect(document.activeElement?.textContent).toBe("Evidence");
});
