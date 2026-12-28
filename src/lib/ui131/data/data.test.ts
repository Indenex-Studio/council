import { describe, expect, it, vi } from "vitest";
import type { DashTask, Decision, DispatchHold, Item, OrchestrationDashboard, ProjectChat, Thread, ThreadView, Visual, WorkerRow } from "../../api.svelte";
import type { View } from "../../state.svelte";
import { workerStatus } from "../../projects.svelte";
import { activityOf, deviceOf } from "./evidence";
import {
  attention, buildProjectModel, counts, DASHBOARD_FRESH_MS, selectCommand, selectMap, selectMonitor, selectReview, selectReviews,
  selectTimeline, selectWorkers, traceBlocking, type ModelInput,
} from ".";

// Synthetic records only.
const NOW = 1_800_000_000_000;
const A = "a".repeat(40), B = "b".repeat(40);
const PR = "https://github.com/example/demo/pull/7";

const thread = (id: string, over: Partial<Thread> = {}): Thread => ({
  id, project_id: "P", number: Number(id.replace(/\D/g, "")) || 0, title: "Task " + id, task: "", backend: "claude", account_id: "acc",
  model: null, profile: "edit_in_worktree", status: "working", generation: 1, session_id: null, worktree_path: "/w/" + id,
  branch: "claude/" + id, base: "main", issue: null, pr_url: null, started_at: NOW - 60_000, updated_at: NOW - 10_000,
  last_activity: null, created_by: "coordinator", error: null, plan: null, extra_allow: [], kind: "worker", visual: false,
  cloud: false, cloud_env: null, ...over,
});
const row = (t: Thread, over: Partial<WorkerRow> = {}): WorkerRow => ({ thread: t, project_name: "Demo", account_name: "Seat", running: true, ...over });
const view = (t: Thread, items: Item[] = [], over: Partial<ThreadView> = {}): ThreadView => ({
  thread: t, items, decisions: [], revision: "r", unchanged: false, has_older: false, running: true, dirty: null, git_error: null, delivery: null, ...over,
});
let made = 0;
const item = (thread_id: string, kind: Item["kind"], over: Partial<Item> = {}): Item => ({
  id: "i" + ++made, thread_id, kind, label: "", text: "", data: null, status: null, ref: null, created_at: NOW - 5_000, ...over,
});
const task = (id: string, over: Partial<DashTask> = {}): DashTask => ({
  id, number: Number(id.replace(/\D/g, "")) || 0, title: "Task " + id, status: "queued", stage: "ready", backend: "claude", model: null,
  cloud: false, task_kind: null, priority: null, review_of: null, dependencies: [], blocked_by: [], reviewers: [], queue_phase: null,
  attempts: 0, started_at: null, updated_at: NOW - 10_000, last_activity: null, error: null, branch: "claude/" + id, pr_url: null,
  latest_review: null, reviews_passed: 0, reviews_failed: 0, ready_since: null, archived: false, untracked: null, ...over,
});
const board = (tasks: DashTask[], over: Partial<OrchestrationDashboard> = {}): OrchestrationDashboard => ({
  project_id: "P", generated_at: NOW - 1_000, auto_approve: "all", tasks, edges: [], seats: [], actions: [],
  summary: { total: tasks.length, stages: {}, running: 0, local_running_all: 1, max_workers: 4, free_slots: 3, idle_ready: 0,
    oldest_ready_ms: null, reviews_passed: 0, reviews_failed: 0, awaiting_correction: 0, retries: 0, archived: 0 }, ...over,
});
const decision = (id: string, over: Partial<Decision> = {}): Decision => ({
  id, project_id: "P", thread_id: "C", asked_by: "Coordinator", question: "Which one?", options: [], recommended: null, answer: null,
  ts: NOW - 4_000, images: [], signoff_for: null, signoff_sha: null, concept_only: false, ...over,
});
const chat = (over: Partial<ProjectChat> = {}): ProjectChat => ({
  revision: "r", unchanged: false, has_older: false, coordinator: thread("C", { kind: "coordinator" }), reviewer: null,
  coordinator_running: true, reviewer_running: false, items: [], decisions: [], ...over,
});
const hold = (id: string, over: Partial<DispatchHold["hold"]> = {}): DispatchHold => ({
  hold: { project: "P", id, row: 1, revision: A, attempt: 1, phase: "uncertain", worker_generation: 1, ...over },
  project_name: "Demo", title: "Task", worker_status: "failed", next_action: "Check the provider", provider: "codex", account_id: "acc", files: null,
});
const build = (over: Partial<ModelInput> = {}) => buildProjectModel({ projectId: "P", now: NOW, ...over });
const one = (over: Partial<ModelInput>, id = "w1") => build(over).workerById.get(id)!;
const codes = (over: Partial<ModelInput>) => build(over).issues.map(i => i.code);

function freeze<T>(v: T): T {
  if (v && typeof v === "object" && !Object.isFrozen(v)) { Object.freeze(v); Object.values(v).forEach(freeze); }
  return v;
}

describe("missing data stays unknown", () => {
  it("gives an empty project no invented values", () => {
    const m = build();
    expect(m.loaded).toEqual({ workers: false, dashboard: false, chat: false, holds: false });
    expect([m.workers, m.coordinator, m.capacity, m.dashboardStale, m.projectName]).toEqual([[], null, null, null, null]);
    expect(selectMap(m).known).toBe(false);
    expect(selectReview(m, "nope")).toBeNull();
    expect(traceBlocking(m, "nope")).toEqual({ roots: [], cycles: [], missing: [] });
  });

  it("keeps dependencies, holds, stage and evidence unknown without their source", () => {
    const w = one({ workers: [row(thread("w1", { status: "queued", worktree_path: null }))] });
    expect(w).toMatchObject({
      dependencies: null, hold: { state: "unknown" }, stage: null, device: { kind: "unknown" }, lastConfirmedEvent: null,
      blocking: { kind: "unknown", reason: "no_data" }, review: { binding: "unknown", latest: null, askedSince: null },
    });
    expect(w.review.signoff.state).toBe("unknown");
  });

  it("does not claim that a worker only the dashboard knows is running", () => {
    expect(one({ dashboard: board([task("w1", { status: "working", stage: "running" })]) })).toMatchObject({
      activity: { state: "unconfirmed", reason: "process_unknown" }, dependencies: [], device: { kind: "unknown" }, generation: null,
    });
  });

  it("does not read an unchanged answer as an empty conversation", () => {
    const w = one({ views: [view(thread("w1"), [], { unchanged: true })] });
    expect(w.review.binding).toBe("unknown");
    expect(one({ views: [view(thread("w1"))] }).review.binding).toBe("none");
    expect(one({ views: [view(thread("w1"), [], { has_older: true })] }).review.binding).toBe("unknown");
  });
});

describe("running", () => {
  const activity = (t: Partial<Thread>, running = true, over: Partial<ModelInput> = {}) =>
    one({ workers: [row(thread("w1", t), { running })], ...over }).activity;

  it("needs a live process of the same run", () => {
    expect(activity({})).toEqual({ state: "running", reason: "process_running" });
    expect(activity({}, false)).toEqual({ state: "unconfirmed", reason: "process_gone" });
    expect(activity({ status: "waiting_for_you" })).toEqual({ state: "waiting", reason: "asked_you" });
    expect(activity({ status: "waiting_for_you" }, false).state).toBe("unconfirmed");
    expect(activity({ status: "starting" }).state).toBe("unconfirmed");
    expect(activity({ status: "idle" })).toEqual({ state: "not_running", reason: "turn_finished" });
    expect(activity({ status: "something_new" as Thread["status"] })).toEqual({ state: "unconfirmed", reason: "unknown_status" });
  });

  it("never confirms a web session or anything seen before the connection was lost", () => {
    expect(activity({ status: "cloud_pending", cloud: true })).toEqual({ state: "unconfirmed", reason: "web_session" });
    expect(activity({}, true, { connected: false })).toEqual({ state: "unconfirmed", reason: "offline" });
  });

  it("agrees with workerStatus on every cloud state", () => {
    const states = ["connecting", "live", "busy", "unknown", "stale", "completed", "failed", "unsupported", "unavailable"] as const;
    let live = 0;
    for (const status of ["starting", "working", "idle", "done", "failed"] as const) for (const state of states)
      for (const passive of [false, true]) for (const disconnected of [false, true]) for (const stream_generation of [undefined, null, 1, 2])
        for (const provider_status of [undefined, "live", "stale", "busy_at_last_attempt", "unknown"] as const)
          for (const last_event of [null, NOW - 1_000, NOW + 3_600_000]) for (const profile of ["read_only", "edit_in_worktree"] as const) {
            const t = thread("w1", {
              status, cloud: true, backend: "codex", profile, session_id: "s",
              cloud_monitor: { state, passive, disconnected, stream_generation, since: 1, last_event, last_activity: null, activity: null, last_busy: last_event, last_check: null, transport_error: null, warned: false },
              cloud_status: provider_status && { connectivity: provider_status === "live" ? "confirmed" : "unknown", provider_status, passive_reconciliation: "unsupported", provider_progress_age_minutes: null, inactivity_age_minutes: null, busy_age_minutes: null },
            });
            const label = workerStatus(t, NOW)!.label, got = activityOf(t, true, NOW);
            expect(got.state === "running", JSON.stringify(t)).toBe(label === "Live stream");
            expect(got.reason === "saved_history").toBe(label === "Saved history");
            if (/unknown|Busy|Connecting|Starting/.test(label)) expect(got.state, label).toBe("unconfirmed");
            if (/^(Idle|Done|Failed)$/.test(label)) expect(got.state, label).toBe("not_running");
            live += +(got.state === "running");
          }
    expect(live).toBeGreaterThan(0);
  });

  it("counts confirmed and unconfirmed apart, without archived workers", () => {
    const m = build({ workers: [
      row(thread("w1")), row(thread("w2"), { running: false }), row(thread("w3", { status: "cloud_pending", cloud: true })),
      row(thread("w4"), { archived: true }), row(thread("w5", { status: "waiting_for_you" })), row(thread("w6", { status: "done" })),
    ] });
    expect(counts(m)).toEqual({ total: 5, running: 1, unconfirmed: 2, waiting: 1, queued: 0, held: 0, done: 1, archived: 1 });
    const monitor = selectMonitor(m);
    expect([monitor.running, monitor.unconfirmed, monitor.waiting].map(l => l.map(r => r.worker.id).sort())).toEqual([["w1"], ["w2", "w3"], ["w5"]]);
    expect(selectWorkers(m, { archived: true, state: "running" }).workers.map(w => w.id).sort()).toEqual(["w1", "w4"]);
  });
});

describe("events and observations", () => {
  it("takes only the worker's own output as an event", () => {
    const items = [
      item("w1", "assistant", { id: "said", created_at: NOW - 9_000 }), item("w1", "user", { created_at: NOW - 3_000 }),
      item("w1", "system", { created_at: NOW - 2_000 }), item("w1", "review", { created_at: NOW - 1_000 }),
    ];
    const w = one({ views: [view(thread("w1", { updated_at: NOW - 500 }), items)] });
    expect(w.lastConfirmedEvent).toEqual({ at: NOW - 9_000, source: "conversation", itemId: "said" });
    expect(w.lastObservation).toEqual({ at: NOW - 500, source: "record" });
  });

  it("keeps a provider check apart from progress and ignores times in the future", () => {
    const monitor = { state: "unknown", since: 1, last_event: NOW + 3_600_000, last_activity: NOW - 600_000, activity: null, last_busy: null,
      last_check: NOW - 100, transport_error: null, warned: false, disconnected: true } as const;
    const m = build({ workers: [row(thread("w1", { cloud: true, backend: "codex", cloud_monitor: monitor })), row(thread("w2", { updated_at: NOW + 3_600_000 }))] });
    expect(m.workerById.get("w1")).toMatchObject({
      lastConfirmedEvent: { at: NOW - 600_000, source: "provider_progress" }, lastObservation: { at: NOW - 100, source: "provider_check" },
    });
    expect(m.workerById.get("w2")!.lastObservation).toBeNull();
    expect(m.issues.map(i => [i.code, i.workerId])).toEqual([["future_timestamp", "w2"]]);
    expect(selectMonitor(m).unconfirmed[0]).toMatchObject({ sinceEvent: 600_000, sinceObservation: 100 });
  });
});

describe("records that disagree", () => {
  it("uses the later run, whatever the order or the clock", () => {
    const old = row(thread("w1", { generation: 1, status: "failed", updated_at: NOW }), { running: false });
    const next = row(thread("w1", { generation: 2, status: "working", updated_at: NOW - 50_000 }));
    for (const workers of [[old, next], [next, old]]) {
      expect(one({ workers })).toMatchObject({ generation: 2, activity: { state: "running" } });
      expect(codes({ workers })).toEqual(["duplicate_worker"]);
    }
    expect(one({ workers: [next], views: [view(old.thread, [], { running: false })] })).toMatchObject({ generation: 2, status: "working" });
  });

  it("drops process evidence when the dashboard has a newer status", () => {
    const w = one({ workers: [row(thread("w1", { status: "queued", updated_at: NOW - 9_000 }))], dashboard: board([task("w1", { status: "working", stage: "running", updated_at: NOW - 100 })]) });
    expect(w).toMatchObject({ status: "working", activity: { state: "unconfirmed", reason: "process_unknown" }, stage: { value: "running", current: true } });
  });

  it("marks the dashboard's stage as past when the worker moved on", () => {
    const w = one({ workers: [row(thread("w1", { updated_at: NOW - 100 }))], dashboard: board([task("w1")]) });
    expect(w).toMatchObject({ status: "working", statusConflict: false, stage: { value: "ready", current: false }, readySince: null });
  });

  it("confirms nothing when two records of one time contradict each other", () => {
    const input = { workers: [row(thread("w1"))], dashboard: board([task("w1", { status: "done", stage: "done" }), task("w2", { dependencies: ["w1"] })]) };
    expect(one(input)).toMatchObject({ statusConflict: true, activity: { state: "unconfirmed", reason: "sources_disagree" }, stage: { current: false } });
    expect(one(input, "w2").dependencies![0].state).toBe("unknown");
    expect(codes(input)).toEqual(["status_conflict"]);
    // The list and the open conversation agree on the status but not on the process.
    expect(one({ workers: [row(thread("w1"), { running: false })], views: [view(thread("w1"))] }).activity).toEqual({ state: "unconfirmed", reason: "process_unknown" });
  });

  it("treats an old or offline dashboard as history", () => {
    const at = (generated_at: number, connected = true) => build({ connected, dashboard: board([task("w1", { status: "idle", stage: "awaiting_review" })], { generated_at }) });
    expect(at(NOW - DASHBOARD_FRESH_MS).dashboardStale).toBe(false);
    for (const m of [at(NOW - DASHBOARD_FRESH_MS - 1), at(NOW + 60_000), at(NOW, false)]) {
      expect([m.dashboardStale, m.capacity, m.workers[0].stage!.current, m.workers[0].blocking!.kind]).toEqual([true, null, false, "unknown"]);
    }
    // Read just after the caller's clock last ticked.
    expect(at(NOW + 900).dashboardStale).toBe(false);
  });
});

describe("one project at a time", () => {
  it("leaves out every other project's data", () => {
    const x = (id: string, over: Partial<Thread> = {}) => thread(id, { project_id: "X", title: "SECRET", ...over });
    const m = build({
      project: { id: "X", name: "SECRET" } as ModelInput["project"],
      workers: [row(thread("w1", { status: "queued" }), { review_of: "x1" }), row(x("x1"))],
      views: [view(x("x1"), [item("x1", "error", { text: "SECRET" })])],
      chat: chat({ coordinator: x("C", { kind: "coordinator" }), items: [item("C", "assistant", { text: "SECRET" })] }),
      decisions: [decision("d", { project_id: "X", question: "SECRET" })],
      holds: { rows: [{ ...hold("x1", { project: "X" }), next_action: "SECRET" }], complete: true },
      visuals: [{ id: "v", project_id: "X", thread_id: "x1", caption: "SECRET", created_at: NOW } as Visual],
      groupChats: [{ id: "g", project_id: "X", title: "SECRET" } as never],
      dashboard: board([task("w1", { dependencies: ["x1"] })], { actions: [{ thread_id: "x1", action: "done", sha: A, detail: "SECRET", at: NOW }] }),
    });
    expect(JSON.stringify([m, selectCommand(m), selectMap(m), selectMonitor(m), selectTimeline(m)])).not.toContain("SECRET");
    expect(m.workers.map(w => w.id)).toEqual(["w1"]);
    expect(m.workers[0].dependencies).toEqual([{ id: "x1", state: "unknown", number: null, title: null }]);
    expect(m.workers[0].role).toEqual({ kind: "reviewer", reviewOf: null, basis: "record" });
    expect(m.issues.map(i => i.code).sort()).toEqual(["foreign_review_target", "foreign_snapshot", "foreign_snapshot", "missing_dependency"]);
  });

  it("takes chat rows only from this project's own seats", () => {
    const m = build({ chat: chat({ items: [item("x1", "error", { id: "theirs" }), item("C", "error", { id: "ours" })] }) });
    expect(m.events.map(e => e.id)).toEqual(["item:ours"]);
  });

  it("ignores another project's dashboard completely", () => {
    const m = build({ workers: [row(thread("w1"))], dashboard: board([task("w1", { stage: "needs_you" }), task("w9")], { project_id: "X" }) });
    expect([m.workers.length, m.loaded.dashboard, m.capacity, m.workers[0].stage]).toEqual([1, false, null, null]);
  });
});

describe("dependencies and blocking", () => {
  const chain = (tasks: DashTask[]) => build({ dashboard: board(tasks) });

  it("names who holds a worker up, and follows the chain to its end", () => {
    const m = chain([
      task("w1", { status: "waiting_for_you", stage: "needs_you" }), task("w2", { stage: "blocked", dependencies: ["w1", "w4"] }),
      task("w3", { stage: "blocked", dependencies: ["w2", "gone"] }), task("w4", { status: "done", stage: "done" }), task("w5"),
    ]);
    const blocking = (id: string) => m.workerById.get(id)!.blocking;
    expect(blocking("w1")).toEqual({ kind: "you", reason: "answer_needed", workers: [] });
    expect(blocking("w2")).toEqual({ kind: "worker", reason: "dependencies", workers: ["w1"] });
    expect(blocking("w4")).toBeNull();
    expect(blocking("w5")).toEqual({ kind: "council", reason: "waiting_for_slot", workers: [] });
    const trace = traceBlocking(m, "w3");
    expect(trace.roots).toMatchObject([{ workerId: "w1", path: ["w3", "w2", "w1"], blocking: { kind: "you" }, link: { view: { id: "w1", projectId: "P" } } }]);
    expect(trace.missing).toEqual(["gone"]);
    expect(m.workerById.get("w1")!.dependents).toEqual(["w2"]);
  });

  it("reports loops instead of following them forever", () => {
    const m = chain([
      task("w1", { dependencies: ["w3"] }), task("w2", { dependencies: ["w1"] }), task("w3", { dependencies: ["w2"] }),
      task("w4", { dependencies: ["w3"] }), task("w5", { dependencies: ["w5"] }),
    ]);
    expect(m.cycles).toEqual([["w1", "w2", "w3"], ["w5"]]);
    expect(m.workerById.get("w1")!.blocking).toEqual({ kind: "cycle", reason: "dependency_cycle", workers: ["w1", "w2", "w3"] });
    expect(m.workerById.get("w4")!.blocking!.kind).toBe("worker");
    expect(traceBlocking(m, "w4")).toEqual({ roots: [], cycles: [["w1", "w2", "w3"]], missing: [] });
    const nodes = selectMap(m).nodes;
    expect(nodes.map(n => [n.id, n.depth, n.inCycle])).toEqual([["w1", 0, true], ["w2", 0, true], ["w3", 0, true], ["w4", 1, false], ["w5", 0, true]]);
    expect(attention(m).filter(a => a.kind === "cycle").map(a => a.workerId)).toEqual(["w1", "w5"]);
  });

  it("does not call a loop through finished work blocked", () => {
    const m = chain([task("w1", { status: "done", stage: "done", dependencies: ["w2"] }), task("w2", { dependencies: ["w1"] })]);
    expect(m.cycles).toEqual([]);
    expect(m.workerById.get("w2")!.blocking!.reason).toBe("waiting_for_slot");
  });

  it("draws review edges from the work to its reviewer", () => {
    const m = chain([task("w1", { status: "idle", stage: "in_review", reviewers: ["w2"] }), task("w2", { status: "working", stage: "reviewing", review_of: "w1" })]);
    expect(selectMap(m)).toMatchObject({ known: true, edges: [{ from: "w1", to: "w2", kind: "review", state: null }] });
    expect(m.workerById.get("w1")).toMatchObject({ reviewers: ["w2"], blocking: { kind: "reviewer", workers: ["w2"] } });
  });

  it("handles a long chain and a large queue", () => {
    const long = Array.from({ length: 20_000 }, (_, i) => task("w" + (i + 1), { dependencies: i ? ["w" + i] : [] }));
    const m = chain(long.reverse());
    expect(selectMap(m).nodes.at(-1)).toMatchObject({ id: "w20000", depth: 19_999 });
    expect(traceBlocking(m, "w20000").roots[0].path).toHaveLength(20_000);
    const started = performance.now();
    const wide = chain(Array.from({ length: 5_000 }, (_, i) => task("w" + (i + 1), { dependencies: [1, 2, 3, 4, 5].filter(d => d <= i).map(d => "w" + (i + 1 - d)) })));
    for (const select of [selectCommand, selectWorkers, selectMap, selectMonitor, selectTimeline, selectReviews]) select(wide);
    expect(counts(wide).queued).toBe(5_000);
    // Generous: this only catches work that grows with the square of the queue.
    expect(performance.now() - started).toBeLessThan(5_000);
  });
});

describe("holds, roles and devices", () => {
  it("shows an unconfirmed launch as held by the user, with its exact record", () => {
    const m = build({ workers: [row(thread("w1", { status: "failed", cloud: true, generation: 2 }))], holds: { rows: [hold("w1"), hold("old", { worker_generation: null })], complete: true } });
    expect(m.workers[0]).toMatchObject({ hold: { state: "held", phase: "uncertain", currentGeneration: false, record: { revision: A } }, blocking: { kind: "you", reason: "hold" } });
    expect(m.unmatchedHolds.map(h => h.hold.id)).toEqual(["old"]);
    expect(selectMonitor(m).held).toHaveLength(1);
    expect(attention(m).filter(a => a.kind === "hold").map(a => a.workerId).sort()).toEqual([null, "w1"].sort());
  });

  it("tells no hold from an unknown one", () => {
    const state = (phase: string | null, holds?: ModelInput["holds"]) => one({ dashboard: board([task("w1", { queue_phase: phase })]), holds }).hold.state;
    expect([state("queued"), state("uncertain"), state("launch_unknown"), state("worker_died")]).toEqual(["none", "unknown", "held", "held"]);
    expect([state("uncertain", { rows: [], complete: true }), state("uncertain", { rows: [], complete: false })]).toEqual(["none", "unknown"]);
  });

  it("reads the device as Council writes it", () => {
    const at = (worktree_path: string | null, cloud = false) => deviceOf({ worktree_path, cloud, backend: "codex" });
    expect([at("/w/1"), at("@laptop:/w/1"), at("@broken"), at(null), at(null, true)]).toEqual([
      { kind: "this_computer" }, { kind: "device", name: "laptop" }, { kind: "unknown" }, { kind: "unknown" }, { kind: "cloud", provider: "codex" },
    ]);
  });

  it("says when a reviewer is told only by its title", () => {
    const m = build({ workers: [row(thread("w1")), row(thread("w2", { profile: "read_only", title: "Review: w1" })), row(thread("w3", { title: "Review: edits files" }))] });
    expect(m.workers.map(w => [w.role.kind, w.role.basis])).toEqual([["worker", "record"], ["reviewer", "title"], ["worker", "record"]]);
  });

  it("links to views the app can open", () => {
    const m = build({ workers: [row(thread("w1"))], chat: chat() });
    const views: View[] = [m.workers[0].link.view, m.coordinator!.link.view]; // assignable, checked by svelte-check
    expect(views).toEqual([{ kind: "thread", id: "w1", projectId: "P" }, { kind: "project", id: "P", section: "chat" }]);
    expect(m.coordinator).toMatchObject({ id: "C", activity: { state: "running" }, role: { kind: "coordinator" } });
  });
});

describe("review evidence", () => {
  const verdict = (commit: string | null, passed: boolean, over: Partial<Item> = {}, data: object = {}) => item("w1", "review", {
    label: "Codex", text: passed ? "Good" : "Broken", status: passed ? "passed" : "failed",
    data: { passed, commit, expected_sha: commit, branch: "claude/w1", by_thread: "w2", ...data }, ...over,
  });
  const published = (sha: string, over: Partial<Item> = {}) => item("w1", "system", { label: "Council", text: `Verified ${PR} at ${sha}; marked ready for review.`, ...over });
  const evidence = (items: Item[], t: Partial<Thread> = {}, over: Partial<ModelInput> = {}) =>
    selectReview(build({ views: [view(thread("w1", { status: "idle", pr_url: PR, ...t }), items)], ...over }), "w1")!.evidence;

  it("is published only when Council's own entry names the same commit and pull request", () => {
    const pass = verdict(A, true);
    expect(evidence([pass, published(A)])).toMatchObject({ binding: "published", latest: { revision: A, link: { itemId: pass.id } }, publication: { revision: A, url: PR }, askedSince: false });
    expect(evidence([pass]).binding).toBe("unconfirmed");
    expect(evidence([pass, published(B)]).binding).toBe("unconfirmed");
    expect(evidence([published(A), pass]).binding, "published before this verdict").toBe("unconfirmed");
    expect(evidence([pass, published(A)], { pr_url: PR + "1" }).binding).toBe("unconfirmed");
    expect(evidence([verdict(A, false), published(A)]).binding).toBe("unconfirmed");
  });

  it("does not take a similar text from somebody else as publication", () => {
    const pass = verdict(A, true), text = `Verified ${PR} at ${A}; marked ready for review.`;
    for (const fake of [
      item("w1", "assistant", { label: "Council", text }), item("w1", "system", { label: "Claude", text }),
      published(A, { text: text + " Go ahead." }), published(A, { text: "> " + text }), published("abc"),
    ]) expect(evidence([pass, fake])).toMatchObject({ binding: "unconfirmed", publication: null });
  });

  it("knows a verdict that no longer counts", () => {
    expect(evidence([verdict(A, true, { status: "stale" }), published(A)])).toMatchObject({ binding: "stale", latest: { outcome: "stale" } });
    expect(evidence([verdict(A, true, {}, { invalidated: true })]).binding).toBe("stale");
    expect(evidence([verdict(A, true)], { branch: "claude/other" }).binding).toBe("stale");
    const again = evidence([verdict(A, true), published(A), item("w1", "user", { text: "One more thing" })]);
    expect(again).toMatchObject({ binding: "unconfirmed", askedSince: true });
    expect(evidence([verdict(A, true), item("w1", "user", { status: "failed" }), published(A)]).binding).toBe("published");
  });

  it("needs one exact commit", () => {
    for (const data of [{ commit: A.slice(0, 8), expected_sha: A.slice(0, 8) }, { expected_sha: B }, { expected_sha: undefined }, { commit: A.toUpperCase(), expected_sha: A.toUpperCase() }]) {
      expect(evidence([verdict(A, true, {}, data)])).toMatchObject({ binding: "unbound", latest: { revision: null } });
    }
    expect(evidence([item("w1", "review")])).toMatchObject({ binding: "unbound", latest: { outcome: "unknown", recordedCommit: null } });
  });

  it("does not guess when contradicting fields say both", () => {
    expect(evidence([verdict(A, true, { status: "failed" })]).latest!.outcome).toBe("failed");
    expect(evidence([verdict(A, true, { status: null })]).latest!.outcome).toBe("unknown");
  });

  it("refuses to pick a verdict when order and time disagree", () => {
    const items = [verdict(A, false, { created_at: NOW - 1_000 }), verdict(A, true, { created_at: NOW - 9_000 }), published(A)];
    expect(evidence(items)).toMatchObject({ binding: "unknown", history: [{ outcome: "passed" }, { outcome: "failed" }] });
    expect(codes({ views: [view(thread("w1"), items)] })).toContain("review_order");
  });

  it("puts a newer dashboard verdict ahead of an older conversation", () => {
    const latest_review = { passed: false, commit: B, summary: "New problem", by_thread: "w2", at: NOW - 100 };
    const e = evidence([verdict(A, true), published(A)], {}, { dashboard: board([task("w1", { latest_review })]) });
    expect(e).toMatchObject({ binding: "unconfirmed", complete: false, askedSince: null, latest: { source: "dashboard", revision: B, outcome: "failed" } });
    expect(e.history).toHaveLength(2);
    // The dashboard skips invalidated verdicts, so its older one never replaces them.
    const old = evidence([verdict(B, true, { status: "stale" })], {}, { dashboard: board([task("w1", { latest_review: { ...latest_review, at: NOW - 60_000 } })]) });
    expect(old.latest!.outcome).toBe("stale");
  });

  it("binds a sign-off to its commit and its latest request", () => {
    const sign = (over: object = {}, status = "approved") => item("w1", "signoff", { status, data: { approved: status === "approved", concept_only: false, commit: A, branch: "claude/w1", decision: "d1", images: ["v1", "v2"], ...over } });
    const visuals = [{ id: "v1", project_id: "P", thread_id: "w1", kind: "final", status: "approved", created_at: NOW } as Visual];
    const signoff = (items: Item[], decisions: Decision[] = [], t: Partial<Thread> = { visual: true }) => evidence(items, t, { decisions, visuals }).signoff;
    const request = (id: string, over: Partial<Decision> = {}) => decision(id, { signoff_for: "w1", signoff_sha: A, answer: "Approve", ...over });

    expect(signoff([verdict(A, true), sign()], [request("d1")])).toMatchObject({
      state: "approved", revision: A, matchesReview: true, images: [{ id: "v1", kind: "final", status: "approved" }, { id: "v2", kind: null, status: null }],
    });
    expect(signoff([verdict(B, true), sign()]).matchesReview).toBe(false);
    expect(signoff([sign({ concept_only: true, commit: null })])).toMatchObject({ state: "concept_only", revision: null, matchesReview: null });
    expect(signoff([sign({}, "changes")]).state).toBe("changes_requested");
    expect(signoff([sign({ approved: false })]).state).toBe("unknown");
    expect(signoff([sign({ commit: "abc" })]).state).toBe("unknown");
    expect(signoff([sign({ branch: "claude/other" })]).state).toBe("unknown");
    expect(signoff([sign()], [request("d1"), request("d2", { ts: NOW - 100, answer: null, signoff_sha: B })])).toMatchObject({ state: "pending", decisionId: "d2", revision: B });
    expect(signoff([sign()], [request("d1", { ts: NOW - 100 }), request("d2", { ts: NOW - 100, answer: null })]).state).toBe("unknown");
    expect(signoff([], [request("d1", { answer: "Expired visual request. No approval granted. Share the current visuals and request sign-off again." })]).state).toBe("expired");
    expect([signoff([]).state, signoff([], [], { visual: false }).state]).toEqual(["missing", "not_required"]);
  });
});

describe("decisions, attention and the timeline", () => {
  it("never reopens an answered question from an older copy", () => {
    const answered = decision("d", { answer: "Yes" }), open = decision("d");
    for (const decisions of [[answered, open], [open, answered]]) {
      const m = build({ decisions, chat: chat({ decisions: [open] }) });
      expect(m.decisions.map(d => d.open)).toEqual([false]);
      expect(attention(m)).toEqual([]);
    }
  });

  it("lists what needs the user without judging the request", () => {
    const m = build({
      workers: [row(thread("w1", { status: "waiting_for_you" })), row(thread("w2", { status: "waiting_for_you" })), row(thread("w3", { status: "failed", error: "Broke" }), { running: false }), row(thread("w4", { status: "stopped" }), { running: false })],
      views: [
        view(thread("w1", { status: "waiting_for_you" }), [item("w1", "approval", { id: "ask", status: "open", text: "Run it" }), item("w1", "approval", { status: "allowed" })]),
        view(thread("w4", { status: "stopped" }), [item("w4", "approval", { status: "open" })], { running: false }),
      ],
      decisions: [decision("d1"), decision("d2", { signoff_for: "w3", signoff_sha: A })],
    });
    expect(attention(m).map(a => [a.kind, a.workerId, a.link.itemId])).toEqual([
      ["approval", "w1", "ask"], ["signoff", "w3", null], ["decision", null, null], ["answer", "w2", null], ["failed", "w3", null],
    ]);
  });

  it("sorts out-of-order rows, drops copies and puts undated ones last", () => {
    const items = [
      item("w1", "error", { id: "e2", created_at: NOW - 200 }), item("w1", "error", { id: "e1", created_at: NOW - 900 }),
      item("w1", "error", { id: "e2", created_at: NOW - 200 }), item("w1", "error", { id: "e0", created_at: 0 }), item("w1", "assistant", { id: "m", created_at: NOW }),
      item("w1", "tool", { created_at: NOW }),
    ];
    const m = build({ views: [view(thread("w1"), items)], dashboard: board([task("w1", { status: "working" })], { actions: [{ thread_id: "w1", action: "done", sha: A, detail: null, at: NOW - 500 }] }) });
    expect(selectTimeline(m).events.map(e => e.id)).toEqual(["item:e2", `action:w1:done:${A}:${NOW - 500}`, "item:e1", "item:e0"]);
    expect(selectTimeline(m).events[1]).toMatchObject({ kind: "action", status: null, revision: A });
    expect(selectTimeline(m, { limit: 1 })).toMatchObject({ events: [{ id: "item:e2" }], total: 4 });
    expect(selectTimeline(m, { kinds: ["message"], workerId: "w1" }).events.map(e => e.id)).toEqual(["item:m"]);
  });
});

it("reads frozen input, asks nothing and gives the same answer twice", () => {
  const spies = [vi.spyOn(Date, "now"), vi.spyOn(globalThis, "setTimeout"), vi.spyOn(globalThis, "setInterval"), vi.spyOn(globalThis, "fetch")];
  try {
    const input = freeze<ModelInput>({
      projectId: "P", now: NOW, workers: [row(thread("w2")), row(thread("w1"))], chat: chat({ items: [item("C", "assistant")] }),
      views: [view(thread("w1"), [item("w1", "review")])], decisions: [decision("d")], holds: { rows: [hold("w2")], complete: false }, visuals: [],
      dashboard: board([task("w1", { dependencies: ["w2", "w2"] }), task("w2", { dependencies: ["w1"] })]),
    });
    const run = () => {
      const m = buildProjectModel(input);
      freeze(m); // selectors must not sort the model in place
      return JSON.stringify([m, selectCommand(m), selectWorkers(m), selectMap(m), selectMonitor(m), selectTimeline(m), selectReviews(m), traceBlocking(m, "w1")]);
    };
    expect(run()).toBe(run());
    for (const spy of spies) expect(spy).not.toHaveBeenCalled();
  } finally {
    vi.restoreAllMocks();
  }
});
