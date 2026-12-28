// Joins the app's snapshots of one project into one model. Pure: no store, no request, no clock,
// and the input is never changed.
import type { DashTask, Decision, DispatchHold, Item, Thread, ThreadView, WorkerRow } from "../../api.svelte";
import { activityOf, chatLink, deviceOf, exactRevision, lastEvent, publicationOf, reviewEvidence, threadLink, time } from "./evidence";
import { cycles } from "./graph";
import type {
  Blocking, DecisionModel, Dependency, Hold, Issue, ModelInput, Observation, ProjectModel, Role, SeatModel, Stage,
  TimelineEvent, Verdict, WorkerModel,
} from "./types";

/** The dashboard reads every few seconds while it is open. Older than this, its stages are history. */
export const DASHBOARD_FRESH_MS = 30_000;

/** Negative when `a` is the older record of the same worker, 0 when nothing orders them. */
function order(a: Thread, b: Thread): number {
  // A later run always wins, whatever the clock said.
  if (a.generation !== undefined && b.generation !== undefined && a.generation !== b.generation) return a.generation - b.generation;
  return (a.updated_at ?? 0) - (b.updated_at ?? 0);
}

interface Known {
  thread: Thread | null;
  row: WorkerRow | null;
  view: ThreadView | null;
  task: DashTask | null;
  /** Null: no process evidence for this run, or it contradicts itself. */
  running: boolean | null;
  conflict: boolean;
}

/** The newest record of a worker, and process evidence only from the same run and status. */
function newest(row: WorkerRow | null, view: ThreadView | null): Pick<Known, "thread" | "running" | "conflict"> {
  if (!row || !view) {
    const only = row ?? view;
    return { thread: only?.thread ?? null, running: only?.running ?? null, conflict: false };
  }
  const by = order(row.thread, view.thread);
  if (by !== 0) return by > 0 ? { thread: row.thread, running: row.running, conflict: false } : { thread: view.thread, running: view.running, conflict: false };
  // Same run and time. The open conversation gets live events, and the list may not have caught up.
  const conflict = row.thread.status !== view.thread.status;
  return { thread: view.thread, running: row.running === view.running ? view.running : null, conflict };
}

// As `isReviewer` in reviewers.ts, which can't be used here: it reads the live store.
const REVIEW_TITLE = /^re-?view\b/i;
const RUNS_NEXT = ["queued", "starting", "working", "waiting_for_you", "cloud_pending"];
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
  for (const r of input.workers ?? []) {
    if (r.thread.project_id !== projectId || r.thread.kind !== "worker") continue;
    const before = rows.get(r.thread.id);
    if (before) issue("duplicate_worker", r.thread.id, "The worker list has this worker twice. The newer record is used.");
    if (!before || order(r.thread, before.thread) >= 0) rows.set(r.thread.id, r);
  }
  const views = new Map<string, ThreadView>();
  for (const v of input.views ?? []) {
    if (v.thread.project_id !== projectId || v.thread.kind !== "worker") continue;
    const before = views.get(v.thread.id);
    if (!before || order(v.thread, before.thread) >= 0) views.set(v.thread.id, v);
  }
  const tasks = new Map<string, DashTask>();
  for (const t of dashboard?.tasks ?? []) {
    const before = tasks.get(t.id);
    if (before) issue("duplicate_worker", t.id, "The dashboard has this worker twice. The newer record is used.");
    if (!before || (t.updated_at ?? 0) >= (before.updated_at ?? 0)) tasks.set(t.id, t);
  }

  const known = new Map<string, Known>();
  for (const id of new Set([...rows.keys(), ...views.keys(), ...tasks.keys()])) {
    const row = rows.get(id) ?? null, view = views.get(id) ?? null, task = tasks.get(id) ?? null;
    known.set(id, { row, view, task, ...newest(row, view) });
  }
  const isKnown = (id: string) => known.has(id);

  // ---- Decisions and holds, by worker ----
  const decided = new Map<string, Decision>();
  for (const list of [input.decisions, chat?.decisions, ...[...views.values()].map(v => v.decisions)]) {
    for (const d of list ?? []) {
      // An answer is final, so an older copy without it never reopens the question.
      if (d.project_id === projectId && (d.answer !== null || !decided.has(d.id))) decided.set(d.id, d);
    }
  }
  const requests = new Map<string, Decision[]>();
  const asked = new Set<string>();
  for (const d of decided.values()) {
    if (d.signoff_for) push(requests, d.signoff_for, d);
    if (d.answer === null) asked.add(d.signoff_for ?? d.thread_id);
  }
  const visuals = new Map((input.visuals ?? []).filter(v => v.project_id === projectId).map(v => [v.id, v]));
  const holds = new Map<string, DispatchHold>();
  const unmatchedHolds: DispatchHold[] = [];
  for (const h of input.holds?.rows ?? []) {
    if (h.hold.project !== projectId) continue;
    if (isKnown(h.hold.id)) holds.set(h.hold.id, h);
    else unmatchedHolds.push(h);
  }

  // ---- What each worker is, on its own ----
  const merged = new Map<string, { status: string; conflict: boolean; running: boolean | null; stage: Stage | null }>();
  for (const [id, k] of known) {
    const { thread, task } = k;
    let status: string = thread?.status ?? task!.status, conflict = k.conflict, running = k.running, stageCurrent = !dashboardStale;
    if (thread && task && task.status !== thread.status) {
      const by = (task.updated_at ?? 0) - (thread.updated_at ?? 0);
      if (by > 0) { status = task.status; running = null; } // the process was seen under another status
      else {
        stageCurrent = false;
        if (by === 0) conflict = true;
      }
    }
    if (conflict) {
      stageCurrent = false;
      issue("status_conflict", id, "Two records of the same time give this worker different statuses.");
    }
    merged.set(id, { status, conflict, running, stage: task && { value: task.stage, current: stageCurrent } });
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
        id: to, state: m.conflict ? "unknown" : m.status === "done" ? "done" : "open",
        number: t.thread?.number ?? t.task?.number ?? null, title: t.thread?.title ?? t.task?.title ?? null,
      };
    });
    dependencies.set(id, list);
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
  for (const [id, k] of known) {
    const { thread, task, row, view } = k;
    const { status, conflict, running, stage } = merged.get(id)!;
    const items = loadedItems(view);
    const cloud = thread?.cloud ?? task!.cloud, backend = thread?.backend ?? task!.backend;
    const generation = thread?.generation ?? null;
    const branch = thread ? thread.branch : task!.branch;
    const prUrl = thread ? thread.pr_url : task!.pr_url;
    const activity = conflict ? { state: "unconfirmed" as const, reason: "sources_disagree" as const }
      : activityOf({ ...(thread ?? {}), status, cloud, backend } as Parameters<typeof activityOf>[0], running, now, connected);

    const updated = Math.max(thread?.updated_at ?? 0, task?.updated_at ?? 0);
    if (updated && time(updated, now) === null) issue("future_timestamp", id, "Its record is dated in the future, so that time is ignored.");
    const role = roleOf(id, k);
    const hold = holdOf(holds.get(id), task, generation, !!input.holds?.complete, dashboardStale === false, activity.state === "running");
    const stageNow = stage?.current ? stage.value : null;

    let dashboardVerdict: Verdict | null = null;
    if (task?.latest_review) {
      const v = task.latest_review, revision = exactRevision(v.commit);
      const reviewer = v.by_thread && isKnown(v.by_thread) ? v.by_thread : null;
      dashboardVerdict = {
        outcome: v.passed ? "passed" : "failed", revision, recordedCommit: v.commit, branch: null, summary: v.summary,
        reviewerId: reviewer, reviewerLabel: null, at: time(v.at, now), source: "dashboard", link: threadLink(projectId, id),
      };
    }
    const { evidence, orderConflict } = reviewEvidence({
      projectId, workerId: id, thread, branch, prUrl, items, hasOlder: !!view?.has_older, dashboardVerdict,
      requests: requests.get(id) ?? [], visuals, knownWorker: isKnown, now,
    });
    if (orderConflict) issue("review_order", id, "Its reviews are saved in another order than their times, so which one counts is unknown.");

    const deps = dependencies.get(id) ?? null;
    const reviewing = (reviewers.get(id) ?? []).filter(r => RUNS_NEXT.includes(merged.get(r)!.status));
    workers.push({
      id, projectId, number: thread?.number ?? task?.number ?? null, title: thread?.title ?? task!.title,
      status, statusConflict: conflict, activity, role, stage, backend,
      model: thread ? thread.model : task!.model,
      // The row may predate an account switch. Never show the wrong name.
      accountName: row && (!thread || row.thread.account_id === thread.account_id) ? row.account_name : null,
      device: thread ? deviceOf(thread) : cloud ? { kind: "cloud", provider: backend } : { kind: "unknown" },
      branch, prUrl, generation, archived: row?.archived ?? task?.archived ?? false,
      startedAt: time(thread ? thread.started_at : task!.started_at, now),
      readySince: stageNow === "ready" ? time(task!.ready_since, now) : null,
      activityText: thread ? thread.last_activity : task!.last_activity,
      error: thread ? thread.error : task!.error,
      lastConfirmedEvent: lastEvent(thread, items ?? [], now),
      lastObservation: observation(thread, updated, dashboardAt && task ? dashboardAt : null, now),
      dependencies: deps, dependents: dependents.get(id) ?? [], reviewers: reviewers.get(id) ?? [], hold,
      blocking: blockingOf(status, stageNow, hold, asked.has(id), deps, loopOf.get(id) ?? null, reviewing, id),
      review: evidence, link: threadLink(projectId, id), createdBy: thread?.created_by ?? null,
    });
  }
  workers.sort(byNumber);
  const workerById = new Map(workers.map(w => [w.id, w]));

  // ---- The project chat ----
  const seat = (kind: "coordinator" | "chat_reviewer"): SeatModel | null => {
    const role: Role = { kind, reviewOf: null, basis: "record" };
    const t = kind === "coordinator" ? chat?.coordinator : chat?.reviewer;
    if (t) {
      const running = kind === "coordinator" ? chat!.coordinator_running : chat!.reviewer_running;
      return {
        role, id: t.id, status: t.status, activity: activityOf(t, running, now, connected), backend: t.backend, device: deviceOf(t),
        lastConfirmedEvent: lastEvent(t, chat!.items.filter(i => i.thread_id === t.id), now),
        lastObservation: observation(t, t.updated_at ?? 0, null, now), link: chatLink(projectId),
      };
    }
    // A loaded chat without the seat means there is none. The dashboard knows a seat's status, not its process.
    const s = chat ? null : dashboard?.seats.find(s => s.kind === (kind === "coordinator" ? "coordinator" : "reviewer"));
    if (!s) return null;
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
      open: d.answer === null, workerId: isKnown(about) ? about : null, revision: exactRevision(d.signoff_sha), at: time(d.ts, now),
      // Asked in a worker: there. Otherwise its card is in the project chat.
      link: isKnown(d.thread_id) ? threadLink(projectId, d.thread_id) : chatLink(projectId),
    };
  }).sort(newestFirst);

  // ---- What happened ----
  const events = new Map<string, TimelineEvent>();
  const openApprovals: ProjectModel["openApprovals"] = [];
  const add = (e: TimelineEvent) => { if (!events.has(e.id)) events.set(e.id, e); };
  const addItem = (i: Item, workerId: string | null) => {
    const kind = itemKind(i, now);
    const link = workerId ? threadLink(projectId, workerId, i.id) : chatLink(projectId, i.id);
    if (i.kind === "approval" && i.status === "open" && workerId) {
      openApprovals.push({ itemId: i.id, workerId, text: i.text, at: time(i.created_at, now), link });
    }
    if (!kind) return;
    add({
      id: "item:" + i.id, kind, at: time(i.created_at, now), workerId, label: i.label, text: i.text, status: i.status, link,
      revision: kind === "publication" ? publicationOf(i, now)!.revision : kind === "review" || kind === "signoff" ? exactRevision(i.data?.commit) : null,
    });
  };
  for (const [id, v] of views) for (const i of loadedItems(v) ?? []) addItem(i, id);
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
    dashboardAt, dashboardStale, coordinator: seat("coordinator"), chatReviewer: seat("chat_reviewer"), workers, workerById, decisions,
    unmatchedHolds, cycles: loops, events: [...events.values()].sort(newestFirst), openApprovals,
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

/** An `unchanged` answer has no rows of its own: the caller's cached page has them. */
const loadedItems = (v: ThreadView | null): Item[] | null => (!v || (v.unchanged && !v.items.length) ? null : v.items);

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

function holdOf(h: DispatchHold | undefined, task: DashTask | null, generation: number | null, complete: boolean, fresh: boolean, runs: boolean): Hold {
  if (h) {
    const g = h.hold.worker_generation;
    return { state: "held", phase: h.hold.phase, record: h.hold, currentGeneration: g !== null && generation !== null ? g === generation : null, nextAction: h.next_action };
  }
  const phase = task && fresh ? task.queue_phase : null;
  if (phase === "launch_unknown" || phase === "worker_missing" || phase === "worker_died") {
    // The holds list is the newer word on unconfirmed launches, and it has none.
    if (phase === "launch_unknown" && complete) return { state: "none" };
    return { state: "held", phase, record: null, currentGeneration: null, nextAction: null };
  }
  if (complete) return { state: "none" };
  // Every launch passes through "uncertain" for a moment. Only the holds list tells which got stuck.
  return task && fresh && (phase !== "uncertain" || runs) ? { state: "none" } : { state: "unknown" };
}

function blockingOf(
  status: string, stage: string | null, hold: Hold, asked: boolean, deps: Dependency[] | null, loop: string[] | null, reviewing: string[], id: string,
): Blocking | null {
  const b = (kind: Blocking["kind"], reason: Blocking["reason"], workers: string[] = []): Blocking => ({ kind, reason, workers });
  if (status === "done") return null;
  // Only the user can release an unconfirmed launch. A lost worker has nobody on it.
  if (hold.state === "held") return hold.phase === "uncertain" || hold.phase === "launch_unknown" ? b("you", "hold") : b("unassigned", "hold");
  if (status === "waiting_for_you" || asked) return b("you", "answer_needed");
  switch (status) {
    case "queued": {
      if (loop) return b("cycle", "dependency_cycle", loop);
      if (!deps) return b("unknown", "no_data");
      const open = deps.filter(d => d.state === "open").map(d => d.id);
      if (open.length) return b("worker", "dependencies", open);
      const unsure = deps.filter(d => d.state === "unknown").map(d => d.id);
      return unsure.length ? b("unknown", "dependency_unknown", unsure) : b("council", "waiting_for_slot");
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
