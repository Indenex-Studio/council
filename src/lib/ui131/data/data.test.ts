import { describe, expect, it, vi } from "vitest";
import type { DashTask, Decision, DispatchHold, Item, OrchestrationDashboard, ProjectChat, Thread, ThreadView, Visual, WorkerRow } from "../../api.svelte";
import type { View } from "../../state.svelte";
import { workerStatus } from "../../projects.svelte";
import { activityOf, deviceOf, NOT_REQUESTED, RECOVERY_EXPIRED, UNWATCHED } from "./evidence";
import HOLDS_RS from "../../../../src-tauri/src/optimization/holds.rs?raw";
import CLAUDE_CLOUD_RS from "../../../../src-tauri/src/projects/claude_cloud.rs?raw";
import PROJECTS_MOD_RS from "../../../../src-tauri/src/projects/mod.rs?raw";
import SCHEMA_RS from "../../../../src-tauri/src/store/schema.rs?raw";
import PROJECTS_RS from "../../../../src-tauri/src/store/projects.rs?raw";
import {
  attention, buildProjectModel, counts, DASHBOARD_FRESH_MS, selectCommand, selectMap, selectMonitor, selectReview, selectReviews,
  selectTimeline, selectWorkers, signoffSha, traceBlocking, type ModelInput,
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
              cloud_monitor: { state, passive, disconnected, stream_generation, since: NOW - 60_000, last_event, last_activity: null, activity: null, last_busy: last_event, last_check: null, transport_error: null, warned: false },
              cloud_status: provider_status && { connectivity: provider_status === "live" ? "confirmed" : "unknown", provider_status, passive_reconciliation: "unsupported", provider_progress_age_minutes: null, inactivity_age_minutes: null, busy_age_minutes: null },
            });
            const label = workerStatus(t, NOW)!.label, got = activityOf(t, true, NOW);
            expect(got.state === "running", JSON.stringify(t)).toBe(label === "Live stream");
            expect(got.reason === "saved_history").toBe(label === "Saved history");
            if (/unknown|Busy|Connecting|Starting/.test(label)) expect(got.state, label).toBe("unconfirmed");
            // The label is the local status. A failed launcher doesn't show how the task ended.
            if (label === "Failed") expect(got.state, state).toBe(state === "completed" || state === "failed" ? "not_running" : "unconfirmed");
            if (/^(Idle|Done)$/.test(label)) expect(got.state, label).toBe("not_running");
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
    expect(blocking("w5")).toEqual({ kind: "unknown", reason: "queue_reason_unknown", workers: [] });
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
    expect(m.workerById.get("w2")!.blocking!.reason).toBe("queue_reason_unknown");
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
    const m = build({ workers: [row(thread("w1", { status: "failed", cloud: true }))], holds: { rows: [hold("w1"), hold("old", { worker_generation: null })], complete: true } });
    expect(m.workers[0]).toMatchObject({ hold: { state: "held", phase: "uncertain", ownerCanClear: true, currentGeneration: true, record: { revision: A } }, blocking: { kind: "you", reason: "hold" } });
    expect(m.unmatchedHolds.map(h => h.hold.id)).toEqual(["old"]);
    expect(selectMonitor(m).held).toHaveLength(1);
    expect(attention(m).filter(a => a.kind === "hold").map(a => a.workerId).sort()).toEqual([null, "w1"].sort());
  });

  it("tells no hold from an unknown one", () => {
    const state = (phase: string | null, holds?: ModelInput["holds"]) => one({ dashboard: board([task("w1", { status: "failed", stage: "failed", cloud: true, queue_phase: phase })]), holds }).hold.state;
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
    expect(evidence([verdict(A, true, { status: "failed" })]).latest!.outcome).toBe("unknown");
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
    expect(e).toMatchObject({ binding: "unknown", complete: false, askedSince: null, latest: { source: "dashboard", revision: null, recordedCommit: B, outcome: "failed" } });
    expect(e.history).toHaveLength(2);
    // The dashboard skips invalidated verdicts, so its older one never replaces them.
    const old = evidence([verdict(B, true, { status: "stale" })], {}, { dashboard: board([task("w1", { latest_review: { ...latest_review, at: NOW - 60_000 } })]) });
    expect(old.latest!.outcome).toBe("stale");
  });

  it("tells a waiting, expired, missing and unneeded sign-off apart", () => {
    const signoff = (decisions: Decision[], t: Partial<Thread> = { visual: true }) => evidence([], t, { decisions }).signoff;
    const request = (id: string, over: Partial<Decision> = {}) => decision(id, { signoff_for: "w1", signoff_sha: A, answer: "Approve", ...over });
    expect(signoff([request("d1"), request("d2", { ts: NOW - 100, answer: null, signoff_sha: B })])).toMatchObject({ state: "pending", decisionId: "d2", revision: B });
    expect(signoff([request("d1", { answer: "Expired visual request. No approval granted. Share the current visuals and request sign-off again." })]).state).toBe("expired");
    expect([signoff([]).state, signoff([], { visual: false }).state]).toEqual(["missing", "not_required"]);
  });

  describe("R1: a sign-off needs its decision, commit and images to agree", () => {
    const data = { approved: true, concept_only: false, commit: A, branch: "claude/w1", decision: "d1", images: ["v1", "v2"] };
    const image = (id: string, over: Partial<Visual> = {}) => ({ id, project_id: "P", thread_id: "w1", kind: "progress", status: "approved", created_at: NOW, ...over }) as Visual;
    const request = (over: Partial<Decision> = {}) => decision("d1", { signoff_for: "w1", signoff_sha: A, answer: "Approve", images: ["v1", "v2"], ...over });
    const signoff = (o: { data?: object; status?: string; decisions?: Decision[]; visuals?: Visual[]; commit?: string } = {}) =>
      evidence([verdict(o.commit ?? A, true), item("w1", "signoff", { status: o.status ?? "approved", data: { ...data, ...o.data } })], { visual: true },
        { decisions: o.decisions ?? [request()], visuals: o.visuals ?? [image("v1", { kind: "final" }), image("v2")] }).signoff;

    it("reports an approval only when everything matches", () => {
      expect(signoff()).toMatchObject({ state: "approved", revision: A, matchesReview: true, images: [{ id: "v1", kind: "final", status: "approved" }, { id: "v2" }] });
      expect(signoff({ commit: B }).matchesReview).toBe(false);
    });

    it.each<[string, Parameters<typeof signoff>[0]]>([
      ["the decision requested changes", { decisions: [request({ answer: "Request changes" })] }],
      ["the decision was about a concept", { decisions: [request({ concept_only: true, signoff_sha: null })] }],
      ["the decision named other images", { decisions: [request({ images: ["v1"] })] }],
      ["the decision named them in another order", { decisions: [request({ images: ["v2", "v1"] })] }],
      ["the decision named another commit", { decisions: [request({ signoff_sha: B })] }],
      ["the decision named no commit", { decisions: [request({ signoff_sha: null })] }],
      ["another decision is the latest", { decisions: [request(), request({ id: "d2", ts: NOW - 100 })] }],
      ["two decisions are the latest", { decisions: [request(), request({ id: "d2" })] }],
      ["the decision isn't loaded", { decisions: [] }],
      ["the entry isn't an approval", { data: { approved: false } }],
      ["the entry names a short commit", { data: { commit: "abc" }, decisions: [request({ signoff_sha: "abc" })] }],
      ["the entry is for another branch", { data: { branch: "claude/other" } }],
      ["no image is final", { visuals: [image("v1"), image("v2")] }],
      ["an image needs changes", { visuals: [image("v1", { kind: "final" }), image("v2", { status: "changes" })] }],
      ["an image isn't loaded", { visuals: [image("v1", { kind: "final" })] }],
      ["an image is another worker's", { visuals: [image("v1", { kind: "final" }), image("v2", { thread_id: "w2" })] }],
      ["there are no images", { data: { images: [] }, decisions: [request({ images: [] })] }],
      ["changes were noted for an approval", { status: "changes", data: { approved: false } }],
    ])("is unknown, without a commit, when %s", (_, o) => {
      expect(signoff(o)).toMatchObject({ state: "unknown", revision: null, matchesReview: null });
    });

    it("keeps requested changes and concept approvals as what they are", () => {
      expect(signoff({ status: "changes", data: { approved: false }, decisions: [request({ answer: "Make it blue" })] })).toMatchObject({ state: "changes_requested", revision: A });
      const concept = { data: { concept_only: true, commit: null }, decisions: [request({ concept_only: true, signoff_sha: null })] };
      expect(signoff({ ...concept, visuals: [image("v1", { kind: "concept" }), image("v2", { kind: "concept" })] })).toMatchObject({ state: "concept_only", revision: null });
      expect(signoff(concept).state).toBe("unknown");
    });
  });

  it("R2: takes no evidence from another conversation's entries", () => {
    const foreign = [verdict(A, true, { id: "theirs", thread_id: "x1", text: "SECRET" }), published(A, { thread_id: "x1" }),
      item("x1", "assistant", { created_at: NOW }), item("x1", "approval", { status: "open", text: "SECRET" }), item("x1", "signoff", { status: "approved", data: { approved: true, commit: A } })];
    const t = thread("w1", { status: "waiting_for_you", pr_url: PR });
    const m = build({ views: [view(t, foreign)], decisions: [] }), w = m.workers[0];
    expect([m.events, m.openApprovals, w.lastConfirmedEvent, w.review.publication, w.review.binding, w.review.signoff.state]).toEqual([[], [], null, null, "none", "not_required"]);
    expect(m.issues.map(i => [i.code, i.workerId])).toEqual([["foreign_item", "w1"]]);
    // A foreign entry can't outdate or complete this worker's own verdict either.
    const own = verdict(B, true, { id: "ours" });
    expect(evidence([own, ...foreign])).toMatchObject({ binding: "unconfirmed", latest: { revision: B }, history: { length: 1 }, askedSince: false });
    // The worker list says whose worker it is.
    const mixed = build({ workers: [row(thread("w1", { project_id: "X" }))], dashboard: board([task("w1", { title: "SECRET" })]) });
    expect([mixed.workers, mixed.issues.map(i => i.code)]).toEqual([[], ["foreign_snapshot"]]);
  });

  it("R3: gives Review and Timeline the same commit, or none", () => {
    const revisions = (items: Item[], over: Partial<ModelInput> = {}) => {
      const m = build({ views: [view(thread("w1", { status: "idle", pr_url: PR }), items)], ...over });
      return [selectReview(m, "w1")!.evidence.latest!.revision, selectTimeline(m, { kinds: ["review"] }).events[0].revision];
    };
    expect(revisions([verdict(A, true)])).toEqual([A, A]);
    expect(revisions([verdict(A, true, {}, { expected_sha: B })])).toEqual([null, null]);
    expect(revisions([verdict(A, true, {}, { expected_sha: undefined })])).toEqual([null, null]);
    const latest_review = { passed: true, commit: A, summary: "", by_thread: null, at: NOW - 100 };
    expect(revisions([], { dashboard: board([task("w1", { status: "idle", stage: "verified", latest_review })]) })).toEqual([null, null]);
    const m = build({ views: [view(thread("w1"), [item("w1", "signoff", { status: "approved", data: { approved: true, commit: A, branch: "claude/w1", decision: "gone" } })])] });
    expect([m.workers[0].review.signoff.revision, selectTimeline(m).events[0].revision]).toEqual([null, null]);
  });

  it("R3: checks publication against the newest branch and pull request", () => {
    const items = [verdict(A, true), published(A)];
    const at = (over: Partial<DashTask>) => {
      const m = build({ views: [view(thread("w1", { status: "idle", pr_url: PR }), items)], dashboard: board([task("w1", { status: "idle", stage: "verified", pr_url: PR, latest_review: { passed: true, commit: A, summary: "Good", by_thread: null, at: items[0].created_at }, ...over })]) });
      return [m.workers[0].review.binding, m.workers[0].branch, m.workers[0].prUrl, m.issues.map(i => i.code)];
    };
    expect(at({})).toEqual(["published", "claude/w1", PR, []]);
    expect(at({ updated_at: NOW - 100, branch: "claude/new" })).toEqual(["stale", "claude/new", PR, []]);
    expect(at({ updated_at: NOW - 100, pr_url: PR + "1" })).toEqual(["unconfirmed", "claude/w1", PR + "1", []]);
    expect(at({ updated_at: NOW - 60_000, branch: "claude/old", pr_url: null })).toEqual(["published", "claude/w1", PR, []]);
    expect(at({ branch: "claude/new" })).toEqual(["unknown", null, null, ["record_conflict"]]);
    // Started again after this conversation was read: what it was asked isn't known.
    expect(evidence(items, {}, { workers: [row(thread("w1", { generation: 2, pr_url: PR }))] })).toMatchObject({ binding: "unconfirmed", askedSince: null });
  });
});

describe("R4: cloud streams and launches", () => {
  const MIN = 60_000;
  const cloud = (monitor: Partial<NonNullable<Thread["cloud_monitor"]>> = {}, over: Partial<Thread> = {}): Thread => thread("w1", {
    cloud: true, backend: "codex", session_id: "s", worktree_path: null,
    cloud_monitor: { state: "live", stream_generation: 1, passive: false, disconnected: false, since: NOW - 60 * MIN, last_event: NOW - MIN, last_activity: NOW - MIN, activity: null, last_busy: null, last_check: null, transport_error: null, warned: false, ...monitor },
    cloud_status: { connectivity: "confirmed", provider_status: "live", passive_reconciliation: "unsupported", provider_progress_age_minutes: 1, inactivity_age_minutes: 1, busy_age_minutes: null }, ...over,
  });
  const lost = (monitor: Parameters<typeof cloud>[0] = {}, over: Partial<Thread> = {}) => cloud({ state: "unknown", stream_generation: null, disconnected: true, ...monitor },
    { cloud_status: { connectivity: "unknown", provider_status: "unknown", passive_reconciliation: "unsupported", provider_progress_age_minutes: 1, inactivity_age_minutes: 1, busy_age_minutes: null }, ...over });
  const both = (inList: Thread, open: Thread) => one({ workers: [row(inList)], views: [view(open)] }).activity.state;

  it("never lets a cached live stream hide a disconnect", () => {
    expect(both(cloud(), cloud())).toBe("running");
    expect([both(lost(), cloud()), both(cloud(), lost())]).toEqual(["unconfirmed", "unconfirmed"]);
    // Monitor writes don't move `updated_at`, and a disconnect can carry its own time.
    const later = lost({ transport_error: NOW - 1_000 });
    expect([both(later, cloud()), both(cloud(), later)]).toEqual(["unconfirmed", "unconfirmed"]);
    expect(both(lost({}, { updated_at: NOW - 100 }), cloud({ last_event: NOW - 200 }))).toBe("unconfirmed");
    // Connected again: the stream has shown something since.
    expect(both(lost(), cloud({ last_event: NOW - 1_000 }))).toBe("running");
  });

  it("stops confirming a stream after 45 quiet minutes, whatever the saved verdict says", () => {
    const at = (ms: number, monitor: Parameters<typeof cloud>[0] = {}) => activityOf(cloud({ last_event: NOW - ms, last_activity: NOW - ms, ...monitor }), true, NOW);
    expect(at(45 * MIN - 1).state).toBe("running");
    expect(at(45 * MIN)).toEqual({ state: "unconfirmed", reason: "stream_stale" });
    expect(at(45 * MIN, { last_event: NOW - 1 }).state, "a stream without progress").toBe("unconfirmed");
    expect(at(45 * MIN, { last_activity: NOW - 1 }).state).toBe("unconfirmed");
    expect(at(MIN, { last_activity: null, since: NOW - 46 * MIN }).state).toBe("unconfirmed");
    // Snapshots from before `cloud_status` have the same limit.
    expect(activityOf({ ...cloud({ stream_generation: undefined, last_event: NOW - 46 * MIN, last_activity: NOW - 46 * MIN }), cloud_status: undefined }, true, NOW).state).toBe("unconfirmed");
  });

  it("knows a refused launch that went back to the queue as run 0", () => {
    const failed = cloud({}, { generation: 1, status: "failed", session_id: null, cloud_monitor: null, cloud_status: null });
    const queued = { ...failed, generation: 0, status: "queued" as const, updated_at: NOW - 5_000 };
    for (const input of [{ workers: [row(queued)], views: [view(failed)] }, { workers: [row(failed)], views: [view(queued)] }, { workers: [row(queued), row(failed)] }]) {
      expect(one(input)).toMatchObject({ status: "queued", generation: 0, activity: { reason: "queued" } });
    }
    expect(one({ workers: [row({ ...queued, updated_at: failed.updated_at })], views: [view(failed)] }).status).toBe("queued");
    // An older run 0, a run with a session and a local worker keep the ordinary order.
    expect(one({ workers: [row({ ...queued, updated_at: NOW - 50_000 })], views: [view(failed)] }).status).toBe("failed");
    expect(one({ workers: [row(queued)], views: [view({ ...failed, session_id: "s" })] }).status).toBe("failed");
    expect(one({ workers: [row({ ...queued, cloud: false })], views: [view({ ...failed, cloud: false })] }).status).toBe("failed");
    // Sent again as run 1, later than the failure.
    expect(one({ workers: [row({ ...failed, status: "starting", updated_at: NOW - 100 })], views: [view(queued)] }).status).toBe("starting");
  });
});

describe("R5: approval requests", () => {
  const ask = (id: string) => item(id, "approval", { id: "ask-" + id, status: "open", text: "Run it" });
  const waiting = (over: Partial<Thread> = {}) => thread("w1", { status: "waiting_for_you", ...over });
  const shown = (input: Partial<ModelInput>) => { const m = build(input); return [m.openApprovals.map(a => a.itemId), attention(m).map(a => a.kind)]; };

  it("come only from the run that waits now", () => {
    const old = view(waiting(), [ask("w1")]);
    expect(shown({ workers: [row(waiting())], views: [old] })).toEqual([["ask-w1"], ["approval"]]);
    // The newer run waits too, for something that isn't loaded.
    expect(shown({ workers: [row(waiting({ generation: 2 }))], views: [old] })).toEqual([[], ["answer"]]);
    expect(shown({ workers: [row(waiting({ account_id: "other", updated_at: NOW - 100 }))], views: [old] })).toEqual([[], ["answer"]]);
    expect(shown({ workers: [row(waiting(), { running: false })], views: [old] })).toEqual([[], ["answer"]]);
    expect(shown({ workers: [row(waiting({ status: "working", updated_at: NOW - 100 }))], views: [old] })).toEqual([[], []]);
    expect(shown({ views: [old], connected: false })).toEqual([[], ["answer"]]);
    expect(shown({ views: [view(waiting({ generation: undefined }), [ask("w1")])] })[0]).toEqual([]);
  });

  it("include the coordinator's and the chat reviewer's", () => {
    const seat = (id: string, kind: Thread["kind"], over: Partial<Thread> = {}) => thread(id, { kind, status: "waiting_for_you", ...over });
    const both = { coordinator: seat("C", "coordinator"), reviewer: seat("R", "reviewer"), coordinator_running: true, reviewer_running: true, items: [ask("C"), ask("R")] };
    const m = build({ chat: chat(both) });
    expect(attention(m).map(a => [a.kind, a.workerId, a.link.itemId, a.link.view.kind])).toEqual([["approval", null, "ask-C", "project"], ["approval", null, "ask-R", "project"]]);
    expect(m.openApprovals.map(a => a.threadId)).toEqual(["C", "R"]);
    expect(shown({ chat: chat({ ...both, coordinator_running: false, reviewer: seat("R", "reviewer", { status: "idle" }) }) })).toEqual([[], ["answer"]]);
    expect(shown({ chat: chat({ ...both, items: [] }) })).toEqual([[], ["answer", "answer"]]);
  });
});

describe("R6: a parent marked done with an unsettled launch", () => {
  const parent = (over: Partial<DashTask> = {}) => task("w1", { status: "done", stage: "done", cloud: true, ...over });
  const child = task("w2", { stage: "ready", dependencies: ["w1"], ready_since: NOW - 9_000 });

  it("keeps its child waiting and stays at the end of the trace", () => {
    for (const input of [
      { dashboard: board([parent(), child]), holds: { rows: [hold("w1")], complete: true } },
      { dashboard: board([parent({ queue_phase: "launch_unknown" }), child]) },
    ]) {
      const m = build(input), [w1, w2] = m.workers;
      // Without the holds list nothing shows that the user can clear it.
      const blocking = { kind: input.holds ? "you" : "unknown", reason: "hold" };
      expect(w1).toMatchObject({ hold: { state: "held" }, blocking, stage: { value: "done", current: false } });
      expect(w2).toMatchObject({ dependencies: [{ id: "w1", state: "open" }], blocking: { kind: "worker", reason: "dependencies", workers: ["w1"] }, stage: { value: "ready", current: false }, readySince: null });
      expect(traceBlocking(m, "w2").roots).toMatchObject([{ workerId: "w1", path: ["w2", "w1"], blocking }]);
      expect(selectMap(m).edges).toEqual([{ from: "w1", to: "w2", kind: "dependency", state: "open" }]);
      expect(attention(m).map(a => [a.kind, a.workerId])).toEqual([["hold", "w1"]]);
    }
  });

  it("follows the queue as completion.rs does", () => {
    const state = (queue_phase: string | null, over: Partial<ModelInput> = {}) => one({ dashboard: board([parent({ queue_phase }), child]), ...over }, "w2");
    for (const phase of [null, "done"]) expect(state(phase)).toMatchObject({ dependencies: [{ state: "done" }], blocking: { reason: "queue_reason_unknown" }, stage: { current: true }, readySince: NOW - 9_000 });
    for (const phase of ["queued", "unsent", "uncertain", "running", "launch_unknown", "worker_missing", "worker_died"]) {
      expect(state(phase).dependencies, phase).toMatchObject([{ state: "open" }]);
    }
    expect(one({ dashboard: board([parent({ queue_phase: "running" }), child]) }).blocking).toEqual({ kind: "unassigned", reason: "result_unverified", workers: [] });
    // The phase was read before the worker was marked done, so it may have moved since.
    expect(state("running", { workers: [row(thread("w1", { status: "done", updated_at: NOW - 100 }))], dashboard: board([parent({ status: "working", stage: "running", queue_phase: "running" }), child]) }))
      .toMatchObject({ dependencies: [{ state: "unknown" }], blocking: { kind: "unknown", reason: "dependency_unknown" }, stage: { current: false } });
  });

  it("drops a stage that its parents contradict", () => {
    const stage = (parentStatus: string, value: DashTask["stage"]) => one({ dashboard: board([parent({ status: parentStatus, stage: "running" }), { ...child, stage: value }]) }, "w2").stage;
    expect(stage("done", "blocked")).toEqual({ value: "blocked", current: false });
    expect(stage("idle", "blocked")).toEqual({ value: "blocked", current: true });
    expect(stage("idle", "ready")).toEqual({ value: "ready", current: false });
  });
});

// ---- The second review's findings ----
describe("S1: stale and conflicting review evidence", () => {
  const review = (passed: boolean, at: number, over: Partial<Item> = {}, commit = A) => item("w1", "review", {
    text: passed ? "Good" : "Broken", status: passed ? "passed" : "failed", created_at: at, data: { passed, commit, expected_sha: commit, branch: "claude/w1" }, ...over });
  const dash = (passed: boolean, at: number, stage: DashTask["stage"], over: Partial<DashTask> = {}, commit = A) =>
    // Read right after the verdict that it knows.
    board([task("w1", { status: "idle", stage, latest_review: { passed, commit, summary: passed ? "Good" : "Broken", by_thread: null, at }, ...over })], { generated_at: Math.min(at + 1, NOW) });
  const shown = (items: Item[], dashboard: OrchestrationDashboard, t: Partial<Thread> = {}) => {
    const m = build({ views: [view(thread("w1", { status: "idle", ...t }), items)], dashboard }), w = m.workers[0];
    return { outcome: w.review.latest!.outcome, binding: w.review.binding, current: w.stage!.current, blocking: w.blocking?.reason ?? null, attention: attention(m).map(a => a.kind), issues: m.issues.map(i => i.code) };
  };

  it("drops a failed stage once a later review passed", () => {
    for (const stage of ["review_failed", "correcting"] as const) {
      expect(shown([review(false, NOW - 9_000), review(true, NOW - 3_000)], dash(false, NOW - 9_000, stage)), stage)
        .toEqual({ outcome: "passed", binding: "unconfirmed", current: false, blocking: "no_data", attention: [], issues: [] });
    }
    // Also for a web session, whose stage follows the verdict too.
    expect(shown([review(true, NOW - 3_000)], dash(false, NOW - 9_000, "correcting", { status: "cloud_pending", cloud: true }), { status: "cloud_pending", cloud: true })).toMatchObject({ current: false, attention: [] });
    // And a passed stage once a later one failed.
    expect(shown([review(true, NOW - 9_000), review(false, NOW - 3_000)], dash(true, NOW - 9_000, "verified"))).toMatchObject({ outcome: "failed", current: false });
  });

  it("keeps a stage that its own verdict supports", () => {
    expect(shown([review(false, NOW - 3_000)], dash(false, NOW - 3_000, "review_failed"))).toMatchObject({ outcome: "failed", current: true, blocking: "review_failed", attention: ["review_failed"] });
    expect(shown([review(true, NOW - 3_000)], dash(true, NOW - 3_000, "verified"))).toMatchObject({ outcome: "passed", current: true, blocking: null });
    expect(shown([review(false, NOW - 9_000)], dash(true, NOW - 3_000, "verified"))).toMatchObject({ outcome: "passed", current: true });
  });

  it("calls neither copy right when the same review has two outcomes", () => {
    for (const passed of [true, false]) {
      expect(shown([review(passed, NOW - 3_000)], dash(!passed, NOW - 3_000, passed ? "review_failed" : "verified")))
        .toMatchObject({ outcome: "unknown", binding: "unknown", current: false, attention: [], issues: ["review_conflict"] });
    }
    // Nothing orders a verdict dated in the future either.
    expect(shown([review(true, NOW - 3_000)], dash(false, NOW + 3_600_000, "review_failed"))).toMatchObject({ outcome: "unknown", current: false, attention: [] });
    expect(shown([review(true, NOW - 3_000)], dash(true, NOW - 3_000, "verified", {}, B)).binding).toBe("unknown");
  });

  it("reads contradicting fields as unknown, in Review and Timeline alike", () => {
    for (const i of [review(true, NOW - 3_000, { status: "failed" }), review(false, NOW - 3_000, { status: "passed" })]) {
      const m = build({ views: [view(thread("w1", { status: "idle" }), [i])], dashboard: dash(false, NOW - 3_000, "review_failed") });
      expect([m.workers[0].review.latest!.outcome, m.workers[0].review.binding, selectTimeline(m).events[0].status, attention(m)]).toEqual(["unknown", "unknown", "unknown", []]);
    }
  });

  it("does not use a review that Council invalidated for the stage", () => {
    expect(shown([review(false, NOW - 3_000, { status: "stale" })], dash(false, NOW - 3_000, "review_failed"))).toMatchObject({ outcome: "stale", current: false, attention: [] });
  });

  it("does not know what an older conversation is missing", () => {
    const items = [review(true, NOW - 9_000), item("w1", "system", { label: "Council", text: `Verified ${PR} at ${A}; marked ready for review.` })];
    const t = thread("w1", { status: "idle", pr_url: PR });
    expect(one({ workers: [row(t)], views: [view(t, items)] }).review.binding).toBe("published");
    expect(one({ workers: [row({ ...t, updated_at: NOW - 100 })], views: [view(t, items)] }).review).toMatchObject({ binding: "unconfirmed", askedSince: null });
  });
});

describe("S2: who a hold belongs to", () => {
  const ended = (over: Partial<Thread> = {}) => thread("w1", { status: "failed", cloud: true, backend: "codex", worktree_path: null, ...over });
  const board1 = (over: Partial<DashTask> = {}) => board([task("w1", { status: "failed", stage: "failed", cloud: true, backend: "codex", ...over })]);
  const listed = (over: object = {}) => ({ rows: [hold("w1", over as Partial<DispatchHold["hold"]>)], complete: true });
  const got = (input: Partial<ModelInput>) => { const w = one(input); return [w.hold.state, w.hold.state === "held" ? w.hold.ownerCanClear : null, w.blocking && `${w.blocking.kind}:${w.blocking.reason}`]; };

  it("gives the user every launch that the holds list names, whatever its phase", () => {
    for (const phase of ["uncertain", "running", "launch_unknown", "worker_missing"]) {
      expect(got({ workers: [row(ended())], holds: listed({ phase }) }), phase).toEqual(["held", true, "you:hold"]);
    }
  });

  it("leaves a lost launch that can't be acknowledged to nobody", () => {
    const none = { rows: [], complete: true };
    for (const queue_phase of ["launch_unknown", "worker_missing"]) {
      expect(got({ workers: [row(ended())], dashboard: board1({ queue_phase }), holds: none }), queue_phase).toEqual(["held", false, "unassigned:hold"]);
      expect(got({ workers: [row(ended())], dashboard: board1({ queue_phase }) }), queue_phase).toEqual(["held", null, "unknown:hold"]);
      expect(got({ workers: [row(ended({ session_id: "s" }))], dashboard: board1({ queue_phase }) }), "a session proves nothing").toEqual(["held", null, "unknown:hold"]);
      // Local or never sent: `HELD` leaves these out.
      expect(got({ dashboard: board1({ queue_phase, cloud: false }) })).toEqual(["held", false, "unassigned:hold"]);
      expect(got({ workers: [row(ended({ error: "Codex did not accept the cloud task: busy" }))], dashboard: board1({ queue_phase }) })).toEqual(["held", false, "unassigned:hold"]);
    }
    expect(got({ dashboard: board1({ queue_phase: "worker_died" }) })).toEqual(["held", false, "unassigned:hold"]);
  });

  it("does not hold a worker for an entry of another run", () => {
    for (const t of [ended({ generation: 2 }), ended({ status: "working" }), ended({ generation: 0, status: "queued" })]) {
      expect(one({ workers: [row(t)], holds: listed() }).hold).toEqual({ state: "unknown" });
    }
    // The worker's record is the older one here, or Council removed the worker.
    expect(got({ workers: [row(ended())], holds: listed({ worker_generation: 2 }) })).toEqual(["held", true, "you:hold"]);
    expect(got({ workers: [row(ended())], holds: listed({ worker_generation: null }) })).toEqual(["held", true, "you:hold"]);
    expect(one({ dashboard: board1({ status: "done", stage: "done", queue_phase: "done" }), holds: listed() }).hold.state).toBe("none");
  });

  it("takes the queue phase only from a record that nothing outdates", () => {
    const dashboard = board1({ queue_phase: "worker_died" });
    expect(one({ workers: [row(ended({ updated_at: NOW - 100 }))], dashboard }).hold.state).toBe("unknown");
    expect(one({ dashboard: board1({ queue_phase: "running" }) }).hold.state, "the list can name a running phase").toBe("unknown");
    expect(one({ dashboard: board1({ queue_phase: "running", status: "working", stage: "running" }) }).hold.state).toBe("none");
    // A live process is newer than a phase that calls its worker lost.
    expect(one({ workers: [row(thread("w1"))], dashboard: board([task("w1", { status: "working", stage: "running", queue_phase: "worker_missing" })]) }).hold.state).toBe("unknown");
  });

  it("keeps each entry once, and out of other projects' workers", () => {
    const m = build({ workers: [row(ended()), row(thread("x1", { project_id: "X" }))], holds: { rows: [hold("w1", { row: 2, attempt: 2 }), hold("w1"), hold("gone"), hold("gone"), hold("x1")], complete: true } });
    expect(m.workers[0].hold).toMatchObject({ record: { attempt: 2 } });
    expect(m.unmatchedHolds.map(h => h.hold.id)).toEqual(["gone"]);
    expect(m.issues.map(i => i.code)).toEqual(["foreign_snapshot"]);
  });

  it("does not call a parent settled when its reservation may have been given up", () => {
    const state = (t: Partial<Thread>) => one({ workers: [row(ended({ status: "done", ...t }))], dashboard: board([task("w1", { status: "done", stage: "done", cloud: true, backend: "codex" }), task("w2", { dependencies: ["w1"] })]) }, "w2").dependencies![0].state;
    expect([state({}), state({ session_id: "s" })]).toEqual(["unknown", "done"]);
  });
});

describe("S3: evidence of an earlier runner", () => {
  const later = (over: Partial<DashTask>) => board([task("w1", { status: "working", stage: "running", started_at: NOW - 60_000, updated_at: NOW - 100, ...over })]);

  it("ends with a switch to another provider, model or start", () => {
    const worker = { workers: [row(thread("w1", { model: "m1" }))] };
    expect(one({ ...worker, dashboard: later({ model: "m1" }) }).activity.state).toBe("running");
    for (const over of [{ backend: "codex" as const }, { cloud: true }, { model: "m2" }, { started_at: NOW - 200 }]) {
      expect(one({ ...worker, dashboard: later({ model: "m1", ...over }) }), JSON.stringify(over)).toMatchObject({ activity: { state: "unconfirmed" }, accountName: null, generation: null });
    }
    expect(one({ ...worker, dashboard: later({ backend: "codex", model: "m2", cloud: true }) })).toMatchObject({ backend: "codex", model: "m2", device: { kind: "cloud", provider: "codex" } });
  });

  it("is a conflict at the same time, and history when it is older", () => {
    const at = (updated_at: number) => one({ workers: [row(thread("w1"))], dashboard: later({ backend: "codex", updated_at }) });
    expect(at(NOW - 10_000)).toMatchObject({ statusConflict: true, activity: { state: "unconfirmed", reason: "sources_disagree" } });
    expect(at(NOW - 50_000)).toMatchObject({ backend: "claude", activity: { state: "running" }, stage: { current: false } });
  });

  it("never mixes two runners' records", () => {
    for (const over of [{ backend: "codex" as const }, { account_id: "other" }]) {
      expect(one({ workers: [row(thread("w1"))], views: [view(thread("w1", over))] }).activity, JSON.stringify(over)).toEqual({ state: "unconfirmed", reason: "sources_disagree" });
    }
    // A stream of the earlier provider says nothing about the later one.
    const codex = thread("w1", { cloud: true, backend: "codex", session_id: "s", generation: undefined,
      cloud_monitor: { state: "live", passive: false, disconnected: false, since: NOW - 60_000, last_event: NOW - 100, last_activity: NOW - 100, activity: null, last_busy: null, last_check: null, transport_error: null, warned: false } });
    expect(one({ workers: [row(codex)] }).activity.state).toBe("running");
    expect(one({ workers: [row({ ...codex, backend: "claude", cloud_monitor: null, updated_at: NOW - 50 })], views: [view(codex)] })).toMatchObject({ backend: "claude", activity: { state: "unconfirmed" }, lastConfirmedEvent: null });
  });

  it("stays unconfirmed after Council gave up on a Codex recovery", () => {
    const error = "Local monitor stopped after 30 seconds. Remote Codex state unknown. The task may still be running. Check chatgpt.com/codex.";
    const cloud_status = { connectivity: "unknown", provider_status: "unknown", passive_reconciliation: "unsupported", recovery: "timed_out", provider_progress_age_minutes: null, inactivity_age_minutes: null, busy_age_minutes: null } as Thread["cloud_status"];
    const cloud_monitor: Thread["cloud_monitor"] = { state: "unknown", passive: true, disconnected: true, stream_generation: null, since: NOW - 60_000, last_event: null, last_activity: null, activity: null, last_busy: null, last_check: null, transport_error: null, warned: false };
    const stopped = thread("w1", { status: "stopped", cloud: true, backend: "codex", session_id: "s", error, cloud_status, cloud_monitor });
    const unconfirmed = { state: "unconfirmed", reason: "recovery_timed_out" };
    expect(one({ workers: [row(stopped, { running: false })] }).activity).toEqual(unconfirmed);
    expect(one({ workers: [row({ ...stopped, error: null })] }).activity).toEqual(unconfirmed);
    const t = { status: "stopped", stage: "stopped" as const, cloud: true, backend: "codex" as const, error, updated_at: NOW - 100 };
    expect(one({ dashboard: board([task("w1", t)]) }).activity).toEqual(unconfirmed);
    expect(one({ workers: [row({ ...stopped, status: "working", error: null, cloud_status: undefined, cloud_monitor: null })], dashboard: board([task("w1", t)]) }).activity).toEqual(unconfirmed);
    expect(counts(build({ workers: [row(stopped)] })).unconfirmed).toBe(1);
    // A task whose end was seen.
    expect(one({ workers: [row({ ...stopped, cloud_monitor: { ...cloud_monitor!, state: "completed" } })] }).activity.state).toBe("not_running");
  });
});

describe("S4: stale approvals and repeated requests", () => {
  const ask = (thread_id: string, over: Partial<Item> = {}) => item(thread_id, "approval", { id: "ask-" + thread_id, status: "open", text: "Run it", ...over });
  const waiting = (over: Partial<Thread> = {}) => thread("w1", { status: "waiting_for_you", ...over });
  const kinds = (input: Partial<ModelInput>) => attention(build(input)).map(a => a.kind);

  it("drops a card once a later record of the same run exists", () => {
    const old = view(waiting(), [ask("w1")]);
    expect(kinds({ workers: [row(waiting({ updated_at: NOW - 100 }))], views: [old] })).toEqual(["answer"]);
    expect(kinds({ views: [old], dashboard: board([task("w1", { status: "waiting_for_you", stage: "needs_you", updated_at: NOW - 100 })]) })).toEqual(["answer"]);
    expect(kinds({ workers: [row(waiting({ updated_at: NOW - 50_000 }))], views: [old] })).toEqual(["approval"]);
  });

  it("drops a seat's card once the dashboard has a later record", () => {
    const c = chat({ coordinator: thread("C", { kind: "coordinator", status: "waiting_for_you" }), items: [ask("C")] });
    const seats = (status: string, updated_at: number, backend: "claude" | "codex" = "claude") => board([], { seats: [{ kind: "coordinator", status, backend, updated_at }] });
    expect(kinds({ chat: c, dashboard: seats("waiting_for_you", NOW - 10_000) })).toEqual(["approval"]);
    expect(kinds({ chat: c, dashboard: seats("waiting_for_you", NOW - 100) })).toEqual(["answer"]);
    expect(kinds({ chat: c, dashboard: seats("idle", NOW - 100) })).toEqual([]);
    expect(kinds({ chat: c, dashboard: seats("idle", NOW - 50_000) })).toEqual(["approval"]);
    expect(build({ chat: c, dashboard: seats("idle", NOW - 10_000) }).coordinator!.activity.reason).toBe("sources_disagree");
    expect(build({ chat: chat(), dashboard: seats("working", NOW - 100, "codex") }).coordinator).toMatchObject({ backend: "codex", activity: { state: "unconfirmed" } });
  });

  it("lists each request once", () => {
    expect(kinds({ views: [view(waiting(), [ask("w1"), ask("w1")])] })).toEqual(["approval"]);
    expect(kinds({ views: [view(waiting(), [ask("w1"), ask("w1", { status: "allowed" })])] })).toEqual(["answer"]);
    // The question it waits on is the request. "Waits for you" would be the same thing again.
    expect(kinds({ workers: [row(waiting())], decisions: [decision("d", { thread_id: "w1" })] })).toEqual(["decision"]);
    expect(kinds({ chat: chat({ coordinator: thread("C", { kind: "coordinator", status: "waiting_for_you" }) }), decisions: [decision("d")] })).toEqual(["decision"]);
    expect(kinds({ workers: [row(waiting())], decisions: [decision("d")] })).toEqual(["decision", "answer"]);
    // Without the chat the seat has no id, but a question from outside the workers is a seat's.
    const seats = [{ kind: "coordinator", status: "waiting_for_you", backend: "claude" as const, updated_at: NOW - 100 }];
    expect(kinds({ dashboard: board([], { seats }), decisions: [decision("d")] })).toEqual(["decision"]);
    expect(kinds({ dashboard: board([], { seats }) })).toEqual(["answer"]);
    const held = { workers: [row(thread("w1", { status: "failed", cloud: true }))], holds: { rows: [hold("w1"), hold("w1"), hold("gone"), hold("gone")], complete: true } };
    expect(attention(build(held)).map(a => a.key)).toEqual(["hold:w1", "hold:gone"]);
  });

  it("asks only for the latest sign-off of a worker", () => {
    const m = build({ workers: [row(thread("w1", { status: "idle" }))], decisions: [decision("old", { signoff_for: "w1", signoff_sha: A, ts: NOW - 9_000 }), decision("new", { signoff_for: "w1", signoff_sha: B })] });
    expect(attention(m).map(a => a.key)).toEqual(["signoff:new"]);
    expect(m.decisions.map(d => [d.id, d.open, d.superseded])).toEqual([["new", true, false], ["old", true, true]]);
  });
});

describe("S5: why a queued worker waits", () => {
  const reason = (free_slots: number, over: Partial<DashTask> = {}, dash: Partial<OrchestrationDashboard> = {}) => {
    const b = board([task("w1", over)], dash);
    return one({ dashboard: { ...b, summary: { ...b.summary, free_slots } } }).blocking;
  };
  it("names the slots only when a fresh dashboard shows them full", () => {
    const unknown = { kind: "unknown", reason: "queue_reason_unknown", workers: [] };
    expect(reason(0)).toEqual({ kind: "council", reason: "waiting_for_slot", workers: [] });
    expect(reason(1)).toEqual(unknown);
    expect(reason(0, { cloud: true })).toEqual(unknown);
    expect(reason(0, {}, { generated_at: NOW - 60_000 })).toEqual(unknown);
  });
});

describe("S6: the commit of a sign-off", () => {
  it("follows check_request", () => {
    const long = "c".repeat(64);
    expect([A, A.toUpperCase(), long].map(signoffSha)).toEqual([A, A.toUpperCase(), long]);
    expect(["0".repeat(40), "0".repeat(64), "a".repeat(41), "a".repeat(63), "g".repeat(40), "", null, undefined, 7].map(signoffSha).every(v => v === null)).toBe(true);
    for (const sha of [long, A.toUpperCase(), "0".repeat(40)]) {
      const m = build({
        views: [view(thread("w1", { status: "idle", visual: true }), [item("w1", "signoff", { status: "approved", data: { approved: true, concept_only: false, commit: sha, branch: "claude/w1", decision: "d", images: ["v"] } })])],
        decisions: [decision("d", { signoff_for: "w1", signoff_sha: sha, answer: "Approve", images: ["v"] })],
        visuals: [{ id: "v", project_id: "P", thread_id: "w1", kind: "final", status: "approved", created_at: NOW } as Visual],
      });
      const zero = sha.startsWith("0"), expected = zero ? null : sha;
      expect(m.workers[0].review.signoff).toMatchObject({ state: zero ? "unknown" : "approved", revision: expected });
      expect(m.decisions[0].revision).toBe(expected);
      expect(selectTimeline(m, { kinds: ["signoff", "decision"] }).events.map(e => e.revision)).toEqual([expected, expected]);
    }
    const pending = build({ workers: [row(thread("w1"))], decisions: [decision("d", { signoff_for: "w1", signoff_sha: long })] });
    expect(pending.workers[0].review.signoff).toMatchObject({ state: "pending", revision: long });
  });
});

// ---- The third review's findings ----
describe("T1: a cached conversation never brings back an invalidated review", () => {
  const passed = (over: Partial<Item> = {}) => item("w1", "review", { id: "r1", text: "Good", status: "passed", created_at: NOW - 5_000, data: { passed: true, commit: A, expected_sha: A, branch: "claude/w1" }, ...over });
  const published = item("w1", "system", { label: "Council", text: `Verified ${PR} at ${A}; marked ready for review.` });
  const t = thread("w1", { status: "idle", pr_url: PR });
  const got = (over: Partial<ModelInput>) => {
    const m = build({ views: [view(t, [passed(), published])], ...over }), e = m.workers[0].review;
    return [e.latest!.outcome, e.binding, selectTimeline(m, { kinds: ["review"] }).events[0].status];
  };
  const dash = (latest_review: DashTask["latest_review"], generated_at = NOW - 1_000) =>
    board([task("w1", { status: "idle", stage: latest_review ? "verified" : "awaiting_review", pr_url: PR, latest_review })], { generated_at });
  const v = (at: number, commit = A) => ({ passed: true, commit, summary: "Good", by_thread: null, at });

  it("when a later dashboard no longer lists it", () => {
    expect(got({})).toEqual(["passed", "published", "passed"]);
    expect(got({ dashboard: dash(v(NOW - 5_000)) })).toEqual(["passed", "published", "passed"]);
    expect(got({ dashboard: dash(null) })).toEqual(["stale", "stale", "stale"]);
    expect(got({ dashboard: dash(v(NOW - 9_000, B)) }), "only an older one is left").toEqual(["stale", "stale", "stale"]);
    // That holds for an old snapshot too: an invalidated review never counts again.
    expect(got({ dashboard: dash(null), connected: false })[0]).toBe("stale");
    // This one was read before the review.
    expect(got({ dashboard: dash(null, NOW - 6_000) })[0]).toBe("passed");
  });

  it("when another loaded copy shows it as invalidated", () => {
    const old = view(t, [passed(), published]);
    for (const dead of [passed({ status: "stale" }), passed({ data: { ...passed().data, invalidated: true } })]) {
      for (const views of [[old, view(t, [dead])], [view(t, [dead]), old]]) expect(got({ views })[0]).toBe("stale");
    }
  });
});

describe("T2: dashboard review stages beside newer verdicts and reviewers", () => {
  const check = (stage: DashTask["stage"], reviewer: Partial<Thread> | null, o: { verdict?: boolean; status?: string } = {}) => {
    const status = o.status ?? "idle", latest_review = o.verdict === undefined ? null : { passed: o.verdict, commit: A, summary: "", by_thread: null, at: NOW - 9_000 };
    const m = build({
      workers: reviewer ? [row(thread("w2", { profile: "read_only", updated_at: NOW - 100, ...reviewer }), { review_of: "w1" })] : [],
      dashboard: board([task("w1", { status, stage, latest_review, cloud: status === "cloud_pending" }), task("w2", { status: "working", stage: "reviewing", review_of: "w1" })]),
    });
    const w = m.workerById.get("w1")!;
    return [w.stage!.current, w.blocking?.reason ?? null];
  };

  it("drops a review that no reviewer is on any more", () => {
    expect(check("in_review", null)).toEqual([true, "in_review"]);
    expect(check("in_review", { status: "working" })).toEqual([true, "in_review"]);
    for (const status of ["idle", "done", "failed", "stopped"] as const) expect(check("in_review", { status }), status).toEqual([false, "no_data"]);
  });

  it("drops a stage without a reviewer once one is on it", () => {
    for (const stage of ["awaiting_review", "unreviewed", "finished"] as const) {
      expect(check(stage, { status: "working" }), stage).toEqual([false, "no_data"]);
      expect(check(stage, { status: "stopped" })[0], stage).toBe(true);
    }
    expect(check("verified", { status: "working" }, { verdict: true })[0]).toBe(false);
    expect(check("running", { status: "working" }, { status: "cloud_pending" })[0]).toBe(false);
    // A failed verdict outranks an active reviewer.
    expect(check("correcting", { status: "working" }, { verdict: false })).toEqual([true, "correcting"]);
  });

  it("drops a stage that its verdict contradicts", () => {
    expect(check("awaiting_review", { status: "idle" }, { verdict: true })[0]).toBe(false);
    expect(check("verified", { status: "idle" }, { verdict: false })[0]).toBe(false);
    expect(check("review_failed", { status: "idle" }, { verdict: true })[0]).toBe(false);
    const conflict = build({
      workers: [row(thread("w2", { status: "idle" }), { review_of: "w1" })],
      dashboard: board([task("w1", { status: "idle", stage: "in_review" }), task("w2", { status: "working", stage: "reviewing", review_of: "w1" })]),
    });
    expect(conflict.workerById.get("w1")!.stage!.current, "two statuses of the same time").toBe(false);
  });
});

describe("T3: parity with holds.rs", () => {
  const PHASES = ["uncertain", "running", "launch_unknown", "worker_missing"];
  // `pin_codex_receipt`: a second session ID quarantines the launch, and the saved one stays.
  const conflict = (over: Partial<Thread> = {}) => thread("w1", {
    status: "failed", cloud: true, backend: "codex", worktree_path: null, session_id: "task_saved",
    error: "Codex cloud session conflict. Saved task_saved, received task_other. Check chatgpt.com/codex manually. Reconnect disabled.", ...over,
  });
  const dash = (queue_phase: string | null) => board([task("w1", { status: "failed", stage: "failed", cloud: true, backend: "codex", queue_phase })]);
  const listed = (phase: string) => ({ rows: [hold("w1", { phase } as Partial<DispatchHold["hold"]>)], complete: true });

  it("uses the words of the Rust query", () => {
    const held = HOLDS_RS.slice(HOLDS_RS.indexOf("const HELD"), HOLDS_RS.indexOf("const FIELDS"));
    expect(held).toContain(`q.phase IN (${PHASES.map(p => `'${p}'`).join(",")})`);
    expect(held).toContain("t.status IN ('failed','stopped','done')");
    expect(held).toMatch(/t\.cloud_phase='conflict' OR\s+\(t\.cloud_phase='sent' AND length\(trim\(coalesce\(t\.session_id,''\)\)\)=0\)/);
    for (const text of [RECOVERY_EXPIRED, ...UNWATCHED, "Codex cloud session conflict."]) expect(PROJECTS_RS, text).toContain(text);
  });

  it("keeps a conflicting launch with its record and the user's action, session or not", () => {
    for (const phase of PHASES) for (const queue_phase of [undefined, null, ...PHASES]) for (const status of ["failed", "stopped", "done"] as const) for (const session_id of ["task_saved", null]) {
      const name = [phase, queue_phase, status, session_id].join();
      const m = build({ workers: [row(conflict({ status, session_id }), { running: false })], holds: listed(phase), dashboard: queue_phase === undefined ? null : { ...dash(queue_phase), tasks: [{ ...dash(queue_phase).tasks[0], status }] } });
      expect(m.workers[0].hold, name).toMatchObject({ state: "held", phase, ownerCanClear: true, currentGeneration: true, record: { id: "w1", phase }, nextAction: "Check the provider" });
      expect(m.workers[0].blocking, name).toMatchObject({ kind: "you", reason: "hold" });
      expect(attention(m).map(a => a.key), name).toEqual(["hold:w1"]);
    }
  });

  it("never infers that the user can clear a launch without a record of it", () => {
    for (const phase of PHASES) for (const holds of [null, { rows: [], complete: false }, { rows: [], complete: true }]) for (const session_id of ["task_saved", null]) {
      const w = one({ workers: [row(conflict({ session_id }), { running: false })], dashboard: dash(phase), holds });
      expect(w.blocking!.kind, phase).not.toBe("you");
      if (w.hold.state === "held") expect(w.hold, phase).toMatchObject({ record: null, ownerCanClear: holds?.complete ? false : null });
    }
  });

  it("does not hold a worker that went on, whatever its session", () => {
    for (const t of [conflict({ generation: 2 }), conflict({ status: "working" }), conflict({ status: "idle" })]) {
      expect(one({ workers: [row(t)], holds: listed("uncertain") }).hold).toEqual({ state: "unknown" });
    }
  });

  it("does not call a parent with a conflicting launch settled", () => {
    const m = build({ workers: [row(conflict({ status: "done" }))], dashboard: board([task("w1", { status: "done", stage: "done", cloud: true, backend: "codex" }), task("w2", { dependencies: ["w1"] })]) });
    expect(m.workerById.get("w2")!.dependencies![0].state).toBe("unknown");
  });
});

describe("T4: Codex tasks that Council stopped watching", () => {
  type Recovery = NonNullable<NonNullable<Thread["cloud_status"]>["recovery"]>;
  const status = (recovery: Recovery): Thread["cloud_status"] => ({ connectivity: "unknown", provider_status: "unknown", passive_reconciliation: "unsupported", recovery, provider_progress_age_minutes: null, inactivity_age_minutes: null, busy_age_minutes: null });
  const monitor = (over: object = {}): Thread["cloud_monitor"] => ({ state: "unknown", passive: true, disconnected: true, stream_generation: null, since: NOW - 60_000, last_event: null, last_activity: null, activity: null, last_busy: null, last_check: null, transport_error: null, warned: false, ...over });
  const stopped = (over: Partial<Thread> = {}) => thread("w1", { status: "stopped", cloud: true, backend: "codex", session_id: "s", cloud_monitor: monitor(), cloud_status: status("none"), ...over });
  const interrupted = "Local monitoring stopped. Codex task status unknown. Resume restores only the local monitor.";
  const activity = (t: Thread) => one({ workers: [row(t, { running: false })] }).activity;

  it("stay unconfirmed after an interruption", () => {
    const got = { state: "unconfirmed", reason: "monitor_stopped" };
    expect(activity(stopped({ error: interrupted }))).toEqual(got);
    expect(activity(stopped({ error: interrupted, cloud_monitor: null, cloud_status: null }))).toEqual(got);
    expect(activity(stopped({ error: "Council stopped waiting for this Codex task. It may still be running. Check chatgpt.com/codex." }))).toEqual(got);
    expect(activity(stopped({ status: "failed", session_id: null, error: "Cloud launch interrupted. Check the provider manually. No automatic retry." }))).toEqual(got);
    for (const r of ["pending", "unconfirmed"] as const) expect(activity(stopped({ cloud_status: status(r) })), r).toEqual(got);
    // The dashboard can be the first to know. The stream seen before that is no answer.
    const live = stopped({ status: "working", error: null, cloud_monitor: monitor({ state: "completed", passive: false }) });
    expect(one({ workers: [row(live)], dashboard: board([task("w1", { status: "stopped", stage: "stopped", cloud: true, backend: "codex", error: interrupted, started_at: live.started_at, updated_at: NOW - 100 })]) }).activity).toEqual(got);
  });

  it("end when Codex reported it, the user settled it, or the worker is local", () => {
    expect(activity(stopped({ error: interrupted, cloud_monitor: monitor({ state: "completed" }) })).state).toBe("not_running");
    expect(activity(stopped({ status: "done", error: interrupted, cloud_status: status("timed_out") }))).toEqual({ state: "not_running", reason: "ended" });
    expect(activity(thread("w1", { status: "stopped", error: "Council was closed while this worker was running. Resume to continue." })).state).toBe("not_running");
  });

  it("include Council's own cloud reviewers, which are no saved history", () => {
    for (const created_by of ["autopilot", "cloud-review"]) {
      const reviewer = (over: Partial<Thread>) => activity(stopped({ profile: "read_only", created_by, ...over }));
      expect(reviewer({ cloud_status: status("timed_out") }), created_by).toEqual({ state: "unconfirmed", reason: "recovery_timed_out" });
      expect(reviewer({ error: interrupted }), created_by).toEqual({ state: "unconfirmed", reason: "monitor_stopped" });
      expect(reviewer({ status: "working" }), created_by).toEqual({ state: "unconfirmed", reason: "monitor_only" });
    }
    expect(activity(stopped({ profile: "read_only", created_by: "coordinator", cloud_status: status("timed_out") }))).toEqual({ state: "not_running", reason: "saved_history" });
  });
});

// ---- The fourth review's findings (T719) ----
describe("U1: a conversation's own revision orders its copies", () => {
  /** As `thread_view` writes it. */
  const rev = (n: number, limit: number | null = 40) => JSON.stringify(["w1", null, limit, n]);
  const passed = item("w1", "review", { id: "pass", status: "passed", created_at: NOW - 9_000, data: { passed: true, commit: A, expected_sha: A, branch: "claude/w1" } });
  const failed = item("w1", "review", { id: "fail", status: "failed", created_at: NOW - 6_000, data: { passed: false, commit: A, expected_sha: A, branch: "claude/w1" } });
  const published = item("w1", "system", { label: "Council", text: `Verified ${PR} at ${A}; marked ready for review.`, created_at: NOW - 8_000 });
  const at = (updated_at: number, over: Partial<Thread> = {}) => thread("w1", { status: "idle", pr_url: PR, updated_at, ...over });
  const both = <T>(list: T[], check: (list: T[], name: string) => void) => { check(list, "in order"); check([...list].reverse(), "reversed"); };

  it("uses the counter that every entry raises, and no worker time", () => {
    expect(PROJECTS_MOD_RS).toContain("serde_json::to_string(&(thread_id, &thread.session_id, limit, st.store.thread_revision(thread_id)?))");
    expect(SCHEMA_RS.match(/UPDATE threads SET history_rev = history_rev \+ 1/g)).toHaveLength(3);
  });

  it("never lets a stale copy with a later worker record hide a newer failure", () => {
    for (const [older, newer, name] of [[rev(4), rev(5), "numbered"], ["", "", "cleared"], [rev(4), "", "older numbered"], ["", rev(5), "newer numbered"]]) {
      for (const [a, b] of [[NOW - 1_000, NOW - 10_000], [NOW - 10_000, NOW - 10_000], [NOW - 10_000, NOW - 1_000]]) {
        both([view(at(a), [passed, published], { revision: older }), view(at(b), [passed, published, failed], { revision: newer })], (views, order) => {
          const m = build({ views }), e = m.workers[0].review;
          expect([e.latest!.outcome, e.binding, e.history.length], [name, order, a - b].join()).toEqual(["failed", "unconfirmed", 2]);
          expect(selectTimeline(m, { kinds: ["review"] }).events.map(v => v.status)).toEqual(["failed", "passed"]);
        });
      }
    }
  });

  it("keeps a newer pass over an older failure too", () => {
    const pass = { ...passed, id: "again", created_at: NOW - 3_000 };
    both([view(at(NOW - 1_000), [failed], { revision: rev(4) }), view(at(NOW - 10_000), [failed, pass], { revision: rev(5) })], views => {
      expect(one({ views }).review.latest!.outcome).toBe("passed");
    });
  });

  it("claims nothing complete while a copy shows that entries are missing", () => {
    const old = view(at(NOW - 10_000), [passed, published], { revision: rev(4) });
    expect(one({ views: [old] }).review).toMatchObject({ binding: "published", complete: true });
    for (const newer of [view(at(NOW - 10_000), [], { revision: rev(5), unchanged: true }), view(at(NOW - 10_000), [], { revision: rev(5, 0) })]) {
      both([old, newer], views => expect(one({ views }).review).toMatchObject({ binding: "unconfirmed", complete: false, askedSince: null }));
    }
    // A read for Git metadata has no entries. It doesn't say that there are none.
    expect(one({ views: [view(at(NOW), [], { revision: rev(5, 0) })] }).review).toMatchObject({ binding: "unknown", complete: false });
    // Two pages with a gap between them: a verdict in the gap would be missed.
    const page = view(at(NOW - 10_000), [item("w1", "assistant", { created_at: NOW - 1_000 })], { revision: "", has_older: true });
    both([old, page], views => expect(one({ views }).review).toMatchObject({ latest: null, binding: "unknown", complete: false }));
  });

  it("never brings back a request that expired or was answered", () => {
    const card = (status: string) => item("w1", "approval", { id: "ask", status, text: "Run it?" });
    const waiting = (updated_at = NOW - 10_000) => thread("w1", { status: "waiting_for_you", updated_at });
    const open = (views: ThreadView[], over: Partial<ModelInput> = {}) => build({ views, ...over }).openApprovals.map(a => a.itemId);
    expect(open([view(waiting(), [card("open")], { revision: rev(4) })])).toEqual(["ask"]);
    // `close_open_approvals` changes the entry and not the worker.
    for (const revision of [rev(4), ""]) for (const status of ["expired", "allowed", "denied"]) for (const later of [NOW - 10_000, NOW - 1_000]) {
      both([view(waiting(later), [card("open")], { revision }), view(waiting(), [card(status)], { revision: revision && rev(5) })],
        views => expect(open(views), [revision, status, later].join()).toEqual([]));
    }
    // The newer page no longer has it, or isn't loaded.
    both([view(waiting(), [card("open")], { revision: rev(4) }), view(waiting(), [item("w1", "assistant")], { revision: rev(6) })], views => expect(open(views)).toEqual([]));
    both([view(waiting(), [card("open")], { revision: rev(4) }), view(waiting(), [], { revision: rev(6), unchanged: true })], views => expect(open(views)).toEqual([]));
    // The same for the coordinator's request, once any copy shows it closed.
    const seat = thread("C", { kind: "coordinator", status: "waiting_for_you" }), its = (status: string) => ({ ...card(status), thread_id: "C" });
    const project = chat({ coordinator: seat, items: [its("open")] });
    expect(open([], { chat: project })).toEqual(["ask"]);
    expect(open([view(seat, [its("expired")])], { chat: project })).toEqual([]);
  });

  it("reads answers from every copy", () => {
    const open = decision("d", { thread_id: "w1" });
    both([view(at(NOW - 1_000), [], { decisions: [open] }), view(at(NOW - 10_000), [], { decisions: [{ ...open, answer: "Yes" }] })], views => {
      expect(attention(build({ views }))).toEqual([]);
    });
  });
});

describe("U2: replaced sign-off requests and missing decisions", () => {
  const request = (id: string, over: Partial<Decision> = {}) => decision(id, { signoff_for: "w1", signoff_sha: A, images: ["v"], ...over });
  const signed = item("w1", "signoff", { status: "approved", created_at: NOW - 2_000, data: { approved: true, concept_only: false, commit: A, branch: "claude/w1", decision: "d2", images: ["v"] } });
  const visuals = [{ id: "v", project_id: "P", thread_id: "w1", kind: "final", status: "approved", created_at: NOW - 5_000 } as Visual];
  const got = (over: Partial<ModelInput>, items: Item[] = [], visual = true) => {
    const m = build({ views: [view(thread("w1", { status: "idle", visual }), items)], visuals, ...over });
    return [m.workers[0].review.signoff.state, m.workers[0].blocking?.reason ?? null, attention(m).map(a => a.key)];
  };

  it("drops an open request that a later, unloaded one replaced", () => {
    // `resolve_signoff` writes an entry only for the latest request, so d2 came after d1.
    expect(got({ decisions: [request("d1")] }, [signed])).toEqual(["unknown", "no_data", []]);
    expect(got({ chat: chat({ decisions: [request("d1")] }) }, [signed])).toEqual(["unknown", "no_data", []]);
    // An entry from before the request replaces nothing.
    expect(got({ decisions: [request("d1", { ts: NOW - 1_000 })] }, [signed])).toEqual(["pending", "answer_needed", ["signoff:d1"]]);
  });

  it("keeps the sign-off unknown while the open requests aren't loaded", () => {
    const answered = request("d2", { answer: "Approve" }), seen = chat({ decisions: [answered] });
    expect(got({ decisions: [answered] }, [signed])[0]).toBe("approved");
    // Even a newer waiting request ends an approval (`verify_approval`), and nothing here shows that there is none.
    expect(got({ chat: seen }, [signed])[0]).toBe("unknown");
    expect(got({ chat: seen, decisions: [] }, [signed])[0]).toBe("approved");
    expect(got({ chat: seen, decisions: [request("d3", { ts: NOW - 1_000 })] }, [signed])[0]).toBe("pending");
    for (const visual of [true, false]) {
      expect(got({}, [], visual)[0]).toBe("unknown");
      expect(got({ decisions: null }, [], visual)[0]).toBe("unknown");
      expect(got({ decisions: [] }, [], visual)[0]).toBe(visual ? "missing" : "not_required");
    }
    expect(got({ decisions: [] }, [signed])[0], "the request behind the entry isn't loaded").toBe("unknown");
  });
});

describe("U3: stopping the local monitor ends nothing remote", () => {
  const monitor = (state: NonNullable<Thread["cloud_monitor"]>["state"], disconnected = true): Thread["cloud_monitor"] =>
    ({ state, passive: false, disconnected, stream_generation: 1, since: NOW - 60_000, last_event: NOW - 20_000, last_activity: NOW - 20_000, activity: null, last_busy: null, last_check: null, transport_error: null, warned: false });
  const cloud = (over: Partial<Thread> = {}) => thread("w1", { status: "stopped", cloud: true, backend: "codex", session_id: "s", error: null, cloud_monitor: monitor("unknown"), ...over });
  const activity = (t: Thread, over: Partial<ModelInput> = {}) => one({ workers: [row(t, { running: false })], ...over }).activity;
  const got = { state: "unconfirmed", reason: "monitor_stopped" };

  it("leaves a stopped Codex task unconfirmed without an error or recovery", () => {
    for (const state of ["connecting", "live", "busy", "unknown", "stale", "unsupported", "unavailable"] as const) {
      for (const lost of [true, false]) expect(activity(cloud({ cloud_monitor: monitor(state, lost) })), state).toEqual(got);
    }
    expect(activity(cloud({ cloud_monitor: null }))).toEqual(got);
    for (const created_by of ["autopilot", "cloud-review"]) expect(activity(cloud({ profile: "read_only", created_by })), created_by).toEqual(got);
    expect(counts(build({ workers: [row(cloud())] })).unconfirmed).toBe(1);
  });

  it("also when only the dashboard knows of the stop", () => {
    const stop = board([task("w1", { status: "stopped", stage: "stopped", cloud: true, backend: "codex", started_at: NOW - 60_000, updated_at: NOW - 100 })]);
    expect(one({ dashboard: stop }).activity).toEqual(got);
    // A result that a working record still shows is the previous turn's.
    for (const state of ["live", "completed"] as const) expect(activity(cloud({ status: "working", cloud_monitor: monitor(state) }), { dashboard: stop }), state).toEqual(got);
    expect(activity(cloud({ status: "idle", cloud_monitor: monitor("completed") }), { dashboard: stop }).state).toBe("not_running");
  });

  it("ends when Codex reported it, no task was made, or the user settled it", () => {
    for (const state of ["completed", "failed"] as const) expect(activity(cloud({ cloud_monitor: monitor(state) })).state, state).toBe("not_running");
    expect(activity(cloud({ session_id: null, cloud_monitor: null, error: "Codex did not accept the cloud task: quota" })).state).toBe("not_running");
    expect(activity(cloud({ status: "done" })).state).toBe("not_running");
    expect(activity(thread("w1", { status: "stopped" }))).toEqual({ state: "not_running", reason: "ended" });
  });

  it("leaves a stopped Claude web session unconfirmed", () => {
    expect(activity(cloud({ backend: "claude", cloud_monitor: null }))).toEqual({ state: "unconfirmed", reason: "web_session" });
  });
});

// ---- T726's cases ----
describe("V1: the dashboard's stage once a cached pass was invalidated", () => {
  const review = (id: string, passed: boolean, at: number, over: Partial<Item> = {}) => item("w1", "review", {
    id, text: passed ? "Good" : "Broken", status: passed ? "passed" : "failed", created_at: at, data: { passed, commit: A, expected_sha: A, branch: "claude/w1" }, ...over,
  });
  const fail = review("fail", false, NOW - 9_000), pass = review("pass", true, NOW - 5_000);
  const gone = { ...pass, status: "stale", data: { ...pass.data, invalidated: true } };
  const t = thread("w1", { status: "idle" });
  const listed = { passed: false, commit: A, summary: "Broken", by_thread: null, at: NOW - 9_000 };
  const dash = (stage: DashTask["stage"], latest_review: DashTask["latest_review"], over: Partial<OrchestrationDashboard> = {}) =>
    board([task("w1", { status: "idle", stage, latest_review })], over);
  const got = (views: ThreadView[], dashboard: OrchestrationDashboard) => {
    const m = build({ views, dashboard, workers: [row(t)] }), w = m.workers[0];
    return { stage: w.stage, blocking: w.blocking, standing: w.review.standing?.outcome ?? null, attention: attention(m) };
  };

  it("stays the same with an absent, cached and refreshed conversation", () => {
    for (const [stage, latest, reason, keys] of [
      ["review_failed", listed, "review_failed", ["review_failed:w1"]], ["correcting", listed, "correcting", []],
      ["awaiting_review", null, "awaiting_review", []], ["unreviewed", null, "not_reviewed", []],
    ] as const) {
      const failed = latest ? [fail] : [], absent = got([], dash(stage, latest));
      expect(absent, stage).toMatchObject({ stage: { value: stage, current: true }, blocking: { reason }, standing: latest ? "failed" : null });
      expect(absent.attention.map(a => a.key), stage).toEqual(keys);
      const pages = { cached: [...failed, pass], "cached, without the failure": [pass], refreshed: [...failed, gone], "refreshed, without the failure": [gone] };
      for (const [name, items] of Object.entries(pages)) {
        const now = got([view(t, items, { has_older: true })], dash(stage, latest));
        expect({ ...now, attention: now.attention.map(a => [a.key, a.text, a.at]) }, `${stage}, ${name}`)
          .toEqual({ ...absent, attention: absent.attention.map(a => [a.key, a.text, a.at]) });
      }
      // The verdict itself stays invalidated.
      expect(one({ views: [view(t, [...failed, pass])], dashboard: dash(stage, latest) }).review).toMatchObject({ latest: { outcome: "stale" }, binding: "stale" });
    }
  });

  it("is still dropped when it doesn't fit, is old, or the records really differ", () => {
    const current = (views: ThreadView[], dashboard: OrchestrationDashboard) => { const g = got(views, dashboard); return [g.stage!.current, g.attention.length]; };
    expect(current([view(t, [fail, pass])], dash("verified", listed))).toEqual([false, 0]);
    expect(current([view(t, [fail, pass])], dash("review_failed", listed, { generated_at: NOW - 60_000 })), "read long ago").toEqual([false, 0]);
    expect(current([view(t, [fail, pass])], dash("review_failed", listed, { generated_at: NOW - 6_000 })), "read before the pass").toEqual([false, 0]);
    // The failure that stands has other contents in the conversation.
    const other = { ...fail, data: { ...fail.data, commit: B, expected_sha: B } };
    expect(current([view(t, [other, pass])], dash("review_failed", listed))).toEqual([false, 0]);
    expect(got([view(t, [other, pass])], dash("review_failed", listed)).standing).toBeNull();
    // The verdict that the dashboard lists was invalidated since.
    expect(current([view(t, [{ ...fail, status: "stale" }])], dash("review_failed", listed))).toEqual([false, 0]);
  });
});

describe("V3: a cloud worker that ended here without evidence of its task", () => {
  const monitor = (state: NonNullable<Thread["cloud_monitor"]>["state"]): Thread["cloud_monitor"] =>
    ({ state, passive: false, disconnected: true, stream_generation: null, since: NOW - 60_000, last_event: null, last_activity: null, activity: null, last_busy: null, last_check: null, transport_error: null, warned: false });
  const ended = (backend: "codex" | "claude", error: string | null, over: Partial<Thread> = {}) =>
    thread("w1", { status: "failed", cloud: true, backend, session_id: null, worktree_path: null, error, ...over });
  const URL = "https://claude.ai/code/session_1";
  const cases: [string, Thread][] = [
    ["Codex: no task ID", ended("codex", "No cloud task ID received (the stream closed without a result). Verify the task in Codex before creating another worker.", { cloud_monitor: monitor("unknown") })],
    ["Codex: two task IDs", ended("codex", "Codex cloud session conflict. Saved a, received b. Check chatgpt.com/codex manually. Reconnect disabled.", { session_id: "a" })],
    ["Codex: two task IDs after a finished turn", ended("codex", "Codex cloud session conflict. Saved a, received b. Check chatgpt.com/codex manually. Reconnect disabled.", { session_id: "a", cloud_monitor: monitor("completed") })],
    ["Codex: launch interrupted", ended("codex", "Cloud launch interrupted. Check the provider manually. No automatic retry.")],
    ["Codex: monitor detached by Stop", ended("codex", null, { status: "stopped", session_id: "a", cloud_monitor: monitor("unknown") })],
    ["Codex: any other error", ended("codex", "disk I/O error", { session_id: "a", cloud_monitor: monitor("live") })],
    ["Claude: launch interrupted", ended("claude", "Cloud launch interrupted. Check the provider manually. No automatic retry.")],
    ["Claude: timed out", ended("claude", "Claude launch timed out after --cloud (waiting for a receipt, launcher still running). Check claude.ai/code manually. No automatic retry.")],
    ["Claude: timed out after the receipt", ended("claude", `Claude launch timed out after --cloud (terminal EOF after receipt, awaiting launcher exit, launcher still running). ${URL} Check claude.ai/code manually. No automatic retry.`, { session_id: "session_1" })],
    ["Claude: receipt not saved", ended("claude", `Save failed for ${URL}. Check it manually before retrying`)],
    ["Claude: stopped", ended("claude", null, { status: "stopped", session_id: "session_1" })],
  ];

  it.each(cases)("is unconfirmed, and still held if Council holds it: %s", (_, t) => {
    const activity = { state: "unconfirmed", reason: t.backend === "codex" ? "monitor_stopped" : "web_session" };
    const dashboard = board([task("w1", { status: t.status, stage: t.status as "failed", cloud: true, backend: t.backend, session_id: undefined, error: t.error, started_at: t.started_at, updated_at: t.updated_at } as Partial<DashTask>)]);
    for (const over of [{ workers: [row(t, { running: false })] }, { workers: [row(t, { running: false })], dashboard }, { dashboard }]) {
      // From the dashboard alone the monitor isn't known. That is no evidence of an end either.
      const m = build(over);
      expect(m.workers[0].activity).toEqual(activity);
      expect(counts(m)).toMatchObject({ unconfirmed: 1, running: 0, held: 0 });
      expect(selectMonitor(m).unconfirmed.map(r => r.worker.id)).toEqual(["w1"]);
      // It stays something to look at.
      expect(attention(m).map(a => a.key)).toEqual(t.status === "failed" ? ["failed:w1"] : []);
    }
    const m = build({ workers: [row(t, { running: false })], holds: { rows: [hold("w1")], complete: true } }), monitorView = selectMonitor(m);
    expect(m.workers[0]).toMatchObject({ activity, hold: { state: "held", ownerCanClear: true, nextAction: "Check the provider" }, blocking: { kind: "you", reason: "hold" } });
    expect(counts(m)).toMatchObject({ unconfirmed: 1, held: 1 });
    expect([monitorView.unconfirmed, monitorView.held].map(rows => rows.map(r => r.worker.id))).toEqual([["w1"], ["w1"]]);
    expect(attention(m).map(a => a.key)).toEqual(["hold:w1"]);
  });

  it.each<[string, Thread]>([
    ["Codex refused it", ended("codex", "Codex did not accept the cloud task: too many tasks")],
    ["no prompt was sent", ended("codex", "Could not verify Codex exec --cloud --json support. No prompt sent.", { cloud_monitor: monitor("unsupported") })],
    ["Claude was never asked", ended("claude", "Claude launcher is busy. No new session requested")],
    ["Codex reported a failure", ended("codex", "The turn failed", { session_id: "a", cloud_monitor: monitor("failed") })],
    ["Codex reported a limit", ended("codex", "Usage limit", { status: "usage_limit", session_id: "a", cloud_monitor: monitor("failed") })],
    ["it was stopped after a finished turn", ended("codex", null, { status: "stopped", session_id: "a", cloud_monitor: monitor("completed") })],
    ["it is saved history", ended("codex", "Cloud launch interrupted.", { session_id: "a", profile: "read_only" })],
    ["the user marked the Codex task done", ended("codex", null, { status: "done", session_id: "a", cloud_monitor: monitor("unknown") })],
    ["the user marked the web session done", ended("claude", null, { status: "done", session_id: "session_1" })],
    ["it is local", thread("w1", { status: "failed", error: "The claude process ended: killed" })],
    ["it is local and stopped", thread("w1", { status: "stopped", backend: "codex" })],
  ])("is over when %s", (_, t) => {
    const m = build({ workers: [row(t, { running: false })] });
    expect(m.workers[0].activity.state).toBe("not_running");
    expect([counts(m).unconfirmed, selectMonitor(m).unconfirmed]).toEqual([0, []]);
  });

  it("does not take an earlier turn's result for the end of a later one", () => {
    const before = ended("codex", null, { status: "idle", session_id: "a", cloud_monitor: monitor("completed"), updated_at: NOW - 10_000 });
    const failed = (status: "failed" | "stopped") => board([task("w1", { status, stage: status, cloud: true, backend: "codex", error: "x", started_at: before.started_at, updated_at: NOW - 100 })]);
    expect(one({ workers: [row(before)], dashboard: failed("failed") }).activity.state).toBe("unconfirmed");
    expect(one({ workers: [row(before)], dashboard: failed("stopped") }).activity.state).toBe("not_running");
  });

  it("uses Council's own words", () => {
    expect(CLAUDE_CLOUD_RS).toContain(NOT_REQUESTED);
  });
});

describe("T5: default and explicit models", () => {
  it("are different runs", () => {
    const got = (before: string | null, after: string | null, updated_at = NOW - 100) => one({
      workers: [row(thread("w1", { model: before }))],
      dashboard: board([task("w1", { status: "working", stage: "running", started_at: NOW - 60_000, model: after, updated_at })]),
    });
    for (const [a, b] of [[null, "m1"], ["m1", null], ["m1", "m2"]] as const) {
      expect(got(a, b), `${a} to ${b}`).toMatchObject({ model: b, activity: { state: "unconfirmed", reason: "process_unknown" }, generation: null });
      expect(got(a, b, NOW - 10_000).activity.reason).toBe("sources_disagree");
    }
    for (const same of [null, "m1"]) expect(got(same, same).activity.state).toBe("running");
    // Two worker records without a run number.
    const t = (model: string | null, updated_at = NOW - 10_000) => thread("w1", { model, updated_at, generation: undefined });
    expect(one({ workers: [row(t(null))], views: [view(t("m1"))] }).activity.reason).toBe("sources_disagree");
  });
});

describe("T6: sign-off requests that no longer block", () => {
  const request = (id: string, over: Partial<Decision> = {}) => decision(id, { signoff_for: "w1", signoff_sha: A, images: ["v"], ...over });
  const signed = (over: object = {}) => item("w1", "signoff", { status: "approved", data: { approved: true, concept_only: false, commit: A, branch: "claude/w1", decision: "d1", images: ["v"], ...over } });
  const got = (decisions: Decision[], items: Item[] = []) => {
    const m = build({ views: [view(thread("w1", { status: "idle" }), items)], decisions });
    return [m.workers[0].blocking?.reason ?? null, attention(m).map(a => a.key), m.workers[0].review.signoff.state];
  };

  it("because a newer request replaced them", () => {
    expect(got([request("d1")])).toEqual(["answer_needed", ["signoff:d1"], "pending"]);
    expect(got([request("d1", { ts: NOW - 9_000 }), request("d2")])).toEqual(["answer_needed", ["signoff:d2"], "pending"]);
    const [blocking, listed] = got([request("d1", { ts: NOW - 9_000 }), request("d2", { answer: "Request changes" })]);
    expect([blocking, listed]).toEqual(["no_data", []]);
  });

  it("because the worker's entry shows the answer", () => {
    // Only the entry is loaded, not the answer: closed, and still no approval.
    expect(got([request("d1")], [signed()])).toEqual(["no_data", [], "unknown"]);
    expect(got([request("d1")], [{ ...signed(), status: "changes" }])[0]).toBe("no_data");
    expect(got([request("d1")], [signed({ decision: "other" })])).toEqual(["answer_needed", ["signoff:d1"], "pending"]);
    // An entry in another worker's conversation closes nothing.
    const m = build({ workers: [row(thread("w1", { status: "idle" }))], views: [view(thread("w2", { status: "idle" }), [{ ...signed(), thread_id: "w2" }])], decisions: [request("d1")] });
    expect(attention(m).map(a => a.key)).toEqual(["signoff:d1"]);
  });

  it("but a plain question still does", () => {
    expect(got([decision("q", { thread_id: "w1" }), request("d1", { answer: "Approve" })]).slice(0, 2)).toEqual(["answer_needed", ["decision:q"]]);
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
