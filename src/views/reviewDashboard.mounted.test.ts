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
let items: unknown[], decisions: unknown[];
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
  page = async id => ({ thread: worker(id), items });
  open = async () => decisions;
  ipc.mockReset().mockImplementation(async (cmd, args) => {
    const { projectId, id } = (args ?? {}) as { projectId: string; id: string };
    switch (cmd) {
      case "threads_list": return [worker(projectId + "1"), worker(projectId + "2"), worker("x3")];
      case "decisions_open": return open();
      case "orchestration_holds": return { holds: [{ hold: { id: "p1", project: "p", phase: "uncertain", attempt: 3 }, next_action: "Check dispatch" }], next: null };
      case "orchestration_dashboard": return { project_id: projectId, tasks: [{ id: projectId + "1", blocked_by: [projectId + "2"], untracked: "Manual hold" }] };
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
  for (const text of ["Reported PASS", "42 tests", "R12", "Failed", "Pending", "Manual hold", "Check dispatch", "Excluded", "Live head unconfirmed"]) expect(body()).toContain(text);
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
