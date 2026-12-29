import { expect, it } from "vitest";
import { mockDeliverable } from "./deliveryMock";
import { byPart, featuresOf, plannedOn, type Facts, type Feature } from "./features";
import type { Decision, Thread } from "./api.svelte";
import type { Lane, Part, Plan, PlanCard } from "./design/plan";

const now = 1_800_000_000_000, day = 86_400_000;
const thread = (number: number, status: string, over: Partial<Thread> = {}): Thread => ({
  id: "t" + number, number, title: "Task " + number, status, project_id: "p", kind: "worker", backend: "claude", cloud: false,
  profile: "edit_in_worktree", issue: null, pr_url: null, updated_at: now - number * 1000, ...over } as Thread);
const card = (number: number, lane: Lane | null, over: Partial<PlanCard> = {}): PlanCard => ({
  id: "c" + number, number, title: "Card " + number, url: null, kind: "issue", open: true, lane, column: null, reason: "", category: null, tags: [],
  assignees: [], workers: [], waiting: null, part: null, updated_at: now - number * 1000, ...over });
const on = (number: number, stage = "running") => ({ id: "t" + number, number, title: "Task " + number, stage, pr_url: null });
const part = (id: string, parent: string | null, title: string): Part => ({ id, parent, kind: "System", title, summary: "", by: "You", updated_at: 1 });
const plan = (cards: PlanCard[]): Plan => ({ auto: true, problem: null, board: { title: "B", url: "u", repo: "a/b" }, columns: [], lanes: {} as Plan["lanes"], cards,
  docs: [{ id: "d", title: "Fishing", version: 1, author: "", updated_at: 1, cards: [1], behind: null, part: "fish" }], parts: [part("land", null, "Living off the land"), part("fish", "land", "Fishing")], log: [], fetched_at: now });
const build = (over: Partial<Facts>) => featuresOf({ threads: [], reviewOf: new Map(), isReview: t => t.title.startsWith("Review"), plan: null, deliverables: [], paused: false, decisions: [], now, ...over });
const said = (list: Feature[]) => Object.fromEntries(list.map(f => [f.title, f.section]));

it("makes one feature of a card, its workers, their reviews and the parts others make for it", () => {
  const list = build({
    plan: plan([card(1, "progress", { part: "fish", workers: [on(2)] })]),
    threads: [thread(1, "idle", { issue: 1 }), thread(2, "working"), thread(3, "queued", { title: "Review: Task 2" }), thread(4, "working")],
    reviewOf: new Map([["t3", "t2"]]),
    deliverables: [mockDeliverable({ id: "t2", number: 2, parts: [{ id: "t4", number: 4, output: "x", state: "working", why: "" }] })],
  });
  expect(list).toHaveLength(1);
  const [f] = list;
  expect([f.title, f.section, f.lead?.id]).toEqual(["Card 1", "work", "t4"]);
  expect(f.workers.map(t => t.number)).toEqual([4, 2, 1]);
  expect(f.reviewers.map(t => t.number)).toEqual([3]);
  expect([...f.place!.above, f.place!.part.title]).toEqual(["Living off the land", "Fishing"]);
  expect(f.docs.map(d => d.id)).toEqual(["d"]);
});

it("sorts features by what they need, whatever the board's column", () => {
  const list = build({
    plan: plan([card(1, "progress", { workers: [on(1)] }), card(2, "testing", { workers: [on(2, "in_review")] }), card(3, "testing", { workers: [on(3, "verified")] }), card(4, "done"),
      card(5, "planned"), card(6, "planned", { workers: [on(6)] }), card(7, "progress", { workers: [on(7)] }), card(8, null), card(9, "testing")]),
    threads: [thread(1, "waiting_for_you"), thread(2, "idle"), thread(12, "working", { title: "Review: Task 2" }), thread(3, "idle"), thread(6, "working"), thread(7, "failed"), thread(20, "working"), thread(21, "failed"), thread(22, "done")],
    reviewOf: new Map([["t12", "t2"]]),
  });
  expect(said(list)).toEqual({ "Card 1": "needs", "Card 2": "work", "Card 3": "test", "Card 4": "done", "Card 6": "work", "Card 7": "needs", "Card 9": "test",
    "Task 20": "loose", "Task 21": "needs", "Task 22": "done" });
  expect(plannedOn(plan([card(5, "planned"), card(6, "planned")]), list)).toBe(1);
});

it("opens the worker that asked, with its question", () => {
  const [f] = build({ threads: [thread(1, "working", { issue: 1 }), thread(2, "idle", { issue: 1 })], plan: plan([card(1, "progress")]),
    decisions: [{ id: "q", thread_id: "t2", question: "Wiki or docs?", answer: null } as Decision] });
  expect([f.section, f.lead?.id, f.ask]).toEqual(["needs", "t2", "Wiki or docs?"]);
});

it("no longer reports a failure once another worker took over, or Council replaced a reviewer", () => {
  const p = plan([card(1, "progress")]);
  expect(build({ plan: p, threads: [thread(1, "failed", { issue: 1 }), thread(2, "working", { issue: 1 })] })[0].section).toBe("work");
  expect(build({ plan: p, threads: [thread(1, "idle", { issue: 1 }), thread(2, "failed", { title: "Review: Task 1" })], reviewOf: new Map([["t2", "t1"]]) })[0].section).toBe("work");
});

it("goes by the deliverable in a project without a board", () => {
  const with_ = (over: Parameters<typeof mockDeliverable>[0], paused = false) => build({ threads: [thread(1, "idle")], paused, deliverables: [mockDeliverable({ id: "t1", number: 1, ...over })] })[0];
  expect(with_({}).section).toBe("work");
  expect(with_({ review: "passed", pr_url: "https://x/pull/3", next: { who: "you", action: "Review the pull request" } }).section).toBe("test");
  const held = with_({ review: "passed", next: { who: "you", action: "On hold: signoff" } });
  expect([held.section, held.ask]).toEqual(["needs", "On hold: signoff"]);
  // Council still returns what was closed within a day.
  for (const review of ["passed", "not handed in"] as const) expect(with_({ review, assignment: "closed", next: { who: "nobody", action: "" } }).section, "closed").toBe("done");
  expect(with_({ next: { who: "you", action: "Resume the project" } }, true).section, "a pause isn't a question for each feature").toBe("work");
});

it("keeps what is recently done short, and every conversation reachable", () => {
  const many = Array.from({ length: 12 }, (_, i) => thread(i + 1, "done"));
  const list = build({ threads: [...many, thread(50, "done", { updated_at: now - 8 * day })], plan: plan([card(1, "done", { updated_at: now - 30 * day })]) });
  expect(list.filter(f => f.section === "done")).toHaveLength(8);
  expect(list.filter(f => f.section === "older").map(f => f.title)).toContain("Task 50");
  expect(list.some(f => f.title === "Card 1"), "an old card without a conversation is on the board only").toBe(false);
  expect(new Set(list.flatMap(f => f.workers.map(t => t.id))).size).toBe(13);
});

it("survives workers that review each other", () => {
  expect(build({ threads: [thread(1, "idle"), thread(2, "idle")], reviewOf: new Map([["t1", "t2"], ["t2", "t1"]]) }).flatMap(f => [...f.workers, ...f.reviewers])).toHaveLength(2);
});

it("puts features under their part, and those without one last", () => {
  const list = build({ plan: plan([card(1, "progress"), card(2, "progress", { part: "fish" }), card(3, "progress", { part: "gone" })]), threads: [] });
  expect(byPart(list).map(g => [g.place?.part.title ?? null, g.list.length])).toEqual([["Fishing", 1], [null, 2]]);
});

it("keeps started work whose card still stands in Planned or in a column without a lane", () => {
  const pr = "https://x/pull/9";
  for (const lane of ["planned", null, "progress"] as const) {
    const with_ = (status: string, stage: string, over?: Parameters<typeof mockDeliverable>[0]) => build({
      plan: plan([card(1, lane, { workers: [on(1, stage)] })]), threads: [thread(1, status, { issue: 1, pr_url: over?.pr_url ?? null })],
      deliverables: over ? [mockDeliverable({ id: "t1", number: 1, ...over })] : [] }).map(f => [f.title, f.section]);
    expect(with_("idle", "awaiting_review", { review: "waiting for a reviewer", next: { who: "council", action: "Start the review" } }), lane + " waits for review").toEqual([["Card 1", "work"]]);
    expect(with_("idle", "verified", { review: "passed", pr_url: pr, next: { who: "you", action: "Review the pull request" } }), lane + " passed").toEqual([["Card 1", "test"]]);
    expect(with_("stopped", "stopped"), lane + " stopped").toEqual([["Card 1", "work"]]);
    expect(with_("failed", "failed"), lane + " failed").toEqual([["Card 1", "needs"]]);
    expect(with_("done", "done"), lane + " done").toEqual([["Card 1", lane === "progress" ? "work" : "done"]]);
  }
  const p = plan([card(1, "planned"), card(2, "planned", { workers: [on(2)] })]);
  const list = build({ plan: p, threads: [thread(2, "idle")] });
  expect([list.length, plannedOn(p, list)]).toEqual([1, 1]);
});

it("is in progress while anyone still works on it", () => {
  const passed = mockDeliverable({ id: "t1", number: 1, review: "passed", pr_url: "https://x/pull/9", next: { who: "you", action: "Review the pull request" } });
  expect(build({ plan: plan([card(1, "progress")]), threads: [thread(1, "idle", { issue: 1 }), thread(2, "working", { issue: 1 })], deliverables: [passed] })[0].section, "one passed").toBe("work");
  expect(build({ plan: plan([card(1, "done")]), threads: [thread(1, "working", { issue: 1 })] })[0].section, "completed, then taken up again").toBe("work");
});
