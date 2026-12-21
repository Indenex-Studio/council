// Layered layout for the orchestration dependency graph. Pure, so it is tested
// without a renderer. A task sits one column right of its deepest dependency;
// a reviewer sits one column right of the work it reviews.
import type { DashStage, DashTask, OrchestrationDashboard } from "./api.svelte";

export const NODE_W = 184;
export const NODE_H = 46;
const COL_GAP = 52;
const ROW_GAP = 14;
const PAD = 12;

export interface PlacedNode { task: DashTask; x: number; y: number; col: number }
export interface PlacedEdge { from: string; to: string; kind: "dependency" | "review"; d: string; waiting: boolean }
export interface Layout { nodes: PlacedNode[]; edges: PlacedEdge[]; width: number; height: number }

export function columns(tasks: DashTask[]): Map<string, number> {
  const byId = new Map(tasks.map((t) => [t.id, t]));
  const col = new Map<string, number>();
  const visiting = new Set<string>();
  const depth = (id: string): number => {
    const known = col.get(id);
    if (known !== undefined) return known;
    const t = byId.get(id);
    // Unknown ids and cycles stop the walk rather than recursing forever.
    if (!t || visiting.has(id)) return 0;
    visiting.add(id);
    const parents = t.dependencies.filter((d) => byId.has(d));
    if (t.review_of && byId.has(t.review_of)) parents.push(t.review_of);
    const c = parents.length ? 1 + Math.max(...parents.map(depth)) : 0;
    visiting.delete(id);
    col.set(id, c);
    return c;
  };
  for (const t of tasks) depth(t.id);
  return col;
}

// Active work first in each column, then by number.
const ORDER: Record<DashStage, number> = {
  needs_you: 0, correcting: 1, running: 2, reviewing: 3, in_review: 4, ready: 5, awaiting_review: 6,
  blocked: 7, verified: 8, reviewed: 9, review_failed: 10, unreviewed: 11, failed: 12, limited: 13, stopped: 14,
  finished: 15, done: 16,
};

export function layout(d: Pick<OrchestrationDashboard, "tasks" | "edges">): Layout {
  const col = columns(d.tasks);
  const groups = new Map<number, DashTask[]>();
  for (const t of d.tasks) {
    const c = col.get(t.id) ?? 0;
    groups.set(c, [...(groups.get(c) ?? []), t]);
  }
  const nodes: PlacedNode[] = [];
  let rows = 0;
  for (const [c, list] of [...groups.entries()].sort((a, b) => a[0] - b[0])) {
    list.sort((a, b) => ORDER[a.stage] - ORDER[b.stage] || a.number - b.number);
    list.forEach((task, r) => nodes.push({ task, col: c, x: PAD + c * (NODE_W + COL_GAP), y: PAD + r * (NODE_H + ROW_GAP) }));
    rows = Math.max(rows, list.length);
  }
  const at = new Map(nodes.map((n) => [n.task.id, n]));
  const edges: PlacedEdge[] = [];
  for (const e of d.edges) {
    const a = at.get(e.from), b = at.get(e.to);
    if (!a || !b) continue;
    // A review edge runs from the work to its reviewer, left to right like the rest.
    const [src, dst] = e.kind === "review" ? [b, a] : [a, b];
    const x1 = src.x + NODE_W, y1 = src.y + NODE_H / 2, x2 = dst.x, y2 = dst.y + NODE_H / 2;
    const mx = (x1 + x2) / 2;
    edges.push({
      ...e,
      d: `M${x1},${y1} C${mx},${y1} ${mx},${y2} ${x2},${y2}`,
      waiting: e.kind === "dependency" && src.task.status !== "done",
    });
  }
  const cols = groups.size ? Math.max(...groups.keys()) + 1 : 0;
  return {
    nodes,
    edges,
    width: PAD * 2 + Math.max(0, cols * NODE_W + (cols - 1) * COL_GAP),
    height: PAD * 2 + Math.max(0, rows * NODE_H + (rows - 1) * ROW_GAP),
  };
}

export const STAGE_LABEL: Record<DashStage, string> = {
  blocked: "Waiting on dependencies", ready: "Ready to start", running: "Working", reviewing: "Reviewing",
  needs_you: "Needs you", awaiting_review: "Awaiting review", in_review: "In review",
  correcting: "Correcting after review", verified: "Review passed", reviewed: "Review submitted",
  done: "Done", failed: "Failed", stopped: "Stopped", limited: "Usage limit",
  unreviewed: "Finished, not reviewed", finished: "Finished", review_failed: "Failed review, not being corrected",
};

export const STAGE_TONE: Record<DashStage, "work" | "ok" | "warn" | "bad" | "idle" | "done"> = {
  blocked: "idle", ready: "warn", running: "work", reviewing: "work", needs_you: "warn",
  awaiting_review: "idle", in_review: "work", correcting: "bad", verified: "ok", reviewed: "ok",
  done: "done", failed: "bad", stopped: "done", limited: "warn",
  unreviewed: "idle", finished: "done", review_failed: "warn",
};

export function ago(ms: number | null | undefined): string {
  if (ms == null) return "";
  const s = Math.max(0, Math.floor(ms / 1000));
  if (s < 60) return `${s}s`;
  if (s < 3600) return `${Math.floor(s / 60)}m`;
  return `${Math.floor(s / 3600)}h ${Math.floor((s % 3600) / 60)}m`;
}
