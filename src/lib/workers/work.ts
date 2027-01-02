import type { DashTask, DispatchHold, OrchestrationDashboard, Thread, WorkerRow } from "../api.svelte";
import { isSavedHistory } from "../codexHistory";
import { STAGE_LABEL } from "../dashboardLayout";
import { workerStatus } from "../projects.svelte";
import { isReviewer, reviewTitle } from "../reviewers";
import { replyTime } from "../replyTime";
import { lastSign, webSessionOf, whyStopped } from "../webSession";
import type { WorkerIconName } from "./icons";

// T615 may land independently. Use its public selector contract whenever bundled.
// With or without it we read the same store rows and project snapshot.
export type Holds = { rows: DispatchHold[]; complete: boolean };
interface Evidence {
  id: string;
  status: string;
  statusConflict: boolean;
  activity: { state: string; reason: string };
  role: { kind: string; reviewOf: string | null };
  device: { kind: string; name?: string };
  branch: string | null;
  dependencies: { id: string; state: string }[] | null;
  blocking: { reason: string } | null;
  lastConfirmedEvent: { at: number } | null;
  hold: { state: string; phase?: string };
  stage: { current: boolean } | null;
}
interface Selectors {
  STREAM_QUIET_MS: number;
  buildProjectModel(input: { projectId: string; workers: WorkerRow[]; dashboard: OrchestrationDashboard | null;
    now: number; connected: boolean; holds?: Holds }): { cycles: string[][] };
  selectWorkers(model: { cycles: string[][] }, options: { archived: boolean }): { workers: Evidence[] };
}
const selectors = Object.values(import.meta.glob<Selectors>("../ui131/data/index.ts", { eager: true }))[0];

// Match CloudMonitor::QUIET_MS. Observing the process again is not
// evidence of a new event or provider progress.
const quiet = selectors?.STREAM_QUIET_MS ?? 45 * 60_000;
export function streamExpiry(t: Thread) {
  const monitor = t.cloud_monitor;
  if (!t.cloud || t.backend !== "codex" || !monitor || !["connecting", "live"].includes(monitor.state)) return null;
  const progress = monitor.last_activity ?? monitor.since;
  const event = monitor.state === "live" ? monitor.last_event : null;
  const at = progress && event ? Math.min(progress, event) : progress || event;
  return at && at > 0 && Number.isSafeInteger(at) ? at + quiet : null;
}

export const categories = {
  run: ["Running", "var(--ok)"], pending: ["Starting", "var(--accent)"],
  unknown: ["Unknown", "var(--warn)"], hold: ["On hold", "var(--accent)"], blocked: ["Blocked", "var(--bad)"],
} as const;
type Category = keyof typeof categories;
export interface WorkItem {
  id: string; number: number; title: string; status: string; role: "Worker" | "Reviewer";
  icon: WorkerIconName; tone: string; label: string; detail: string;
  device: string; cloud: boolean; backend: string; account: string | null; branch: string | null;
  archived: boolean; finished: boolean; conflict: boolean; cycle: boolean;
  eventAt: number | null; activity: string | null; updated: number | null;
  dependencies: string[] | null; reviewOf: string | null; blockers: string[];
  task?: DashTask; hold: string | null;
  /** Its launch was handed over and never confirmed. It no longer waits for dispatch, and isn't held either. */
  undelivered: boolean;
  /** The Claude web session that works on it, to open it on claude.ai. */
  webSession: string | null;
}

export const fresh = (d: OrchestrationDashboard, now: number) =>
  Number.isSafeInteger(d.generated_at) && d.generated_at > 0 && d.generated_at <= now + 5000 && now - d.generated_at <= 30_000;

function device(t: Thread | undefined, cloud: boolean, backend: string, proof?: Evidence) {
  if (proof?.device.kind === "device") return proof.device.name!;
  if (proof?.device.kind === "unknown") return "Device unknown";
  if (proof?.device.kind === "this_computer") return "This computer";
  if (cloud) return backend + " Cloud";
  const path = t?.worktree_path;
  if (!path) return "Device unknown";
  if (!path.startsWith("@")) return "This computer";
  return /^@([^:]+):/.exec(path)?.[1] ?? "Device unknown";
}

function category(icon: Category, detail: string) {
  const [label, tone] = categories[icon];
  return { icon, label, tone, detail };
}

function state(w: WorkItem, row: WorkerRow | undefined, proof: Evidence | undefined, now: number, connected: boolean) {
  const t = row?.thread;
  const stage = w.task?.stage;
  const status = (label: string, icon: WorkerIconName, tone: string, detail = "") => ({ label, icon, tone, detail });
  if (w.conflict) return category("unknown", "Records disagree");
  if (w.hold) return category("hold", w.hold);
  if (w.status === "done" && !w.finished) return category("unknown", "Result unverified");
  if (t && t.status === w.status && isSavedHistory(t)) return status("Saved history", "done", "var(--muted)");
  if (w.status === "queued") {
    if (!connected) return category("unknown", "Last recorded as queued");
    if (w.undelivered) return category("unknown", phases.uncertain);
    if (w.cycle) return category("blocked", "Dependency cycle");
    if (w.blockers.length) return category("blocked", "Waiting for dependencies");
    return status("Queued", "time", "var(--muted)", w.dependencies ? "Waiting for dispatch" : "Dependencies unknown");
  }
  if (["working", "starting", "cloud_pending", "waiting_for_you"].includes(w.status) || t?.cloud_monitor?.passive && w.status === "idle") {
    if (!connected) return category("unknown", "No current update");
    if (w.status === "waiting_for_you") return status("Needs you", "warn", "var(--warn)", "Waiting for an answer");
    if (w.status === "starting") return category("pending", w.cloud ? "Waiting for the cloud to take the task" : "Waiting for its first response");
    if (!t || t.status !== w.status) return category("unknown", "No current worker record");
    if (w.status === "cloud_pending") {
      const s = webSessionOf(t);
      // Clock times, because this text isn't written again every minute.
      const at = replyTime(s?.sign_at, new Date(now).toDateString())?.short;
      const sign = s && at ? `${lastSign(s)} at ${at}` : "";
      switch (s?.state) {
        case "starting": return category("pending", "Waiting for its first check-in");
        case "working": return category("run", sign);
        case "asked": return status("Waiting", "time", "var(--warn)", "Asked a question" + (at ? ` at ${at}` : ""));
        case "messaged": return status("Waiting", "time", "var(--muted)", "Hasn't read its last message yet");
        case "quiet": return { ...category("unknown", sign ? `No sign since ${at}` : "No sign since it was started"), label: "Gone quiet" };
        case "stopped": return status("Stopped", "warn", "var(--warn)", whyStopped(s));
        case "finished": break;
        default: return category("unknown", "Council can't see this web session");
      }
      return status(stage && stage !== "running" && stage !== "reviewing" ? STAGE_LABEL[stage] : "Turn finished", "done", "var(--muted)");
    }
    if (w.cloud) {
      if (t.backend !== "codex") return category("unknown", "Cloud status unknown");
      const info = workerStatus(t, now);
      if (t.cloud_monitor?.passive || info.label.includes("Stale")) return category("unknown", info.label);
      if (proof?.activity.reason === "stream_stale" || (streamExpiry(t) ?? Infinity) <= now) return category("unknown", "Stale · status unknown");
      if (info.label === "Live stream") return !proof || proof.activity.state === "running"
        ? category("run", "Live stream") : category("unknown", "Stream unconfirmed");
      if (info.label === "Connecting") return category("pending", "Connecting to Codex");
      if (t.cloud_monitor?.state === "completed") return status("Turn finished", "done", "var(--muted)");
      return category("unknown", t.cloud_monitor?.disconnected ? "Stream disconnected" : info.label);
    }
    return row?.running && (!proof || proof.activity.state === "running")
      ? category("run", w.role === "Reviewer" ? "Reviewing" : "Process confirmed")
      : category("unknown", "Process unconfirmed");
  }
  if (w.status === "failed" || w.status === "usage_limit") {
    return status(w.status === "failed" ? "Failed" : "Usage limit", "warn", "var(--bad)", w.task?.error || t?.error || "");
  }
  const fallback = w.status === "done" ? "Done" : w.status === "idle" ? "Turn finished" : w.status === "stopped" ? "Stopped" : "Unknown";
  return status(stage && stage !== "running" && stage !== "reviewing" ? STAGE_LABEL[stage] : fallback, "done", "var(--muted)");
}

// Iterative Kosaraju traversal for main. Long backlogs can exceed the call stack.
// Mark the cycle itself, never every worker waiting for it.
function cyclicIds(items: Map<string, WorkItem>) {
  const back = new Map<string, string[]>(), seen = new Set<string>(), order: string[] = [];
  for (const w of items.values()) {
    if (w.status === "done" && w.finished) continue;
    for (const id of w.blockers) {
      if (!back.has(id)) back.set(id, []);
      back.get(id)!.push(w.id);
    }
    if (seen.has(w.id)) continue;
    const stack = [{ row: w, at: 0 }];
    seen.add(w.id);
    while (stack.length) {
      const frame = stack[stack.length - 1];
      const next = frame.row.blockers[frame.at++];
      if (next === undefined) {
        order.push(frame.row.id);
        stack.pop();
      } else if (!seen.has(next) && items.has(next)) {
        seen.add(next);
        stack.push({ row: items.get(next)!, at: 0 });
      }
    }
  }
  const cyclic = new Set<string>();
  for (const id of order.reverse()) {
    if (!seen.delete(id)) continue;
    const group = [id];
    for (const member of group) for (const to of back.get(member) ?? []) if (seen.delete(to)) group.push(to);
    if (group.length > 1 || items.get(id)!.blockers.includes(id)) for (const member of group) cyclic.add(member);
  }
  return cyclic;
}

const phases: Record<string, string> = {
  launch_unknown: "Launch unconfirmed", uncertain: "Delivery unconfirmed",
  worker_missing: "Worker missing", worker_died: "Worker stopped",
};

/** The task's own queue phase says a launch was handed over. Its thread can still read as queued. */
export const launched = (t: DashTask) => !!t.queue_phase && Object.hasOwn(phases, t.queue_phase);

export function workItems(projectId: string, workers: WorkerRow[], dashboard: OrchestrationDashboard | null,
  now: number, connected: boolean, holds?: Holds): WorkItem[] {
  const snapshot = dashboard?.project_id === projectId ? dashboard : null;
  connected = connected && (!snapshot || fresh(snapshot, now));
  const live = !!snapshot && connected;
  const model = selectors?.buildProjectModel({ projectId, workers, dashboard: snapshot, now, connected, holds: live ? holds : undefined });
  const evidence = new Map(model && selectors.selectWorkers(model, { archived: true }).workers.map(w => [w.id, w]));
  const rows = new Map<string, WorkerRow>();
  const foreign = new Set<string>();
  for (const r of workers) {
    const t = r.thread;
    if (t.project_id !== projectId) { foreign.add(t.id); continue; }
    if (t.kind !== "worker") continue;
    const old = rows.get(t.id)?.thread;
    if (!old || ((t.generation ?? 0) - (old.generation ?? 0) || (t.updated_at ?? 0) - (old.updated_at ?? 0)) >= 0) rows.set(t.id, r);
  }
  const tasks = new Map<string, DashTask>();
  for (const task of snapshot?.tasks ?? []) {
    if (foreign.has(task.id)) continue;
    const before = tasks.get(task.id);
    if (!before || (task.updated_at ?? 0) >= (before.updated_at ?? 0)) tasks.set(task.id, task);
  }
  const held = new Map(holds?.rows.filter(h => h.hold.project === projectId).map(h => [h.hold.id, h.hold.phase]));
  const items = new Map<string, WorkItem>();
  const time = (at?: number | null) => at && Number.isSafeInteger(at) && at > 0 && at <= now ? at : null;
  for (const id of new Set([...tasks.keys(), ...rows.keys()])) {
    const row = rows.get(id), t = row?.thread, task = tasks.get(id), proof = evidence.get(id);
    const source = t ?? task!;
    const differs = !!t && !!task && task.status !== t.status;
    const delta = (task?.updated_at ?? 0) - (t?.updated_at ?? 0);
    const conflict = proof?.statusConflict ?? (differs && delta === 0);
    const status = proof?.status ?? (differs && delta > 0 ? task!.status : source.status);
    const stage = live && (proof ? proof.stage?.current : !differs || delta > 0);
    const target = proof ? proof.role.reviewOf : row?.review_of ?? task?.review_of ?? null;
    const reviewOf = target && (rows.has(target) || tasks.has(target)) ? target : null;
    const reviewer = proof ? proof.role.kind === "reviewer" : !!target || task?.task_kind === "review" || !!t && isReviewer(t);
    const backend = source.backend === "codex" ? "Codex" : "Claude";
    const last = Math.max(time(t?.cloud_monitor?.last_event) ?? 0, time(t?.cloud_monitor?.last_activity) ?? 0);
    const queue = stage ? task?.queue_phase : null;
    // Only the task's own queue phase ends an unconfirmed launch. The hold list
    // names ended cloud workers alone, so a task missing from it proves nothing.
    // An uncertain launch may still be on its way: it needs that list to be a hold.
    const own = live ? task?.queue_phase : null;
    const phase = own === "launch_unknown" ? own
      : proof ? proof.hold.phase : held.get(id) ?? (queue === "uncertain" ? null : queue);
    const hold = live && phase && Object.hasOwn(phases, phase) ? phases[phase] : null;
    const unresolved = hold || conflict || proof?.blocking?.reason === "result_unverified"
      || (status === "done" && task?.queue_phase && task.queue_phase !== "done");
    items.set(id, {
      ...category("unknown", ""), id, number: source.number, title: reviewer ? reviewTitle(source.title) : source.title,
      role: reviewer ? "Reviewer" : "Worker", backend, device: device(t, source.cloud, backend, proof), cloud: source.cloud,
      status, conflict, archived: task?.archived ?? !!row?.archived, account: row?.account_name ?? null, branch: proof ? proof.branch : source.branch,
      eventAt: proof ? time(proof.lastConfirmedEvent?.at) : last || time(t && webSessionOf(t)?.sign_at), activity: t && webSessionOf(t) ? webSessionOf(t)!.check_in : source.cloud && source.backend === "codex" ? (time(t?.cloud_monitor?.last_activity) ? t?.cloud_monitor?.activity ?? null : null) : source.last_activity,
      updated: time(Math.max(t?.updated_at ?? 0, task?.updated_at ?? 0)),
      dependencies: proof ? proof.dependencies?.map(d => d.id) ?? null : task ? [...new Set(task.dependencies)] : null,
      reviewOf, blockers: [], cycle: false,
      task: stage && !unresolved ? task : undefined, hold, undelivered: own === "uncertain" && !hold,
      webSession: t?.cloud && t.backend === "claude" && t.status === "cloud_pending" ? t.session_id : null,
      finished: !unresolved && (["done", "stopped"].includes(status) || stage && task?.stage === "finished" || !!t && t.status === status && isSavedHistory(t)),
    });
  }
  for (const w of items.values()) {
    const deps = evidence.get(w.id)?.dependencies;
    w.blockers = deps ? deps.filter(d => d.state !== "done").map(d => d.id)
      : (w.dependencies ?? []).filter(id => {
        const dep = items.get(id);
        return dep?.status !== "done" || !dep.finished;
      });
  }
  const cyclic = model ? new Set(model.cycles.flat()) : cyclicIds(items);
  for (const w of items.values()) {
    w.cycle = cyclic.has(w.id);
    Object.assign(w, state(w, rows.get(w.id), evidence.get(w.id), now, connected));
    if (connected && w.status === "queued" && w.blockers.length && !w.cycle && !w.hold && !w.undelivered && !w.conflict) {
      const dep = items.get(w.blockers[0]);
      w.detail = dep && !dep.conflict ? "Waiting for T" + dep.number : "Dependency unknown";
      if (w.blockers.length > 1) w.detail += " +" + (w.blockers.length - 1);
    }
    if (w.reviewOf && w.detail === "Reviewing") w.detail += " T" + items.get(w.reviewOf)!.number;
  }
  return [...items.values()];
}
