// What a project is building: one feature per card on its plan board, or per piece of work that has no card.
// The board says what a card is and which part of the design it belongs to. The threads say what happens now.
import { webFinished } from "./webSession";
import type { Decision, Deliverable, Thread } from "./api.svelte";
import { isSavedHistory } from "./codexHistory";
import { flat, treeOf, type Part, type Plan, type PlanCard, type PlanDoc } from "./design/plan";

export type Section = "needs" | "work" | "test" | "done" | "loose" | "older";
export const SECTIONS: readonly { id: Section; name: string; open: boolean }[] = [
  { id: "needs", name: "Needs you", open: true },
  { id: "work", name: "In progress", open: true },
  { id: "test", name: "Ready to test", open: true },
  { id: "done", name: "Recently done", open: false },
  { id: "loose", name: "Not on the board", open: false },
  { id: "older", name: "Older", open: false },
];

/** A part of the design tree, with the parts it is inside of, from the top. */
export interface Place { part: Part; above: string[] }
export interface Feature {
  id: string; title: string; section: Section;
  /** Null for work without a card. */
  card: PlanCard | null; place: Place | null; docs: PlanDoc[];
  /** Everyone on it. Reviewers are kept apart. */
  workers: Thread[]; reviewers: Thread[];
  /** The conversation that opens with it. A card that nobody worked on has none. */
  lead: Thread | null;
  /** The open question or the thing to do, for a feature that needs you. */
  ask: string; deliverable: Deliverable | null; pulls: string[]; updated: number;
}
export interface Facts {
  threads: Thread[]; reviewOf: ReadonlyMap<string, string>; isReview: (t: Thread) => boolean;
  plan: Plan | null; deliverables: Deliverable[]; paused: boolean; decisions: Decision[]; now: number;
}

const RECENT = 7 * 86_400_000, RECENT_MAX = 8;
const RUNNING = ["starting", "working", "cloud_pending"];
const busy = (t: Thread) => !isSavedHistory(t) && (RUNNING.includes(t.status) || t.status === "queued" || t.status === "waiting_for_you");
/** Running, or handed over to run. */
export const isRunning = (t: Thread) => !isSavedHistory(t) && RUNNING.includes(t.status) && !webFinished(t);
const rank = (t: Thread) => isSavedHistory(t) ? 5 : t.status === "waiting_for_you" ? 0 : RUNNING.includes(t.status) ? 1 : t.status === "queued" ? 2 : t.status === "done" ? 4 : 3;
const newest = (a: Thread, b: Thread) => b.number - a.number;

export function featuresOf(f: Facts): Feature[] {
  const byId = new Map(f.threads.map(t => [t.id, t])), byNumber = new Map(f.threads.map(t => [t.number, t]));
  const delivered = new Map(f.deliverables.map(d => [d.id, d]));
  const cards = f.plan?.cards ?? [];
  const cardOf = new Map<string, PlanCard>(), numbered = new Map<number, PlanCard>();
  for (const c of cards) {
    if (c.number !== null) numbered.set(c.number, c);
    for (const w of c.workers) cardOf.set(w.id, c);
  }
  // A part that someone else makes for the owner, and a review, belong to the owner's feature.
  const owner = new Map<string, string>();
  for (const d of f.deliverables) {
    for (const p of d.parts) owner.set(p.id, d.id);
    const of = d.part_of === null ? undefined : byNumber.get(d.part_of);
    if (of) owner.set(d.id, of.id);
  }
  function home(t: Thread): Thread {
    const seen = new Set<string>();
    for (;;) {
      seen.add(t.id);
      const next = byId.get(f.reviewOf.get(t.id) ?? owner.get(t.id) ?? "");
      if (!next || seen.has(next.id)) return t;
      t = next;
    }
  }
  const on = new Map<string, { card: PlanCard | null; threads: Thread[] }>();
  // Old cards that nobody is on stay on the board alone.
  for (const c of cards) if (c.lane === "done" || c.lane === "progress" || c.lane === "testing") on.set("card:" + c.id, { card: c, threads: [] });
  for (const t of f.threads) {
    const h = home(t);
    const card = (h.issue !== null && h.issue !== undefined ? numbered.get(h.issue) : undefined) ?? cardOf.get(h.id) ?? null;
    const key = card ? "card:" + card.id : h.id;
    const at = on.get(key);
    if (at) at.threads.push(t); else on.set(key, { card, threads: [t] });
  }
  const places = new Map<string, Place>();
  if (f.plan) {
    const nodes = flat(treeOf(f.plan)), title = new Map(nodes.map(n => [n.part.id, n.part.title]));
    for (const n of nodes) places.set(n.part.id, { part: n.part, above: n.path.map(id => title.get(id)!) });
  }

  const out: Feature[] = [];
  for (const [id, { card, threads }] of on) {
    const reviewers = threads.filter(t => f.reviewOf.has(t.id) || (threads.length > 1 && f.isReview(t))).sort(newest);
    const workers = threads.filter(t => !reviewers.includes(t)).sort((a, b) => rank(a) - rank(b) || newest(a, b));
    const asks = f.decisions.filter(d => !d.answer && threads.some(t => t.id === d.thread_id));
    const waits = threads.find(t => t.id === asks[0]?.thread_id) ?? threads.find(t => t.status === "waiting_for_you" && !isSavedHistory(t));
    const lead = waits ?? workers[0] ?? reviewers[0] ?? null;
    const deliverable = workers.map(w => delivered.get(w.id)).find(d => d && d.part_of === null) ?? null;
    const updated = Math.max(card?.updated_at ?? 0, ...threads.map(t => t.updated_at ?? 0));
    const stage = card?.workers.find(w => w.id === lead?.id)?.stage;
    const passed = deliverable ? deliverable.review === "passed" : stage === "verified";
    const live = threads.some(busy);
    // A reviewer that failed is replaced by Council. The worker that failed is only news while nobody took over.
    const failed = !live && !!lead && !reviewers.includes(lead) && !isSavedHistory(lead) && ["failed", "usage_limit"].includes(lead.status);
    const held = !f.paused && deliverable?.next.who === "you" && !(passed && deliverable.pr_url) ? deliverable.next.action : "";
    // A board that is moved by hand says little about started work: its card often stays in Planned, or in a column without a lane.
    const over = card?.lane === "done" ? !live : card ? (!card.lane || card.lane === "planned") && workers.length > 0 && workers.every(t => t.status === "done") && !live : !!lead && !live && (!deliverable || deliverable.assignment === "closed") && !failed;
    let section: Section;
    if (waits || (!over && (failed || held))) section = "needs";
    else if (over) section = "done";
    else if (!live && (passed || (card?.lane === "testing" && !deliverable && stage !== "review_failed" && stage !== "correcting"))) section = "test";
    else section = "work";
    if (!card && f.plan?.board && (section === "work" || section === "test")) section = "loose";
    out.push({
      id, title: card?.title ?? lead!.title, section, card, place: places.get(card?.part ?? "") ?? null,
      docs: card?.number ? f.plan!.docs.filter(d => d.cards.includes(card.number!)) : [],
      workers, reviewers, lead, ask: asks[0]?.question ?? (waits ? "" : held), deliverable, updated,
      pulls: [...new Set([...workers.flatMap(w => w.pr_url ?? []), ...(card?.workers ?? []).flatMap(w => w.pr_url ?? [])])],
    });
  }
  out.sort((a, b) => b.updated - a.updated);
  let recent = 0;
  for (const x of out) if (x.section === "done" && (f.now - x.updated > RECENT || ++recent > RECENT_MAX)) x.section = "older";
  // The board keeps every completed card. Only the conversations need a place here.
  return out.filter(x => x.section !== "older" || x.lead);
}

/** The features of one section under the part of the design they belong to, the latest part first. */
export function byPart(list: Feature[]): { place: Place | null; list: Feature[] }[] {
  const out = new Map<string, { place: Place | null; list: Feature[] }>();
  for (const x of list) {
    const key = x.place?.part.id ?? "", at = out.get(key);
    if (at) at.list.push(x); else out.set(key, { place: x.place, list: [x] });
  }
  return [...out.values()].sort((a, b) => +!a.place - +!b.place);
}
/** Cards that wait on the board. */
export const plannedOn = (plan: Plan | null, shown: Feature[]) => plan?.cards.filter(c => c.lane === "planned" && !shown.some(x => x.card?.id === c.id)).length ?? 0;
