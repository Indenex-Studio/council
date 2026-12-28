// Words shared by the views of the orchestration dashboard.
import type { DashStage } from "./api.svelte";

export const STAGE_LABEL: Record<DashStage, string> = {
  blocked: "Waiting on dependencies", ready: "Ready to start", running: "Working", reviewing: "Reviewing",
  needs_you: "Needs you", awaiting_review: "Awaiting review", in_review: "In review",
  correcting: "Correcting after review", verified: "Review passed", reviewed: "Review submitted",
  done: "Done", failed: "Failed", stopped: "Stopped", limited: "Usage limit",
  unreviewed: "Finished, not reviewed", finished: "Finished", review_failed: "Failed review, not being corrected",
};

export function ago(ms: number | null | undefined): string {
  if (ms == null) return "";
  const s = Math.max(0, Math.floor(ms / 1000));
  if (s < 60) return `${s}s`;
  if (s < 3600) return `${Math.floor(s / 60)}m`;
  return `${Math.floor(s / 3600)}h ${Math.floor((s % 3600) / 60)}m`;
}
