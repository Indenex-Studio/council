// Sample orchestration state for the browser dev preview (`npm run dev`).
import type { DashTask, OrchestrationDashboard } from "./api.svelte";

export function mockDashboard(now: number): OrchestrationDashboard {
  const m = 60_000;
  const t = (n: number, title: string, stage: DashTask["stage"], status: string, extra: Partial<DashTask> = {}): DashTask => ({
    id: `w${n}`, number: n, title, status, stage, backend: n % 3 === 0 ? "codex" : "claude", model: null, cloud: false,
    task_kind: null, priority: null, review_of: null, dependencies: [], blocked_by: [], reviewers: [], queue_phase: null,
    attempts: 0, started_at: now - 20 * m, updated_at: now - 2 * m, last_activity: null, error: null, branch: `claude/w${n}`,
    pr_url: null, latest_review: null, reviews_passed: 0, reviews_failed: 0, ready_since: null, archived: false, untracked: null, ...extra,
  });
  const tasks: DashTask[] = [
    t(1, "Schema for task leases", "done", "done", { reviews_passed: 1, updated_at: now - 30 * m }),
    t(2, "Automatic completion", "correcting", "idle", {
      dependencies: ["w1"], reviewers: ["w7"], reviews_failed: 1, last_activity: "Fixing review findings",
      latest_review: { passed: false, commit: "4f2a9c1", summary: "Dependents release before the result commit is recorded.", by_thread: "w7", at: now - 4 * m },
    }),
    t(3, "Queue refill on slot release", "running", "working", { dependencies: ["w1"], last_activity: "cargo test queue" }),
    t(4, "Retry and supersession", "verified", "idle", { reviewers: ["w8"], reviews_passed: 1,
      latest_review: { passed: true, commit: "91be0d2", summary: "Looks right; restart test added.", by_thread: "w8", at: now - 6 * m } }),
    t(5, "Release dependents", "blocked", "queued", { dependencies: ["w2", "w3"], blocked_by: ["w2", "w3"], started_at: null }),
    t(6, "Dashboard", "ready", "queued", { dependencies: ["w1"], ready_since: now - 3 * m, started_at: null }),
    t(7, "Review: completion", "reviewing", "working", { review_of: "w2", task_kind: "review", backend: "codex" }),
    t(8, "Review: retries", "reviewed", "idle", { review_of: "w4", task_kind: "review", backend: "codex" }),
    t(9, "End-to-end harness", "needs_you", "waiting_for_you", { last_activity: "Approve: npm ci" }),
    t(10, "Scoped permission profiles", "unreviewed", "idle", { updated_at: now - 40 * 60 * m, untracked: "it started before automatic handoffs were on" }),
    t(11, "Research: queue design", "finished", "idle", { updated_at: now - 30 * 60 * m, untracked: "read-only tasks are not reviewed" }),
    t(12, "Old launch", "failed", "failed", { archived: true, error: "No cloud task ID received." }),
  ];
  return {
    project_id: "p1", generated_at: now, auto_approve: "all",
    summary: {
      total: tasks.length - 1, stages: tasks.filter((x) => !x.archived).reduce((a, x) => ({ ...a, [x.stage]: (a[x.stage] ?? 0) + 1 }), {} as Record<string, number>),
      running: 3, local_running_all: 3, max_workers: 4, free_slots: 1, idle_ready: 1, oldest_ready_ms: 3 * m,
      reviews_passed: 2, reviews_failed: 1, awaiting_correction: 1, retries: 1, archived: 1,
    },
    tasks,
    edges: [
      { from: "w1", to: "w2", kind: "dependency" }, { from: "w1", to: "w3", kind: "dependency" },
      { from: "w2", to: "w5", kind: "dependency" }, { from: "w3", to: "w5", kind: "dependency" },
      { from: "w1", to: "w6", kind: "dependency" }, { from: "w7", to: "w2", kind: "review" }, { from: "w8", to: "w4", kind: "review" },
    ],
    seats: [{ kind: "coordinator", status: "working", backend: "claude", updated_at: now - m }],
    actions: [
      { thread_id: "w2", action: "correction", sha: "4f2a9c1", detail: "Returned findings to owner", at: now - 4 * m },
      { thread_id: "w4", action: "review", sha: "91be0d2", detail: null, at: now - 9 * m },
      { thread_id: "w1", action: "done", sha: "0c3d7e5", detail: null, at: now - 30 * m },
    ],
  };
}
