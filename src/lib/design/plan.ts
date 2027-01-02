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
  /** The part of the design it belongs to. */
  part: string | null;
  /** The number of the card it is in. That one is completed only when every card in it is. */
  under?: number | null;
  /** Pull requests for it that no worker made. */
  pulls?: string[];
  updated_at: number;
}
export interface PlanDoc {
  id: string; title: string; version: number; author: string; updated_at: number; cards: number[];
  /** The completed card this doc hasn't been checked against yet. */
  behind: number | null;
  part: string | null;
}
export interface PlanMove { id: number; number: number | null; title: string; text: string; why: string; by: string; at: number }
export interface Plan {
  /** Council makes and moves cards by itself in this project. */
  auto: boolean;
  /** What stops the board from working, in words for the person. */
  problem: string | null;
  board: { title: string; url: string; repo: string } | null;
  columns: string[]; lanes: Record<Lane, string | null>;
  cards: PlanCard[]; docs: PlanDoc[]; parts: Part[]; log: PlanMove[]; fetched_at: number;
}
export interface NewCard { title: string; body: string; category: Category | null; tags: string[]; part?: string | null; under?: number }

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
export function lanesOf(cards: PlanCard[], f: Filter, all = cards): { id: Lane | null; name: string; help: string; cards: PlanCard[] }[] {
  const shown = cards.filter(c => matches(c, f)).sort((a, b) => b.updated_at - a.updated_at);
  const rest = all.some(c => !c.lane);
  return [...LANES.map(l => ({ ...l, cards: shown.filter(c => c.lane === l.id) })),
    ...(rest ? [{ id: null, name: "Not sorted", help: "In a column on GitHub that belongs to none of the four.", cards: shown.filter(c => !c.lane) }] : [])];
}
/** The cards in a card, in the order they were planned, and the card that it is in. */
export const inCard = (cards: PlanCard[], c: PlanCard) => c.number === null ? [] : cards.filter(x => x.under === c.number).sort((a, b) => (a.number ?? Infinity) - (b.number ?? Infinity));
export const wholeOf = (cards: PlanCard[], c: PlanCard) => cards.find(x => !!c.under && x.number === c.under && x.kind === "issue") ?? null;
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

// ---- the design model: the parts of the game as a tree
export const PART_KINDS = ["Chapter", "System", "World", "Character", "Story", "Item", "Folder"] as const;
export type PartKind = typeof PART_KINDS[number];
export interface Part { id: string; parent: string | null; kind: PartKind; title: string; summary: string; by: string; updated_at: number }
/** Left-out fields stay as they are. An empty parent means the top. */
export interface PartChange { id?: string; title?: string; kind?: PartKind; summary?: string; parent?: string }
export interface Node { part: Part; path: string[]; inner: Node[]; cards: PlanCard[]; docs: PlanDoc[]; /** Cards in it and in everything inside it. */ total: number; done: number }

/** The tree, each part with its own cards and docs. A part whose parent is gone stands at the top. */
export function treeOf(plan: Pick<Plan, "parts" | "cards" | "docs">): Node[] {
  const known = new Set(plan.parts.map(p => p.id)), inside = new Map<string | null, Part[]>();
  for (const p of plan.parts) { const up = p.parent && known.has(p.parent) ? p.parent : null; inside.set(up, [...(inside.get(up) ?? []), p]); }
  const build = (up: string | null, path: string[]): Node[] => (inside.get(up) ?? []).filter(p => !path.includes(p.id)).map(part => {
    const inner = build(part.id, [...path, part.id]), cards = plan.cards.filter(c => c.part === part.id);
    return { part, path, inner, cards, docs: plan.docs.filter(d => d.part === part.id),
      total: cards.length + inner.reduce((n, i) => n + i.total, 0), done: cards.filter(c => c.lane === "done").length + inner.reduce((n, i) => n + i.done, 0) };
  });
  return build(null, []);
}
export const flat = (nodes: Node[]): Node[] => nodes.flatMap(n => [n, ...flat(n.inner)]);
/** The parts that match, and everything above them. Null: nothing was asked for. */
export function found(nodes: Node[], q: string): Set<string> | null {
  const words = q.trim().toLowerCase().split(/\s+/).filter(Boolean);
  if (!words.length) return null;
  const hit = new Set<string>();
  for (const n of flat(nodes)) {
    const text = [n.part.title, n.part.kind, n.part.summary, ...n.cards.map(c => `#${c.number} ${c.title}`), ...n.docs.map(d => d.title)].join(" ").toLowerCase();
    if (words.every(w => text.includes(w))) for (const id of [...n.path, n.part.id]) hit.add(id);
  }
  return hit;
}
/** A part can go anywhere except into itself or something inside it. */
export const fits = (nodes: Node[], id: string, into: string | null) => into === null || (into !== id && !flat(nodes).find(n => n.part.id === into)?.path.includes(id));

/** The board's rows: each part that has cards of its own, in the tree's order, then the cards without one. */
export function rowsOf(plan: Plan, f: Filter): { node: Node | null; lanes: ReturnType<typeof lanesOf> }[] {
  const nodes = flat(treeOf(plan)), ids = new Set(nodes.map(n => n.part.id)), rest = plan.cards.filter(c => !c.part || !ids.has(c.part));
  return [...nodes.filter(n => n.cards.length).map(node => ({ node, cards: node.cards })), ...(rest.length ? [{ node: null, cards: rest }] : [])]
    .map(r => ({ node: r.node, lanes: lanesOf(r.cards, f, plan.cards) })).filter(r => r.lanes.some(l => l.cards.length));
}

// ---- the roadmap: the phases of the design tree side by side
const PHASE = /^(phase|milestone|stage)\s+(\d+)\b\s*[:.,\u2013\u2014-]*\s*/i;
export interface Goal { /** Null: cards that are in the phase itself. */ node: Node | null; cards: PlanCard[]; done: number }
export interface Phase { node: Node; /** "Phase 1", when its title says so. */ label: string; title: string; goals: Goal[]; cards: PlanCard[]; done: number }
export interface Roadmap { phases: Phase[]; /** The tree has parts that are called phases. Otherwise the parts at the top stand in for them. */ named: boolean; loose: PlanCard[]; done: number; total: number }

/** What is being worked on first, then what waits, then what is completed. */
const RANK: Record<Lane, number> = { progress: 0, testing: 1, planned: 2, done: 4 };
const rank = (c: PlanCard) => c.lane ? RANK[c.lane] : 3;
const inside = (n: Node): PlanCard[] => [...n.cards, ...n.inner.flatMap(inside)];
const goal = (node: Node | null, cards: PlanCard[]): Goal => ({ node, cards: [...cards].sort((a, b) => rank(a) - rank(b) || b.updated_at - a.updated_at), done: cards.filter(c => c.lane === "done").length });

export function roadmapOf(plan: Pick<Plan, "parts" | "cards" | "docs">): Roadmap {
  const tree = treeOf(plan), number = (n: Node) => PHASE.exec(n.part.title);
  // The outermost ones. A phase inside a phase is one of its goals.
  const find = (list: Node[]): Node[] => list.flatMap(n => number(n) ? [n] : find(n.inner));
  const called = find(tree).sort((a, b) => +number(a)![2] - +number(b)![2]);
  const phases = (called.length ? called : tree).map(node => {
    const m = number(node), cards = inside(node);
    return { node, label: m ? `${m[1][0].toUpperCase()}${m[1].slice(1).toLowerCase()} ${m[2]}` : "", title: (m && node.part.title.slice(m[0].length)) || node.part.title,
      goals: [...node.inner.map(n => goal(n, inside(n))), ...(node.cards.length ? [goal(null, node.cards)] : [])], cards, done: cards.filter(c => c.lane === "done").length };
  });
  const placed = new Set(phases.flatMap(p => p.cards.map(c => c.id)));
  return { phases, named: called.length > 0, loose: plan.cards.filter(c => !placed.has(c.id)), done: phases.reduce((n, p) => n + p.done, 0), total: placed.size };
}

// ---- recent work. The shapes are the ones in src-tauri/src/design/plan/recent.rs.
export interface RecentItem {
  /** The card on the board. Null for work that has none, which then names its worker. */
  card: string | null; thread: string | null; number: number | null; title: string;
  worked: { at: number; workers: number[]; said: string } | null;
  completed: { at: number; why: string } | null;
  /** `merged`: the pull request that was merged, if one was. */
  pushed: { at: number; times: number; merged: number | null } | null;
  at: number;
}
/** `unfinished`: started, not finished, and nothing happened in this time. Older backends don't send it. */
export interface Recent { since: number; until: number; items: RecentItem[]; unfinished?: RecentItem[]; problem: string | null }
/** A model's words about the same work, in Markdown. The shape is the one in src-tauri/src/design/plan/summary.rs. */
export interface Summary { text: string; account: string; since: number; until: number; cards: number; left_out: number; problem: string | null }
export const MOST_MINUTES = 1440;
/** "45 minutes", "2 hours", "hour". It follows "in the last". */
export function span(minutes: number): string {
  const [n, unit] = minutes % 60 ? [minutes, "minute"] : [minutes / 60, "hour"];
  return n === 1 ? unit : `${n} ${unit}s`;
}
