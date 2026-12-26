// Which threads review another worker's work, and which are over, for the thread lists.
import type { Thread, WorkerRow } from "./api.svelte";
import { isSavedHistory } from "./codexHistory";
import { projects } from "./projects.svelte";

const REVIEW = /^re-?view\b[\s:·–—-]*/i;

/** Started to review a worker. Reviews from before Council kept that are told by their title. */
export function isReviewer(t: Thread): boolean {
  return projects.reviewOf.has(t.id) || (t.profile === "read_only" && REVIEW.test(t.title));
}
/** The title without "Review:", for places that already say it's a review. */
export const reviewTitle = (title: string) => title.replace(REVIEW, "") || title;

/** Nothing more happens here by itself: done, put away, or a saved cloud review. */
export const isFinished = (w: WorkerRow) => w.thread.status === "done" || !!w.archived || isSavedHistory(w.thread);

const RANK: Partial<Record<Thread["status"], number>> = {
  waiting_for_you: 0, failed: 1, usage_limit: 1, starting: 2, working: 2, cloud_pending: 2, queued: 3,
};
/** What needs you first, then what runs, waits and rests; the latest first within each. */
export function byNeed(a: WorkerRow, b: WorkerRow): number {
  return (RANK[a.thread.status] ?? 4) - (RANK[b.thread.status] ?? 4) || (b.thread.updated_at ?? 0) - (a.thread.updated_at ?? 0);
}
