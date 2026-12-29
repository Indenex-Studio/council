// The Plan board: the project's GitHub board shown as four lanes, and the design docs that go with its cards.
// The shapes are the ones in src-tauri/src/design/plan.rs.

/** A view of what happened, never a second state of a task. */
export type Lane = "planned" | "progress" | "testing" | "done";
export const LANES: readonly { id: Lane; name: string; help: string }[] = [
  { id: "planned", name: "Planned", help: "Nobody has started yet." },
  { id: "progress", name: "In progress", help: "A worker is on it, or it needs something before it can go on." },
  { id: "testing", name: "Testing", help: "Built, and being tested or reviewed." },
  { id: "done", name: "Completed", help: "Merged, or finished without code. Not the same as released." },
];
export const laneName = (l: Lane | null) => LANES.find(x => x.id === l)?.name ?? "Not sorted";

/** Each one is a label on the GitHub issue. */
export const CATEGORIES = ["Design", "Programming", "Art", "Audio", "Writing", "Bug"] as const;
export type Category = typeof CATEGORIES[number];

export interface PlanWorker { id: string; number: number; title: string; stage: string; pr_url: string | null }
export interface PlanCard {
  id: string;
  /** Null while its GitHub issue is still being made, and for GitHub's own draft cards. */
  number: number | null;
  title: string; url: string | null; kind: "issue" | "pull_request" | "draft" | "waiting"; open: boolean;
  /** Null: its column on GitHub belongs to no lane. */
  lane: Lane | null; column: string | null;
  /** Why it is there, from what Council saw. Empty when a person put it there. */
  reason: string;
  category: Category | null; tags: string[]; assignees: string[]; workers: PlanWorker[];
  /** What keeps it from getting its GitHub issue. */
  waiting: string | null;
  updated_at: number;
}
export interface PlanDoc {
  id: string; title: string; version: number; author: string; updated_at: number; cards: number[];
  /** The completed card this doc hasn't been checked against yet. */
  behind: number | null;
}
export interface PlanMove { id: number; number: number | null; title: string; text: string; why: string; by: string; at: number }
export interface Plan {
  /** Council makes and moves cards by itself in this project. */
  auto: boolean;
  /** What stops the board from working, in words for the person. */
  problem: string | null;
  board: { title: string; url: string; repo: string } | null;
  columns: string[]; lanes: Record<Lane, string | null>;
  cards: PlanCard[]; docs: PlanDoc[]; log: PlanMove[]; fetched_at: number;
}
export interface NewCard { title: string; body: string; category: Category | null; tags: string[]; /** Ask the coordinator to start on it. */ start: boolean }

/** Where a worker is, in a few words. `stage` comes from src-tauri/src/orchestration/dashboard.rs. */
const STAGES: Record<string, [string, "ok" | "warn" | "bad" | "busy" | ""]> = {
  running: ["Working", "busy"], correcting: ["Making changes", "busy"], needs_you: ["Needs you", "warn"], limited: ["Out of usage", "warn"],
  failed: ["Failed", "bad"], stopped: ["Stopped", "bad"], ready: ["Ready to start", ""], blocked: ["Waiting for other work", ""],
  awaiting_review: ["Waiting for review", ""], in_review: ["In review", "busy"], verified: ["Review passed", "ok"], unreviewed: ["Not reviewed", "warn"],
  review_failed: ["Review failed", "bad"], finished: ["Finished", "ok"], done: ["Finished", "ok"],
};
export const stageOf = (stage: string) => STAGES[stage] ?? [stage.replaceAll("_", " "), ""] as const;

/** Tags as typed: separated by commas, each once. */
export function tagsOf(text: string): string[] {
  const seen = new Set<string>();
  return text.split(",").map(t => t.trim().replace(/\s+/g, " ")).filter(t => t && !seen.has(t.toLowerCase()) && !!seen.add(t.toLowerCase()));
}
export interface Filter { q: string; category: Category | null; tag: string | null }
export function matches(c: PlanCard, f: Filter): boolean {
  const text = [c.title, "#" + c.number, c.category ?? "", ...c.tags, ...c.assignees, ...c.workers.map(w => `T${w.number} ${w.title}`)].join(" ").toLowerCase();
  return (!f.category || c.category === f.category) && (!f.tag || c.tags.includes(f.tag))
    && f.q.toLowerCase().split(/\s+/).every(w => text.includes(w));
}
/** The cards of each lane, newest change first. A lane for the rest shows only when there is a rest. */
export function lanesOf(cards: PlanCard[], f: Filter): { id: Lane | null; name: string; help: string; cards: PlanCard[] }[] {
  const shown = cards.filter(c => matches(c, f)).sort((a, b) => b.updated_at - a.updated_at);
  const rest = cards.some(c => !c.lane);
  return [...LANES.map(l => ({ ...l, cards: shown.filter(c => c.lane === l.id) })),
    ...(rest ? [{ id: null, name: "Not sorted", help: "In a column on GitHub that belongs to none of the four.", cards: shown.filter(c => !c.lane) }] : [])];
}
/** The tags in use, most used first. */
export function tagCounts(cards: PlanCard[]): [string, number][] {
  const n = new Map<string, number>();
  for (const t of cards.flatMap(c => c.tags)) n.set(t, (n.get(t) ?? 0) + 1);
  return [...n].sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]));
}
export function ago(at: number, now: number): string {
  const m = Math.floor(Math.max(0, now - at) / 60_000);
  return m < 1 ? "just now" : m < 60 ? `${m} min ago` : m < 1440 ? `${Math.floor(m / 60)} h ago` : m < 2880 ? "yesterday" : new Date(at).toLocaleDateString(undefined, { day: "numeric", month: "short" });
}
