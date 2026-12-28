// One selector per view, all over the same ProjectModel. None of them sorts or changes the model.
import { depths } from "./graph";
import type { ActivityState, Blocking, Issue, Link, ProjectModel, ReviewEvidence, TimelineEvent, WorkerModel } from "./types";

export interface Counts {
  /** Without archived workers. */
  total: number;
  /** Council has current evidence. Never add `unconfirmed` to this. */
  running: number;
  unconfirmed: number;
  waiting: number;
  queued: number;
  held: number;
  done: number;
  archived: number;
}

export function counts(m: ProjectModel): Counts {
  const c: Counts = { total: 0, running: 0, unconfirmed: 0, waiting: 0, queued: 0, held: 0, done: 0, archived: 0 };
  for (const w of m.workers) {
    if (w.archived) { c.archived++; continue; }
    c.total++;
    if (w.activity.state !== "not_running") c[w.activity.state]++;
    if (w.status === "queued") c.queued++;
    if (w.status === "done") c.done++;
    if (w.hold.state === "held") c.held++;
  }
  return c;
}

export interface Attention {
  /** Stable while the reason lasts. */
  key: string;
  kind: "approval" | "signoff" | "decision" | "answer" | "hold" | "cycle" | "failed" | "usage_limit" | "review_failed";
  workerId: string | null;
  /** Empty when a seat waits and its question isn't loaded. */
  text: string;
  at: number | null;
  link: Link;
}
const ATTENTION: Attention["kind"][] = ["approval", "signoff", "decision", "answer", "hold", "cycle", "failed", "usage_limit", "review_failed"];

/** What needs the user, most pressing first, oldest first within a kind. Reading it answers nothing. */
export function attention(m: ProjectModel): Attention[] {
  const out: Attention[] = [];
  const add = (kind: Attention["kind"], id: string, workerId: string | null, text: string, at: number | null, link: Link) =>
    void out.push({ key: `${kind}:${id}`, kind, workerId, text, at, link });
  const explained = new Set<string>();
  for (const a of m.openApprovals) {
    explained.add(a.threadId);
    add("approval", a.itemId, a.workerId, a.text, a.at, a.link);
  }
  // The question itself is the request, so whoever waits for its answer isn't listed again.
  let askedInChat = false;
  for (const d of m.decisions) if (d.open && !d.superseded) {
    explained.add(d.askedIn);
    askedInChat ||= !m.workerById.has(d.askedIn);
    add(d.kind === "question" ? "decision" : "signoff", d.id, d.workerId, d.question, d.at, d.link);
  }
  for (const w of m.workers) {
    if (w.archived) continue;
    const at = w.lastObservation?.at ?? null;
    if (w.status === "waiting_for_you" && !explained.has(w.id)) add("answer", w.id, w.id, w.title, at, w.link);
    if (w.hold.state === "held") {
      // A held worker always ended too. That is the same thing to look at.
      add("hold", w.id, w.id, w.hold.nextAction ?? w.title, at, w.link);
      continue;
    }
    if (w.status === "failed") add("failed", w.id, w.id, w.error ?? w.title, at, w.link);
    if (w.status === "usage_limit") add("usage_limit", w.id, w.id, w.error ?? w.title, at, w.link);
    if (w.stage?.current && w.stage.value === "review_failed") add("review_failed", w.id, w.id, w.review.standing?.outcome === "failed" ? w.review.standing.summary : w.title, w.review.standing?.at ?? at, w.link);
  }
  for (const s of [m.coordinator, m.chatReviewer]) {
    if (s?.status === "waiting_for_you" && !(s.id ? explained.has(s.id) : askedInChat)) add("answer", s.role.kind, null, "", s.lastObservation?.at ?? null, s.link);
  }
  for (const h of m.unmatchedHolds) add("hold", h.hold.id, null, h.next_action, null, { view: { kind: "project", id: m.projectId, section: "chat" }, itemId: null });
  for (const g of m.cycles) {
    const first = m.workerById.get(g[0])!;
    add("cycle", g[0], g[0], first.title, null, first.link);
  }
  return out.sort((a, b) => ATTENTION.indexOf(a.kind) - ATTENTION.indexOf(b.kind) || (a.at ?? Infinity) - (b.at ?? Infinity) || 0);
}

// ---- Command ----
export interface CommandData {
  projectId: string;
  projectName: string | null;
  chat: Link;
  groupChats: ProjectModel["groupChats"];
  coordinator: ProjectModel["coordinator"];
  chatReviewer: ProjectModel["chatReviewer"];
  counts: Counts;
  attention: Attention[];
  /** Running, waiting or unconfirmed now. */
  active: WorkerModel[];
}
export function selectCommand(m: ProjectModel): CommandData {
  return {
    projectId: m.projectId, projectName: m.projectName, chat: { view: { kind: "project", id: m.projectId, section: "chat" }, itemId: null },
    groupChats: m.groupChats, coordinator: m.coordinator, chatReviewer: m.chatReviewer, counts: counts(m), attention: attention(m),
    active: listed(m).filter(w => w.activity.state !== "not_running"),
  };
}

// ---- Workers ----
const NEED: Record<string, number> = {
  waiting_for_you: 0, failed: 1, usage_limit: 1, starting: 2, working: 2, cloud_pending: 2, queued: 3, done: 5,
};
/** As the thread lists sort: what needs you, what runs, what waits, then the rest; the latest first. */
function listed(m: ProjectModel, archived = false): WorkerModel[] {
  return m.workers.filter(w => archived || !w.archived).sort((a, b) =>
    (NEED[a.status] ?? 4) - (NEED[b.status] ?? 4) || (b.lastConfirmedEvent?.at ?? b.startedAt ?? 0) - (a.lastConfirmedEvent?.at ?? a.startedAt ?? 0) || (b.number ?? 0) - (a.number ?? 0));
}
export interface WorkersData { counts: Counts; workers: WorkerModel[] }
export function selectWorkers(m: ProjectModel, o: { archived?: boolean; role?: "worker" | "reviewer"; state?: ActivityState } = {}): WorkersData {
  return {
    counts: counts(m),
    workers: listed(m, o.archived).filter(w => (!o.role || w.role.kind === o.role) && (!o.state || w.activity.state === o.state)),
  };
}

// ---- Map ----
export interface MapNode { id: string; worker: WorkerModel | null; depth: number; inCycle: boolean }
export interface MapEdge {
  /** From the work that comes first to the one that waits for it or reviews it. */
  from: string; to: string; kind: "dependency" | "review";
  /** Dependencies only. */
  state: "done" | "open" | "unknown" | null;
}
export interface MapData {
  /** False: no dashboard, so missing edges mean nothing. */
  known: boolean;
  nodes: MapNode[];
  edges: MapEdge[];
  cycles: string[][];
}
export function selectMap(m: ProjectModel, o: { archived?: boolean } = {}): MapData {
  const shown = new Set(m.workers.filter(w => o.archived || !w.archived).map(w => w.id));
  const missing = new Set<string>();
  const edges: MapEdge[] = [];
  const before = new Map<string, string[]>();
  for (const w of m.workers) {
    if (!shown.has(w.id)) continue;
    const list: string[] = [];
    for (const d of w.dependencies ?? []) {
      if (!m.workerById.has(d.id)) missing.add(d.id);
      else if (!shown.has(d.id)) continue;
      edges.push({ from: d.id, to: w.id, kind: "dependency", state: d.state });
      list.push(d.id);
    }
    const of = w.role.reviewOf;
    if (of && shown.has(of)) {
      edges.push({ from: of, to: w.id, kind: "review", state: null });
      list.push(of);
    }
    before.set(w.id, list);
  }
  const ids = [...m.workers.filter(w => shown.has(w.id)).map(w => w.id), ...missing];
  const depth = depths(ids, before);
  const looping = new Set(m.cycles.flat());
  return {
    known: m.loaded.dashboard, edges, cycles: m.cycles,
    nodes: ids.map(id => ({ id, worker: m.workerById.get(id) ?? null, depth: depth.get(id) ?? 0, inCycle: looping.has(id) })),
  };
}

export interface BlockingTrace {
  /** The workers at the end of the chain, and what holds each of them. */
  roots: { workerId: string; blocking: Blocking | null; link: Link; path: string[] }[];
  /** Loops on the way: nothing in them can start. */
  cycles: string[][];
  /** Dependencies on the way that aren't in this project's data. */
  missing: string[];
}
/** Follow a blocked worker's open dependencies to whoever really holds it up. `path` starts at the worker. */
export function traceBlocking(m: ProjectModel, workerId: string): BlockingTrace {
  const out: BlockingTrace = { roots: [], cycles: [], missing: [] };
  if (!m.workerById.has(workerId)) return out;
  const from = new Map<string, string | null>([[workerId, null]]);
  const loopOf = new Map(m.cycles.flatMap(g => g.map(id => [id, g] as const)));
  for (const id of from.keys()) { // a Map also walks what is added on the way
    const w = m.workerById.get(id);
    if (!w) { out.missing.push(id); continue; }
    const loop = loopOf.get(id);
    if (loop && !out.cycles.includes(loop)) out.cycles.push(loop);
    const next = w.status === "queued" ? (w.dependencies ?? []).filter(d => d.state !== "done") : [];
    for (const d of next) if (!from.has(d.id)) from.set(d.id, id);
    if (next.length) continue;
    const path: string[] = [];
    for (let at: string | null = id; at; at = from.get(at) ?? null) path.push(at);
    out.roots.push({ workerId: id, blocking: w.blocking, link: w.link, path: path.reverse() });
  }
  return out;
}

// ---- Monitor ----
export interface MonitorRow { worker: WorkerModel; /** Milliseconds, null when no event is known. */ sinceEvent: number | null; sinceObservation: number | null }
export interface MonitorData {
  connected: boolean;
  dashboardAt: number | null;
  dashboardStale: boolean | null;
  counts: Counts;
  capacity: ProjectModel["capacity"];
  running: MonitorRow[];
  unconfirmed: MonitorRow[];
  waiting: MonitorRow[];
  held: MonitorRow[];
  unmatchedHolds: ProjectModel["unmatchedHolds"];
  issues: Issue[];
}
export function selectMonitor(m: ProjectModel): MonitorData {
  const age = (at: number | undefined) => (at === undefined ? null : Math.max(0, m.now - at));
  const rows = listed(m).map((worker): MonitorRow => ({
    worker, sinceEvent: age(worker.lastConfirmedEvent?.at), sinceObservation: age(worker.lastObservation?.at),
  }));
  const state = (s: ActivityState) => rows.filter(r => r.worker.activity.state === s);
  return {
    connected: m.connected, dashboardAt: m.dashboardAt, dashboardStale: m.dashboardStale, counts: counts(m), capacity: m.capacity,
    running: state("running"), unconfirmed: state("unconfirmed"), waiting: state("waiting"),
    held: rows.filter(r => r.worker.hold.state === "held"), unmatchedHolds: m.unmatchedHolds, issues: m.issues,
  };
}

// ---- Timeline ----
export interface TimelineData { events: TimelineEvent[]; /** How many match, shown or not. */ total: number }
/** Messages are left out unless asked for: they are the conversation. */
export function selectTimeline(m: ProjectModel, o: { workerId?: string; kinds?: TimelineEvent["kind"][]; limit?: number } = {}): TimelineData {
  const all = m.events.filter(e => (o.kinds ? o.kinds.includes(e.kind) : e.kind !== "message") && (!o.workerId || e.workerId === o.workerId));
  return { events: all.slice(0, Math.max(0, o.limit ?? 200)), total: all.length };
}

// ---- Review ----
export interface ReviewData { worker: WorkerModel; evidence: ReviewEvidence }
/** Null when the worker isn't in this project's data. */
export function selectReview(m: ProjectModel, workerId: string): ReviewData | null {
  const worker = m.workerById.get(workerId);
  return worker ? { worker, evidence: worker.review } : null;
}
/** Every listed implementation, latest verdict first. */
export function selectReviews(m: ProjectModel): ReviewData[] {
  return m.workers.filter(w => !w.archived && w.role.kind === "worker").map(worker => ({ worker, evidence: worker.review }))
    .sort((a, b) => (b.evidence.latest?.at ?? 0) - (a.evidence.latest?.at ?? 0));
}
