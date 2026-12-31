// Joins the app's snapshots of one project into one model. Pure: no store, no request, no clock,
// and the input is never changed.
import type { DashTask, Decision, DispatchHold, Item, Thread, ThreadView, WorkerRow } from "../../api.svelte";
import { activityOf, chatLink, deviceOf, endUnknown, exactRevision, lastEvent, neverSent, publicationOf, reviewEvidence, SESSION_CONFLICT, signoffRevision, signoffSha, threadLink, time, verdictOf } from "./evidence";
import { cycles } from "./graph";
import type {
  Activity, Blocking, DecisionModel, Dependency, Hold, Issue, ModelInput, Observation, ProjectModel, Role, SeatModel, Stage,
  TimelineEvent, Verdict, WorkerModel,
} from "./types";

/** The dashboard reads every few seconds while it is open. Older than this, its stages are history. */
export const DASHBOARD_FRESH_MS = 30_000;

/**
 * `requeue_refused_cloud`: a Codex launch that made no task goes back to the queue as run 0. Such a
 * record is newer than the failed run it replaces, although its number is lower.
 */
function refusedLaunch(a: Thread, b: Thread): boolean {
  if (a.generation !== 0 || !a.cloud || a.backend !== "codex" || a.session_id || b.session_id) return false;
  const by = (a.updated_at ?? 0) - (b.updated_at ?? 0);
  return by > 0 || (by === 0 && b.status === "failed");
}

/** Negative when `a` is the older record of the same worker, 0 when nothing orders them. */
function order(a: Thread, b: Thread): number {
  if (a.generation !== undefined && b.generation !== undefined && a.generation !== b.generation) {
    if (refusedLaunch(a, b)) return 1;
    if (refusedLaunch(b, a)) return -1;
    // Otherwise a later run always wins, whatever the clock said.
    return a.generation - b.generation;
  }
  return (a.updated_at ?? 0) - (b.updated_at ?? 0);
}

/** Whether a turn that the older record doesn't show as over ended since. An earlier turn's result says nothing about it. */
const newTurnEnded = (before: string, after: string) => before !== after &&
  (after === "failed" || (after === "stopped" && !["idle", "failed", "usage_limit", "done"].includes(before)));

/** What the loaded copies of one conversation say together. */
interface History {
  /** The copy that the entries start from. */
  view: ThreadView;
  /** Oldest first, or null when no copy has any loaded. */
  items: Item[] | null;
  hasOlder: boolean;
  /** Another copy proves that the conversation went on after these entries. */
  behind: boolean;
}

/**
 * `thread_view` puts the conversation's own counter (`history_rev`) in the revision. Each added, changed or removed
 * entry raises it, while a review or an expired request leaves the worker's `updated_at` alone. The app clears the
 * revision of a page that it changed itself.
 */
function historyRevision(v: ThreadView): { at: number; limit: unknown } | null {
  try {
    const r: unknown = JSON.parse(v.revision);
    return Array.isArray(r) && r.length === 4 && r[0] === v.thread.id && Number.isSafeInteger(r[3]) ? { at: r[3], limit: r[2] } : null;
  } catch { return null; }
}

/** From here on a page has every entry. Open requests from before it are pinned to its top. */
function pageStart(v: ThreadView, items: readonly Item[]): number {
  if (!v.has_older) return -Infinity;
  return items.find(i => i.kind !== "approval" && i.kind !== "user")?.created_at ?? Infinity;
}

/** The newest entries of a conversation, whichever copy of the worker's record came with them. */
function reconcile(copies: readonly ThreadView[]): History {
  const all = copies.map(view => ({ view, items: loadedItems(view), revision: historyRevision(view)?.at ?? null }));
  const newest = all.reduce((at, c) => Math.max(at, c.revision ?? -1), -1);
  const read = all.filter(c => c.items !== null) as { view: ThreadView; items: Item[]; revision: number | null }[];
  if (!read.length) return { view: copies.reduce((a, b) => (order(b.thread, a.thread) >= 0 ? b : a)), items: null, hasOlder: false, behind: false };
  const end = (items: readonly Item[]) => items.reduce((at, i) => Math.max(at, i.created_at), 0);
  // Without a counter on both, the copy with the later entries.
  let base = read.reduce((a, b) => {
    const by = (b.revision !== null && a.revision !== null ? b.revision - a.revision || b.items.length - a.items.length : 0) ||
      (b.revision !== null ? 1 : 0) - (a.revision !== null ? 1 : 0) || end(b.items) - end(a.items) || order(b.view.thread, a.view.thread);
    return by >= 0 ? b : a;
  });
  // The counter puts numbered copies in order, so only one without a number can add something.
  const loose = read.filter(c => c !== base && c.revision === null);
  // A page that starts after everything in the others: what lies between isn't loaded.
  for (const c of loose) if (c.items.length && pageStart(c.view, c.items) > end(base.items)) base = c;
  const items = [...base.items], start = pageStart(base.view, base.items), ids = new Set(items.map(i => i.id));
  for (const c of loose) {
    for (const i of c.items) {
      if (ids.has(i.id) || i.created_at < start) continue;
      ids.add(i.id);
      const next = items.findIndex(o => o.created_at > i.created_at);
      items.splice(next < 0 ? items.length : next, 0, i);
    }
  }
  return { view: base.view, items, hasOlder: base.view.has_older, behind: newest > (base.revision ?? -1) };
}

interface Source { thread: Thread; running: boolean }
interface Known {
  thread: Thread | null;
  row: WorkerRow | null;
  history: History | null;
  task: DashTask | null;
  /** Null: no process evidence for this run, or it contradicts itself. */
  running: boolean | null;
  conflict: boolean;
  /** Records of the same time that name different branches or pull requests. */
  recordConflict: boolean;
}

/** No model means the account's default, which is another choice than any named one. */
const sameModel = (a: { model: string | null }, b: { model: string | null }) => (a.model || null) === (b.model || null);
const sameRunner = (a: Thread, b: Thread) =>
  a.generation === b.generation && a.backend === b.backend && a.cloud === b.cloud && a.account_id === b.account_id && sameModel(a, b);

/**
 * The dashboard names no run. A later record with another provider, model or start is one, though
 * (`begin_local_registration`), and what the older run's process or stream showed ends with it.
 */
const switched = (task: DashTask, t: Thread) => task.backend !== t.backend || task.cloud !== t.cloud ||
  !sameModel(task, t) || (!!task.started_at && !!t.started_at && task.started_at !== t.started_at);

/** A monitor write never moves `updated_at`, so monitors are ordered by what they saw themselves. */
function monitorClock({ cloud_monitor: m }: Thread): number {
  return m ? Math.max(m.since, m.last_event ?? 0, m.last_activity ?? 0, m.last_busy ?? 0, m.last_check ?? 0, m.transport_error ?? 0) : 0;
}

/** The newest record of a worker, and process evidence only from the same run and status. */
function newest(sources: Source[], now: number): Pick<Known, "thread" | "running" | "conflict" | "recordConflict"> {
  if (!sources.length) return { thread: null, running: null, conflict: false, recordConflict: false };
  // On a tie the later source: the open conversation gets live events the list may not have yet.
  const top = sources.reduce((best, s) => (order(s.thread, best.thread) >= 0 ? s : best));
  const ties = sources.filter(s => order(s.thread, top.thread) === 0);
  const live = (t: Thread) => activityOf({ ...t, status: "working" }, true, now).state === "running";
  const seen = sources.filter(s => sameRunner(s.thread, top.thread)).map(s => s.thread).reduce((best, t) => {
    if (t === best) return best;
    const by = monitorClock(t) - monitorClock(best);
    if (live(t) === live(best)) return by > 0 ? t : best;
    // A stream counts as live only over an older sighting, and never over a newer record.
    const [on, off] = live(t) ? [t, best] : [best, t];
    return monitorClock(on) > monitorClock(off) && order(on, off) >= 0 ? on : off;
  }, top.thread);
  return {
    thread: seen === top.thread ? seen : { ...top.thread, cloud_monitor: seen.cloud_monitor, cloud_status: seen.cloud_status },
    running: ties.every(s => s.running === top.running && sameRunner(s.thread, top.thread)) ? top.running : null,
    conflict: ties.some(s => s.thread.status !== top.thread.status || !sameRunner(s.thread, top.thread)),
    recordConflict: ties.some(s => s.thread.branch !== top.thread.branch || s.thread.pr_url !== top.thread.pr_url),
  };
}

// As `isReviewer` in reviewers.ts, which can't be used here: it reads the live store.
const REVIEW_TITLE = /^re-?view\b/i;
const RUNS_NEXT = ["queued", "starting", "working", "waiting_for_you", "cloud_pending"];
/** The reviewers that `dashboard::snapshot` counts as active. */
const REVIEWING = ["queued", "starting", "working", "waiting_for_you"];

/** Whether `dashboard::stage` can give this stage for this verdict and these reviewers. Null: not known. */
function fitsReviews(stage: DashTask["stage"], status: string, verdict: Verdict["outcome"] | null, reviewing: boolean | null): boolean {
  const web = status === "cloud_pending";
  const failed = web ? ["correcting"] : ["correcting", "review_failed"];
  const quiet = web ? ["running"] : verdict === "passed" ? ["verified"] : ["awaiting_review", "unreviewed", "finished"];
  if (![...failed, ...quiet, "in_review", ...(web ? [] : ["verified", "awaiting_review", "unreviewed", "finished"])].includes(stage)) return true; // not about reviews
  if (verdict === "unknown") return false;
  // A failed verdict outranks an active reviewer.
  if (verdict === "failed") return failed.includes(stage);
  return reviewing !== null && (reviewing ? stage === "in_review" : quiet.includes(stage));
}
const byNumber = (a: { number: number | null; id: string }, b: { number: number | null; id: string }) =>
  (a.number ?? Infinity) - (b.number ?? Infinity) || (a.id < b.id ? -1 : a.id > b.id ? 1 : 0) || 0;

export function buildProjectModel(input: ModelInput): ProjectModel {
  const { projectId, now } = input;
  const connected = input.connected !== false;
  const issues: Issue[] = [];
  const issue = (code: Issue["code"], workerId: string | null, detail: string) => void issues.push({ code, workerId, detail });

  // ---- Only this project's snapshots ----
  const own = <T,>(value: T | null | undefined, project: (v: T) => string | null | undefined, name: string): T | null => {
    if (!value) return null;
    if (project(value) === projectId) return value;
    issue("foreign_snapshot", null, `The ${name} belongs to another project.`);
    return null;
  };
  const project = own(input.project, p => p.id, "project");
  const dashboard = own(input.dashboard, d => d.project_id, "dashboard");
  const seatsOf = (c: NonNullable<ModelInput["chat"]>) => [c.coordinator, c.reviewer].filter(t => t !== null);
  let chat = input.chat ?? null;
  if (chat && seatsOf(chat).some(t => t.project_id !== projectId)) {
    chat = null;
    issue("foreign_snapshot", null, "The project chat belongs to another project.");
  }
  const seatIds = new Set(chat ? seatsOf(chat).map(t => t.id) : []);

  const dashboardAt = dashboard ? time(dashboard.generated_at, now) : null;
  const dashboardStale = dashboard ? !connected || dashboardAt === null || now - dashboardAt > DASHBOARD_FRESH_MS : null;
  if (dashboardStale) issue("dashboard_stale", null, "The orchestration snapshot is old, so its stages may have changed.");

  // ---- One record per worker ----
  const rows = new Map<string, WorkerRow>();
  const sources = new Map<string, Source[]>();
  const foreign = new Set<string>();
  for (const r of input.workers ?? []) {
    if (r.thread.project_id !== projectId) foreign.add(r.thread.id);
    if (r.thread.project_id !== projectId || r.thread.kind !== "worker") continue;
    push(sources, r.thread.id, r);
    const before = rows.get(r.thread.id);
    if (before) issue("duplicate_worker", r.thread.id, "The worker list has this worker twice. The newer record is used.");
    if (!before || order(r.thread, before.thread) >= 0) rows.set(r.thread.id, r);
  }
  const copies = new Map<string, ThreadView[]>();
  for (const v of input.views ?? []) {
    if (v.thread.project_id !== projectId || v.thread.kind !== "worker") continue;
    push(sources, v.thread.id, v);
    if (v.items.some(i => i.thread_id !== v.thread.id)) issue("foreign_item", v.thread.id, "Its conversation has entries of another one. They are left out.");
    push(copies, v.thread.id, v);
  }
  const tasks = new Map<string, DashTask>();
  for (const t of dashboard?.tasks ?? []) {
    if (foreign.has(t.id)) {
      issue("foreign_snapshot", null, "The dashboard lists a worker of another project.");
      continue;
    }
    const before = tasks.get(t.id);
    if (before) issue("duplicate_worker", t.id, "The dashboard has this worker twice. The newer record is used.");
    if (!before || (t.updated_at ?? 0) >= (before.updated_at ?? 0)) tasks.set(t.id, t);
  }

  const known = new Map<string, Known>();
  for (const id of new Set([...rows.keys(), ...copies.keys(), ...tasks.keys()])) {
    const row = rows.get(id) ?? null, history = copies.has(id) ? reconcile(copies.get(id)!) : null, task = tasks.get(id) ?? null;
    known.set(id, { row, history, task, ...newest(sources.get(id) ?? [], now) });
  }
  const isKnown = (id: string) => known.has(id);

  // ---- Decisions and holds, by worker ----
  const decided = new Map<string, Decision>();
  for (const list of [input.decisions, chat?.decisions, ...[...copies.values()].flat().map(v => v.decisions)]) {
    for (const d of list ?? []) {
      // An answer is final, so an older copy without it never reopens the question.
      if (d.project_id === projectId && (d.answer !== null || !decided.has(d.id))) decided.set(d.id, d);
    }
  }
  const requests = new Map<string, Decision[]>();
  for (const d of decided.values()) if (d.signoff_for) push(requests, d.signoff_for, d);
  // `resolve_signoff` writes the answer and the worker's entry together, so an entry closes an older copy of its request.
  const signed = new Set<string>(), invalidated = new Set<string>();
  // It writes that entry only for the worker's latest request, so every other one from before the entry was replaced.
  const replaced = new Set<string>();
  for (const v of input.views ?? []) {
    if (v.thread.project_id !== projectId) continue;
    for (const i of loadedItems(v) ?? []) {
      if (i.kind === "signoff" && typeof i.data?.decision === "string" && decided.get(i.data.decision)?.signoff_for === v.thread.id) signed.add(i.data.decision);
      if (i.kind === "signoff" && typeof i.data?.decision === "string") {
        for (const d of requests.get(v.thread.id) ?? []) if (d.id !== i.data.decision && d.ts < i.created_at) replaced.add(d.id);
      }
      if (i.kind === "review" && (i.status === "stale" || i.data?.invalidated === true)) invalidated.add(i.id);
    }
  }
  const isOpen = (d: Decision) => d.answer === null && !signed.has(d.id);
  // `latest`: only the newest request of a worker can still be approved.
  const superseded = new Set([...requests.values()].flatMap(list => {
    const newest = list.reduce((at, d) => Math.max(at, d.ts), 0);
    return list.filter(d => d.ts < newest || replaced.has(d.id)).map(d => d.id);
  }));
  const asked = new Set<string>();
  for (const d of decided.values()) if (isOpen(d) && !superseded.has(d.id)) asked.add(d.signoff_for ?? d.thread_id);
  const visuals = new Map((input.visuals ?? []).filter(v => v.project_id === projectId).map(v => [v.id, v]));
  const holds = new Map<string, DispatchHold>();
  const unmatched = new Map<string, DispatchHold>();
  for (const h of input.holds?.rows ?? []) {
    if (h.hold.project !== projectId) continue;
    if (foreign.has(h.hold.id)) {
      issue("foreign_snapshot", null, "The holds list names a worker of another project.");
      continue;
    }
    // Pages read at different times can repeat a worker. `row` only grows.
    const to = isKnown(h.hold.id) ? holds : unmatched, before = to.get(h.hold.id);
    if (!before || h.hold.row >= before.hold.row) to.set(h.hold.id, h);
  }

  // ---- What each worker is, on its own ----
  const merged = new Map<string, {
    status: string; conflict: boolean; activity: Activity; stage: Stage | null; hold: Hold;
    branch: string | null; prUrl: string | null; recordConflict: boolean;
    /** Whether a worker marked done settles the ones that wait for it (`completion::satisfied`). */
    settled: Dependency["state"];
    /** The dashboard's record is of a later run than `thread`, whose process and monitor say nothing about it. */
    laterRun: boolean;
  }>();
  for (const [id, k] of known) {
    const { thread, task } = k;
    let status: string = thread?.status ?? task!.status, conflict = k.conflict, running = k.running, stageCurrent = !dashboardStale;
    const by = thread && task ? (task.updated_at ?? 0) - (thread.updated_at ?? 0) : 0;
    const other = !!thread && !!task && switched(task, thread), laterRun = other && by > 0;
    if (laterRun) running = null;
    if (thread && task && (task.status !== thread.status || other)) {
      if (by > 0) { status = task.status; running = null; } // the process was seen under another status
      else {
        stageCurrent = false;
        if (by === 0) conflict = true;
      }
    }
    if (conflict) {
      stageCurrent = false;
      issue("status_conflict", id, "Two records of the same time give this worker different statuses or providers.");
    }
    // The later record's branch and pull request, as with the status.
    let source: { branch: string | null; pr_url: string | null } = thread ?? task!, recordConflict = k.recordConflict;
    if (thread && task) {
      if (by > 0) { source = task; recordConflict = false; }
      else if (by === 0) recordConflict ||= task.branch !== thread.branch || task.pr_url !== thread.pr_url;
    }
    if (recordConflict) issue("record_conflict", id, "Two records of the same time name different branches or pull requests.");
    const activity: Activity = conflict ? { state: "unconfirmed", reason: "sources_disagree" }
      : activityOf({
        ...(laterRun ? {} : thread ?? {}),
        // What the monitor showed before Council lost the task doesn't tell how it ended.
        ...(by > 0 && (endUnknown(task!.error) || newTurnEnded(thread!.status, status)) ? { cloud_monitor: null } : {}), status, error: by > 0 || !thread ? task!.error : thread.error,
        cloud: laterRun || !thread ? task!.cloud : thread.cloud, backend: laterRun || !thread ? task!.backend : thread.backend,
      } as Parameters<typeof activityOf>[0], running, now, connected);
    // The queue phase was read together with the dashboard's record, and counts only while nothing newer is known.
    const phaseKnown = !!task && !dashboardStale && !conflict && by >= 0 && task.status === status;
    const hold = holdOf(holds.get(id), task, laterRun ? null : thread, conflict ? null : status, !!input.holds?.complete, phaseKnown, activity.state === "running");
    const phase = task?.queue_phase ?? null;
    // `completion::phase`: giving up a reservation removes its queue row and never settles the work. Only a cloud
    // launch without a session, or with two, can end that way, and the dashboard doesn't tell it from a direct launch.
    const maybeRetired = phase === null && !!thread && !laterRun && thread.cloud && (!thread.session_id || !!thread.error?.startsWith(SESSION_CONFLICT));
    const settled = conflict ? "unknown" : status !== "done" || hold.state === "held" ? "open"
      : phase === "done" ? "done" : phase === null ? (maybeRetired ? "unknown" : "done") : phaseKnown ? "open" : "unknown";
    // A mark of done with an unsettled launch behind it is a contradiction.
    if (task?.stage === "done" && settled !== "done") stageCurrent = false;
    merged.set(id, {
      status, conflict, activity, hold, settled, laterRun, recordConflict, stage: task && { value: task.stage, current: stageCurrent },
      branch: recordConflict ? null : source.branch, prUrl: recordConflict ? null : source.pr_url,
    });
  }

  const reviewTarget = (k: Known) => k.row?.review_of ?? k.task?.review_of ?? null;
  const roleOf = (id: string, k: Known): Role => {
    const target = reviewTarget(k);
    if (target && !isKnown(target)) issue("foreign_review_target", id, "The worker it reviews isn't in this project's data.");
    if (target || k.task?.task_kind === "review") return { kind: "reviewer", reviewOf: target && isKnown(target) ? target : null, basis: "record" };
    const t = k.thread;
    if (t?.profile === "read_only" && REVIEW_TITLE.test(t.title)) return { kind: "reviewer", reviewOf: null, basis: "title" };
    return { kind: "worker", reviewOf: null, basis: "record" };
  };

  // ---- Dependencies ----
  const openNext = new Map<string, string[]>();
  const dependencies = new Map<string, Dependency[]>();
  const dependents = new Map<string, string[]>();
  const reviewers = new Map<string, string[]>();
  for (const [id, k] of known) {
    const target = reviewTarget(k);
    if (target && isKnown(target)) push(reviewers, target, id);
    if (!k.task) continue;
    const list = [...new Set(k.task.dependencies)].map((to): Dependency => {
      const m = merged.get(to), t = known.get(to);
      if (!m || !t) {
        issue("missing_dependency", id, "It depends on a task that isn't in this project's data.");
        return { id: to, state: "unknown", number: null, title: null };
      }
      push(dependents, to, id);
      return {
        id: to, state: m.settled,
        number: t.thread?.number ?? t.task?.number ?? null, title: t.thread?.title ?? t.task?.title ?? null,
      };
    });
    dependencies.set(id, list);
    // The dashboard goes by the mark alone, so its "ready" or "blocked" can contradict the parents.
    const stage = merged.get(id)!.stage, clear = list.every(d => d.state === "done");
    if (stage && ((stage.value === "ready" && !clear) || (stage.value === "blocked" && clear))) stage.current = false;
    openNext.set(id, list.filter(d => d.state !== "done").map(d => d.id));
  }
  const numberOf = (id: string) => known.get(id)?.thread?.number ?? known.get(id)?.task?.number ?? null;
  // A finished worker no longer waits, so a loop through it holds nobody up.
  const ids = [...known.keys()].filter(id => merged.get(id)!.status !== "done");
  const loops = cycles(ids, openNext).map(g => g.sort((a, b) => byNumber({ id: a, number: numberOf(a) }, { id: b, number: numberOf(b) })));
  loops.sort((a, b) => byNumber({ id: a[0], number: numberOf(a[0]) }, { id: b[0], number: numberOf(b[0]) }));
  const loopOf = new Map(loops.flatMap(g => g.map(id => [id, g] as const)));
  for (const g of loops) issue("dependency_cycle", g[0], `${g.length} unfinished workers wait for each other.`);

  // ---- The workers ----
  const workers: WorkerModel[] = [];
  // Only local workers share these slots, and only a fresh dashboard counts them.
  const slotsFull = !!dashboard && !dashboardStale && dashboard.summary.free_slots === 0;
  for (const [id, k] of known) {
    const { thread, task, row, history } = k;
    const { status, conflict, activity, stage, hold, settled, branch, prUrl, recordConflict, laterRun } = merged.get(id)!;
    const items = history?.items ?? null, view = history?.view;
    // The later record. Of a later run only the dashboard's own fields are known.
    const record = thread && !laterRun && (task?.updated_at ?? 0) <= (thread.updated_at ?? 0) ? thread : task ?? thread!;
    const { cloud, backend } = laterRun || !thread ? task! : thread;
    const generation = laterRun ? null : thread?.generation ?? null;

    const updated = Math.max(thread?.updated_at ?? 0, task?.updated_at ?? 0);
    if (updated && time(updated, now) === null) issue("future_timestamp", id, "Its record is dated in the future, so that time is ignored.");
    const role = roleOf(id, k);

    let dashboardVerdict: Verdict | null = null;
    if (task?.latest_review) {
      const v = task.latest_review;
      const reviewer = v.by_thread && isKnown(v.by_thread) ? v.by_thread : null;
      dashboardVerdict = {
        outcome: v.passed ? "passed" : "failed", // Read without `expected_sha`, so nothing shows that it names one exact commit.
        revision: null, recordedCommit: v.commit, branch: null, summary: v.summary,
        reviewerId: reviewer, reviewerLabel: null, at: time(v.at, now), source: "dashboard", link: threadLink(projectId, id),
      };
    }
    const { evidence, orderConflict, verdictConflict, unsure } = reviewEvidence({
      projectId, workerId: id, visual: thread?.visual ?? null, recordConflict, branch, prUrl, items,
      laterRun: !!view && (laterRun || history!.behind || order(view.thread, thread!) < 0 || (task?.updated_at ?? 0) > (view.thread.updated_at ?? 0)), hasOlder: !!history && (history.hasOlder || history.behind), dashboardVerdict,
      dashboardAt: task ? dashboardAt : null, invalidated,
      requests: requests.get(id) ?? [], superseded, requestsLoaded: !!input.decisions, visuals, knownWorker: isKnown, now,
    });
    if (orderConflict) issue("review_order", id, "Its reviews are saved in another order than their times, so which one counts is unknown.");
    if (verdictConflict) issue("review_conflict", id, "The dashboard and the conversation give its latest review different contents.");
    // The dashboard's stage follows the verdict and the reviewers it read. Beside other ones it is history.
    if (stage && role.reviewOf === null) {
      const states = (reviewers.get(id) ?? []).map(r => merged.get(r)!);
      const active = states.some(m => !m.conflict && REVIEWING.includes(m.status)) ? true : states.some(m => m.conflict) ? null : false;
      if (!fitsReviews(stage.value, status, unsure ? "unknown" : evidence.standing?.outcome ?? null, active)) stage.current = false;
    }
    const stageNow = stage?.current ? stage.value : null;

    const deps = dependencies.get(id) ?? null;
    const reviewing = (reviewers.get(id) ?? []).filter(r => RUNS_NEXT.includes(merged.get(r)!.status));
    workers.push({
      id, projectId, number: thread?.number ?? task?.number ?? null, title: thread?.title ?? task!.title,
      status, statusConflict: conflict, activity, role, stage, backend,
      model: record.model,
      // The row may predate an account switch. Never show the wrong name.
      accountName: row && !laterRun && (!thread || row.thread.account_id === thread.account_id) ? row.account_name : null,
      device: thread && !laterRun ? deviceOf(thread) : cloud ? { kind: "cloud", provider: backend } : { kind: "unknown" },
      branch, prUrl, generation, archived: row?.archived ?? task?.archived ?? false,
      startedAt: time(record.started_at, now),
      readySince: stageNow === "ready" ? time(task!.ready_since, now) : null,
      activityText: record.last_activity,
      error: record.error,
      lastConfirmedEvent: lastEvent(laterRun ? null : thread, items ?? [], now),
      lastObservation: observation(laterRun ? null : thread, updated, dashboardAt && task ? dashboardAt : null, now),
      dependencies: deps, dependents: dependents.get(id) ?? [], reviewers: reviewers.get(id) ?? [], hold,
      blocking: blockingOf(status, stageNow, hold, asked.has(id), deps, loopOf.get(id) ?? null, reviewing, id, settled, slotsFull && !cloud),
      review: evidence, link: threadLink(projectId, id), createdBy: thread?.created_by ?? null,
    });
  }
  workers.sort(byNumber);
  const workerById = new Map(workers.map(w => [w.id, w]));

  // ---- The project chat ----
  /** Seats with a later record than the loaded chat's. */
  const overtaken = new Set<string>();
  const seat = (kind: "coordinator" | "chat_reviewer"): SeatModel | null => {
    const role: Role = { kind, reviewOf: null, basis: "record" };
    const t = kind === "coordinator" ? chat?.coordinator : chat?.reviewer;
    const s = dashboard?.seats.find(s => s.kind === (kind === "coordinator" ? "coordinator" : "reviewer"));
    if (t) {
      // The dashboard's later record ends what this chat's older copy showed.
      const by = s ? (s.updated_at ?? 0) - (t.updated_at ?? 0) : -1, differs = !!s && (s.status !== t.status || s.backend !== t.backend);
      if (s && by > 0) {
        overtaken.add(t.id);
        if (differs) {
          const same = s.backend === t.backend;
          return {
            role, id: t.id, status: s.status, activity: activityOf({ ...(same ? t : {}), status: s.status, cloud: t.cloud, backend: s.backend } as Thread, null, now, connected),
            backend: s.backend, device: deviceOf({ ...t, backend: s.backend }), lastConfirmedEvent: lastEvent(same ? t : null, chat!.items.filter(i => i.thread_id === t.id), now),
            lastObservation: observation(same ? t : null, s.updated_at ?? 0, dashboardAt, now), link: chatLink(projectId),
          };
        }
      }
      const running = kind === "coordinator" ? chat!.coordinator_running : chat!.reviewer_running;
      return {
        role, id: t.id, status: t.status, activity: by === 0 && differs ? { state: "unconfirmed", reason: "sources_disagree" } : activityOf(t, running, now, connected), backend: t.backend, device: deviceOf(t),
        lastConfirmedEvent: lastEvent(t, chat!.items.filter(i => i.thread_id === t.id), now),
        lastObservation: observation(t, t.updated_at ?? 0, null, now), link: chatLink(projectId),
      };
    }
    // A loaded chat without the seat means there is none. The dashboard knows a seat's status, not its process.
    if (chat || !s) return null;
    return {
      role, id: null, status: s.status, activity: activityOf({ status: s.status, cloud: false, backend: s.backend } as Thread, null, now, connected),
      backend: s.backend, device: { kind: "unknown" }, lastConfirmedEvent: null,
      lastObservation: observation(null, s.updated_at ?? 0, dashboardAt, now), link: chatLink(projectId),
    };
  };

  const decisions = [...decided.values()].map((d): DecisionModel => {
    const about = d.signoff_for ?? d.thread_id;
    return {
      id: d.id, kind: d.signoff_for ? (d.concept_only ? "concept" : "signoff") : "question", question: d.question, askedBy: d.asked_by,
      open: isOpen(d), superseded: superseded.has(d.id), askedIn: d.thread_id, workerId: isKnown(about) ? about : null, revision: signoffSha(d.signoff_sha), at: time(d.ts, now),
      // Asked in a worker: there. Otherwise its card is in the project chat.
      link: isKnown(d.thread_id) ? threadLink(projectId, d.thread_id) : chatLink(projectId),
    };
  }).sort(newestFirst);

  // ---- What happened ----
  const events = new Map<string, TimelineEvent>();
  const openApprovals: ProjectModel["openApprovals"] = [];
  const add = (e: TimelineEvent) => { if (!events.has(e.id)) events.set(e.id, e); };
  // `close_open_approvals` sends no event, so an open card counts only while its own run is still waiting,
  // and only from the latest read: the same run may have been answered since and wait for something else.
  const asking = new Set<string>();
  for (const [id, { history, thread }] of known) {
    if (!history || history.behind) continue;
    const v = history.view, t = thread!;
    if (merged.get(id)!.activity.state === "waiting" && v.running && v.thread.status === "waiting_for_you" &&
      v.thread.generation !== undefined && v.thread.generation === t.generation && v.thread.account_id === t.account_id &&
      order(v.thread, t) === 0 && (known.get(id)!.task?.updated_at ?? 0) <= (v.thread.updated_at ?? 0)) asking.add(id);
  }
  const coordinator = seat("coordinator"), chatReviewer = seat("chat_reviewer");
  for (const s of [coordinator, chatReviewer]) if (s?.id && s.activity.state === "waiting" && !overtaken.has(s.id)) asking.add(s.id);
  // A page can hold an entry twice. One copy that was answered settles it.
  const cards = new Set<string>(), closed = new Set<string>();
  for (const i of [...(input.views ?? []).flatMap(v => (v.thread.project_id === projectId ? loadedItems(v) ?? [] : [])), ...(chat?.items ?? [])]) {
    if (i.kind === "approval" && i.status !== "open") closed.add(i.id);
  }
  const addItem = (i: Item, workerId: string | null) => {
    const kind = itemKind(i, now);
    const link = workerId ? threadLink(projectId, workerId, i.id) : chatLink(projectId, i.id);
    if (i.kind === "approval" && i.status === "open" && asking.has(i.thread_id) && !cards.has(i.id) && !closed.has(i.id)) {
      cards.add(i.id);
      openApprovals.push({ itemId: i.id, threadId: i.thread_id, workerId, text: i.text, at: time(i.created_at, now), link });
    }
    if (!kind) return;
    add({
      id: "item:" + i.id, kind, at: time(i.created_at, now), workerId, label: i.label, text: i.text, status: kind === "review" ? outcomeOf(i, workerId) : i.status, link,
      revision: kind === "publication" ? publicationOf(i, now)!.revision : kind === "review" ? verdictOf(i, projectId, isKnown, now).revision : kind === "signoff" ? signedRevision(i, workerId) : null,
    });
  };
  const outcomeOf = (i: Item, workerId: string | null) => {
    const judged = workerId ? workerById.get(workerId)!.review.history.find(v => v.link.itemId === i.id) : null;
    return (judged ?? verdictOf(i, projectId, isKnown, now)).outcome;
  };
  // The entry that Review judged gets the commit Review found, so the two never differ.
  const signedRevision = (i: Item, workerId: string | null) => {
    const judged = workerId ? workerById.get(workerId)!.review.signoff : null;
    return judged?.link?.itemId === i.id ? judged.revision : signoffRevision(i);
  };
  for (const [id, { history }] of known) for (const i of history?.items ?? []) addItem(i, id);
  for (const i of chat?.items ?? []) if (seatIds.has(i.thread_id)) addItem(i, null);
  for (const w of workers) {
    const v = w.review.latest;
    if (v?.source === "dashboard") {
      add({ id: `verdict:${w.id}:${v.at}`, kind: "review", at: v.at, workerId: w.id, label: v.reviewerLabel ?? "", text: v.summary, status: v.outcome, revision: v.revision, link: v.link });
    }
  }
  for (const d of decisions) {
    add({ id: "decision:" + d.id, kind: "decision", at: d.at, workerId: d.workerId, label: d.askedBy, text: d.question, status: d.open ? "open" : "answered", revision: d.revision, link: d.link });
  }
  for (const v of visuals.values()) {
    const workerId = v.thread_id && isKnown(v.thread_id) ? v.thread_id : null;
    add({ id: "visual:" + v.id, kind: "visual", at: time(v.created_at, now), workerId, label: v.by_label, text: v.caption, status: v.status, revision: null, link: workerId ? threadLink(projectId, workerId) : chatLink(projectId) });
  }
  // The log holds what Council set out to do. It doesn't say whether that worked, so no status.
  for (const a of dashboard?.actions ?? []) {
    if (!isKnown(a.thread_id)) continue;
    add({ id: `action:${a.thread_id}:${a.action}:${a.sha}:${a.at}`, kind: "action", at: time(a.at, now), workerId: a.thread_id, label: a.action, text: a.detail ?? "", status: null, revision: exactRevision(a.sha), link: threadLink(projectId, a.thread_id) });
  }

  const s = dashboard?.summary;
  return {
    projectId, projectName: project?.name ?? null, now, connected,
    loaded: { workers: !!input.workers, dashboard: !!dashboard, chat: !!chat, holds: !!input.holds?.complete },
    dashboardAt, dashboardStale, coordinator, chatReviewer, workers, workerById, decisions,
    unmatchedHolds: [...unmatched.values()], cycles: loops, events: [...events.values()].sort(newestFirst), openApprovals,
    capacity: s && !dashboardStale ? { maxWorkers: s.max_workers, localRunning: s.local_running_all, freeSlots: s.free_slots } : null,
    groupChats: (input.groupChats ?? []).filter(c => c.project_id === projectId)
      .map(c => ({ id: c.id, title: c.title, link: { view: { kind: "project", id: projectId, section: "group", chat: c.id }, itemId: null } })),
    issues,
  };
}

function push<T>(map: Map<string, T[]>, key: string, value: T) {
  const list = map.get(key);
  if (list) list.push(value);
  else map.set(key, [value]);
}

function newestFirst(a: { at: number | null; id: string }, b: { at: number | null; id: string }): number {
  return (b.at ?? -1) - (a.at ?? -1) || (a.id < b.id ? -1 : a.id > b.id ? 1 : 0);
}

/** Only its own entries. An `unchanged` answer has no rows of its own: the caller's cached page has them. */
/** Null when this copy says nothing about the entries: it is unchanged, or was read for Git metadata only (limit 0). */
const loadedItems = (v: ThreadView): Item[] | null => (!v.items.length && (v.unchanged || historyRevision(v)?.limit === 0) ? null : v.items.filter(i => i.thread_id === v.thread.id));

function itemKind(i: Item, now: number): TimelineEvent["kind"] | null {
  switch (i.kind) {
    case "user": case "assistant": return "message";
    case "system": return publicationOf(i, now) ? "publication" : "note";
    case "approval": case "denied": case "error": case "review": case "signoff": case "note": return i.kind;
    default: return null; // tools and images belong to the conversation
  }
}

function observation(t: Thread | null, updated: number, dashboardAt: number | null, now: number): Observation | null {
  const all: { at: number | null; source: Observation["source"] }[] = [
    { at: time(t?.cloud_monitor?.last_check, now), source: "provider_check" },
    { at: dashboardAt, source: "dashboard" },
    { at: time(updated, now), source: "record" },
  ];
  return all.reduce<Observation | null>((best, o) => (o.at !== null && (!best || o.at > best.at) ? { at: o.at, source: o.source } : best), null);
}

const ENDED = ["failed", "stopped", "done"];

/**
 * `HELD` in optimization/holds.rs. Only its list says what the user can clear, whatever the phase. A session doesn't
 * end a hold: a Codex launch that answered with two of them keeps one (`pin_codex_receipt`). `status` is null when unknown.
 */
function holdOf(h: DispatchHold | undefined, task: DashTask | null, thread: Thread | null, status: string | null, complete: boolean, fresh: boolean, runs: boolean): Hold {
  const generation = thread?.generation ?? null, phase = task && fresh ? task.queue_phase : null;
  const ended = status === null || ENDED.includes(status);
  if (h && phase !== "done") {
    const g = h.hold.worker_generation;
    // A lower number is an older record of the worker, unless the launch went back to the queue as run 0.
    const older = g !== null && generation !== null && generation < g && !(generation === 0 && status === "queued");
    // A worker that went on since left its entry behind.
    if (g === null || older || ((generation === null || generation === g) && ended)) {
      return { state: "held", phase: h.hold.phase, ownerCanClear: true, record: h.hold, currentGeneration: g !== null && generation !== null ? g === generation : null, nextAction: h.next_action };
    }
    complete = false; // that list is older than this record
  }
  // Whether the list could name it, as far as the records tell.
  const listable = (thread?.cloud ?? task?.cloud ?? false) && ended && !neverSent(thread?.error ?? task?.error ?? null);
  if (phase === "launch_unknown" || phase === "worker_missing" || phase === "worker_died") {
    // A turn that runs is newer than a phase that says it is lost.
    if (runs) return { state: "unknown" };
    // It is reserved, but only an entry in the list lets the user acknowledge it.
    return { state: "held", phase, ownerCanClear: phase !== "worker_died" && !complete && listable ? null : false, record: null, currentGeneration: null, nextAction: null };
  }
  if (complete) return { state: "none" };
  if (!task || !fresh) return { state: "unknown" };
  return (phase === "uncertain" || phase === "running") && listable ? { state: "unknown" } : { state: "none" };
}

function blockingOf(
  status: string, stage: string | null, hold: Hold, asked: boolean, deps: Dependency[] | null, loop: string[] | null, reviewing: string[], id: string,
  settled: Dependency["state"], slotsFull: boolean,
): Blocking | null {
  const b = (kind: Blocking["kind"], reason: Blocking["reason"], workers: string[] = []): Blocking => ({ kind, reason, workers });
  if (hold.state === "held") return hold.ownerCanClear ? b("you", "hold") : b(hold.ownerCanClear === null ? "unknown" : "unassigned", "hold");
  if (status === "done") return settled === "open" ? b("unassigned", "result_unverified") : null;
  if (status === "waiting_for_you" || asked) return b("you", "answer_needed");
  switch (status) {
    case "queued": {
      if (loop) return b("cycle", "dependency_cycle", loop);
      if (!deps) return b("unknown", "no_data");
      const open = deps.filter(d => d.state === "open").map(d => d.id);
      if (open.length) return b("worker", "dependencies", open);
      const unsure = deps.filter(d => d.state === "unknown").map(d => d.id);
      if (unsure.length) return b("unknown", "dependency_unknown", unsure);
      // Council doesn't publish why a ready worker waits (files, usage, provider limits). Full slots are the one visible cause.
      return slotsFull ? b("council", "waiting_for_slot") : b("unknown", "queue_reason_unknown");
    }
    case "starting": case "working": return null;
    case "usage_limit": return b("provider", "usage_limit");
    case "failed": return b("unassigned", "failed");
    case "stopped": return b("unassigned", "stopped");
  }
  switch (stage) {
    case "in_review": return b("reviewer", "in_review", reviewing);
    case "awaiting_review": return b("council", "awaiting_review");
    case "correcting": return b("worker", "correcting", [id]);
    case "review_failed": return b("unassigned", "review_failed");
    case "unreviewed": return b("unassigned", "not_reviewed");
    case null: return b("unknown", "no_data");
    default: return null;
  }
}
