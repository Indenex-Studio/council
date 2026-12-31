import type { Deliverable, ProjectDelivery } from "./api.svelte";

/** One deliverable for the browser preview and tests. */
export function mockDeliverable(over: Partial<Deliverable> = {}, now = 0): Deliverable {
  return {
    id: "w5", number: 5, title: "Save slots", backend: "claude", account: "Claude", cloud: true, branch: "claude/save-slots",
    head: "a".repeat(40), pr_url: null, acceptance: "Three slots can be saved, loaded and deleted", assignment: "open",
    execution: "running", files: { paths: ["src/save", "tests/save"], held: true }, review: "not handed in",
    publication: "not eligible yet", ready_sha: null, milestone: { text: "Tests passed", sha: "a".repeat(40), at: now - 600_000 },
    blockers: [], next: { who: "owner", action: "Finish and hand in" }, decisions: [], findings: [], parts: [], part_of: null, led_by: null,
    evidence: [{ kind: "test", command: "cargo test save", outcome: "passed", commit: "a".repeat(40), tree: null, environment: "Claude web container", skipped: [], failures: [], current: true, at: now - 600_000 }],
    metrics: {
      since: now - 5_400_000, to_first_build_ms: 1_500_000, to_ready_ms: null, to_pr_ready_ms: null, waiting_for_slot_or_files_ms: 120_000,
      waiting_for_review_ms: 0, handoffs: 0, sessions_started: 1, duplicate_launches_avoided: 0, full_proofs: 0, reviews: 0, correction_rounds: 0,
    },
    ...over,
  };
}

export function mockDelivery(paused: boolean, now: number): ProjectDelivery {
  return {
    enabled: true,
    paused: paused ? { since: now, reason: null, stopped: [], remote: [{ id: "w5", number: 5, title: "Save slots", execution: "running" }], reminders_cancelled: 1 } : null,
    deliverables: [mockDeliverable({}, now), mockDeliverable({
      id: "w2", number: 2, title: "Inventory grid", execution: "completed", review: "changes requested", ready_sha: "b".repeat(40), head: "b".repeat(40),
      next: { who: "owner", action: "Correct F1" }, findings: [{ id: "F1", problem: "Stacking ignores the maximum stack size", origin: "review" }], evidence: [],
    }, now)],
  };
}
