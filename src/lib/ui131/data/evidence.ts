// What saved records prove about one worker. Mirrors the rules in projects/publication.rs,
// store/signoff.rs and `workerStatus`, but only reports: nothing here grants or repeats a permission.
import { webSessionOf } from "../../webSession";
import type { Decision, Item, Thread, Visual } from "../../api.svelte";
import { isSavedHistory } from "../../codexHistory";
import type {
  Activity, ConfirmedEvent, Device, Link, PublicationRecord, ReviewEvidence, SignoffEvidence, Verdict,
} from "./types";

/** A row can be stamped just after the caller's clock last ticked. Anything later than this is not a usable time. */
export const CLOCK_SLACK_MS = 5_000;

export function time(at: unknown, now: number): number | null {
  return typeof at === "number" && Number.isSafeInteger(at) && at > 0 && at <= now + CLOCK_SLACK_MS ? at : null;
}

/** A full lowercase commit, as `verify_review_sha` requires. Short ones never match anything. */
export function exactRevision(v: unknown): string | null {
  return typeof v === "string" && /^[0-9a-f]{40}$/.test(v) ? v : null;
}

/** The commit of a visual sign-off, by the rule of `check_request`: 40 or 64 hex digits, not all zero. */
export function signoffSha(v: unknown): string | null {
  return typeof v === "string" && /^(?:[0-9a-fA-F]{40}|[0-9a-fA-F]{64})$/.test(v) && !/^0+$/.test(v) ? v : null;
}

export const threadLink = (projectId: string, id: string, itemId: string | null = null): Link =>
  ({ view: { kind: "thread", id, projectId }, itemId });
export const chatLink = (projectId: string, itemId: string | null = null): Link =>
  ({ view: { kind: "project", id: projectId, section: "chat" }, itemId });

/** `devices::split`: `@name:path` is on another computer. */
export function deviceOf(t: Pick<Thread, "cloud" | "backend" | "worktree_path">): Device {
  if (t.cloud) return { kind: "cloud", provider: t.backend };
  const path = t.worktree_path;
  if (!path) return { kind: "unknown" };
  if (!path.startsWith("@")) return { kind: "this_computer" };
  const end = path.indexOf(":");
  return end > 1 ? { kind: "device", name: path.slice(1, end) } : { kind: "unknown" };
}

/** `CloudMonitor::QUIET_MS`: a stream that showed nothing for this long is no evidence any more. */
export const STREAM_QUIET_MS = 45 * 60_000;

/** What Council writes when it only stopped watching a Codex task (store/projects.rs). The task may still run. */
export const RECOVERY_EXPIRED = "Local monitor stopped after 30 seconds. Remote Codex state unknown.";
export const UNWATCHED = [
  "Local monitoring stopped. Codex task status unknown.", // `CODEX_INTERRUPTED`: Council was closed
  "Council stopped waiting for this Codex task. It may still be running.", // `release_lost_codex`
  "Cloud launch interrupted. Check the provider manually.", // `mark_threads_interrupted`
];
/** Whether this error says that Council doesn't know how the Codex task ended. */
export const endUnknown = (error: string | null | undefined): boolean => !!error && [RECOVERY_EXPIRED, ...UNWATCHED].some(e => error.startsWith(e));

/** Launches that created nothing, in the words of `cloud_launch_unconfirmed`. */
export const neverSent = (error: string | null | undefined): boolean =>
  !!error && (error.startsWith("Codex did not accept the cloud task") || error.includes("No prompt sent."));

/** `pin_codex_receipt`: two task IDs came back for one launch. */
export const SESSION_CONFLICT = "Codex cloud session conflict.";
/** `LaunchSlot::acquire` gave up before it asked Claude for anything. */
export const NOT_REQUESTED = "No new session requested";

/**
 * Whether something shows that a failed or stopped cloud worker has no task that could still run: none was made, or
 * Codex reported how the turn ended. A task ID, a missing one, a launcher's error and a timeout show neither.
 * A Claude web session never reports an end. Marking the worker done is the user's own answer.
 */
function cloudEnded(t: ActivityThread): boolean {
  if (neverSent(t.error) || t.error?.includes(NOT_REQUESTED)) return true;
  if (t.backend !== "codex" || t.error?.startsWith(SESSION_CONFLICT)) return false;
  // A usage limit is Codex's own answer.
  return t.cloud_monitor?.state === "completed" || t.cloud_monitor?.state === "failed" || t.status === "usage_limit";
}

/** `codex_history_only` leaves these reviewers out: they are live workers, although they are read-only. */
const LIVE_REVIEWERS = ["autopilot", "cloud-review"];

type ActivityThread = Pick<Thread, "status" | "cloud" | "backend" | "generation" | "cloud_monitor" | "cloud_status"> & Partial<Thread>;

/** Whether a turn runs now. `running`: Council's process registry for this run, null when not known. */
export function activityOf(t: ActivityThread, running: boolean | null, now: number, connected = true): Activity {
  const found = observedActivity(t, running, now);
  // Without a stream these are the last things heard, not what happens now.
  return !connected && (found.state === "running" || found.state === "waiting") ? { state: "unconfirmed", reason: "offline" } : found;
}

function observedActivity(t: ActivityThread, running: boolean | null, now: number): Activity {
  const unconfirmed = (reason: Activity["reason"]): Activity => ({ state: "unconfirmed", reason });
  if (!LIVE_REVIEWERS.includes(t.created_by ?? "") && isSavedHistory(t as Thread)) return { state: "not_running", reason: "saved_history" };
  const codexCloud = t.cloud && t.backend === "codex";
  const m = t.cloud_monitor, p = t.cloud_status;
  // `cloud_status` was worked out when it was read. Its limits are applied again at this moment.
  const recent = (at: unknown) => { const v = time(at, now); return v !== null && now - v < STREAM_QUIET_MS; };
  const progress = time(m?.last_activity, now) ?? time(m?.since, now);
  const quiet = !!m && progress !== null && !recent(progress) && m.state !== "completed" && m.state !== "failed";
  const stale = m?.state === "stale" || p?.provider_status === "stale" || quiet;
  // Restoring an observer registers a local process, even for a completed turn.
  if (codexCloud && m?.passive && ["starting", "working", "idle"].includes(t.status)) {
    return unconfirmed(stale ? "stream_stale" : "monitor_only");
  }
  // `codex_recovery_held`: whatever the local status says, until Codex itself reports an end or the worker is marked done.
  if (codexCloud && !["done", "queued", "starting", "working"].includes(t.status) && m?.state !== "completed" && m?.state !== "failed") {
    if (p?.recovery === "timed_out" || t.error?.startsWith(RECOVERY_EXPIRED)) return unconfirmed("recovery_timed_out");
    if (p?.recovery === "pending" || p?.recovery === "unconfirmed" || endUnknown(t.error)) return unconfirmed("monitor_stopped");
  }
  // The local status says how Council's own launcher or monitor ended. What the provider still does needs evidence.
  if (t.cloud && ["failed", "stopped", "usage_limit"].includes(t.status) && !cloudEnded(t)) {
    return unconfirmed(codexCloud ? "monitor_stopped" : "web_session");
  }
  switch (t.status) {
    case "queued": return { state: "not_running", reason: "queued" };
    case "idle": return { state: "not_running", reason: "turn_finished" };
    case "done": case "failed": case "stopped": case "usage_limit": return { state: "not_running", reason: "ended" };
    // A Claude web session keeps this status while it works and after it.
    case "cloud_pending": {
      const s = webSessionOf(t);
      return s?.state === "working" ? { state: "running", reason: "web_signs" }
        : s?.state === "finished" ? { state: "not_running", reason: "turn_finished" }
        : s?.state === "stopped" ? { state: "not_running", reason: "ended" } : unconfirmed("web_session");
    }
    case "starting": return unconfirmed("starting");
    case "working": case "waiting_for_you": break;
    default: return unconfirmed("unknown_status");
  }
  if (!t.cloud) {
    if (running === null) return unconfirmed("process_unknown");
    if (!running) return unconfirmed("process_gone");
    return t.status === "working" ? { state: "running", reason: "process_running" } : { state: "waiting", reason: "asked_you" };
  }
  // A registered process only watches a cloud task. It never shows that the task is working.
  if (!codexCloud || t.status !== "working") return unconfirmed("stream_unknown");
  if (stale) return unconfirmed("stream_stale");
  const legacy = p === undefined && m?.stream_generation === undefined;
  if (m?.state === "live") {
    const confirmed = p?.connectivity === "confirmed" && p.provider_status === "live" &&
      m.stream_generation != null && m.stream_generation === t.generation;
    if ((legacy || confirmed) && m.disconnected === false && !m.passive && time(m.last_event, now)) {
      return recent(m.last_event) ? { state: "running", reason: "live_stream" } : unconfirmed("stream_stale");
    }
  }
  if (m?.state === "busy" && (legacy || p?.provider_status === "busy_at_last_attempt") && recent(m.last_busy)) {
    return unconfirmed("busy_at_last_attempt");
  }
  if (m?.state === "completed") return { state: "not_running", reason: "turn_finished" };
  return unconfirmed("stream_unknown");
}

// What the worker's own CLI produced. Notes, reviews, sign-offs and messages to it are somebody else's.
const OWN = new Set<Item["kind"]>(["assistant", "tool", "approval", "denied"]);

export function lastEvent(t: Partial<Thread> | null, items: readonly Item[], now: number): ConfirmedEvent | null {
  let best: ConfirmedEvent | null = null;
  const offer = (at: number | null, source: ConfirmedEvent["source"], itemId: string | null = null) => {
    if (at !== null && (!best || at > best.at)) best = { at, source, itemId };
  };
  offer(time(t?.cloud_monitor?.last_activity, now), "provider_progress");
  offer(time(t?.cloud_monitor?.last_event, now), "provider_event");
  offer(time(t && webSessionOf(t)?.sign_at, now), "provider_event");
  for (const i of items) if (OWN.has(i.kind)) offer(time(i.created_at, now), "conversation", i.id);
  return best;
}

/** The entry `publication_checkpoint` writes in the same transaction as the pull request's address. */
const PUBLISHED = /^Verified (https:\/\/github\.com\/[^\s/]+\/[^\s/]+\/pull\/\d+) at ([0-9a-f]{40}); marked ready for review\.$/;
export function publicationOf(i: Item, now: number): PublicationRecord | null {
  if (i.kind !== "system" || i.label !== "Council") return null;
  const m = PUBLISHED.exec(i.text);
  return m && { url: m[1], revision: m[2], at: time(i.created_at, now), itemId: i.id };
}

export function verdictOf(i: Item, projectId: string, knownWorker: (id: string) => boolean, now: number): Verdict {
  const d = i.data ?? {};
  const stale = i.status === "stale" || d.invalidated === true;
  const commit = exactRevision(d.commit);
  const reviewer = typeof d.by_thread === "string" && knownWorker(d.by_thread) ? d.by_thread : null;
  return {
    // The status and the flag are written together. Two that differ prove neither outcome.
    outcome: stale ? "stale" : i.status === "failed" && d.passed === false ? "failed"
      : i.status === "passed" && d.passed === true ? "passed" : "unknown",
    // The gate wants both fields, and equal. One alone, or two that differ, is no exact commit.
    revision: commit && commit === d.expected_sha ? commit : null,
    recordedCommit: typeof d.commit === "string" ? d.commit : null,
    branch: typeof d.branch === "string" ? d.branch : null,
    summary: i.text, reviewerId: reviewer, reviewerLabel: i.label || null, at: time(i.created_at, now),
    source: "conversation", link: threadLink(projectId, i.thread_id, i.id),
  };
}

export interface EvidenceInput {
  projectId: string;
  workerId: string;
  /** Graphical work. Null when not known. */
  visual: boolean | null;
  /** Records of the same time name different branches or pull requests. */
  recordConflict: boolean;
  /** The worker's record changed after this conversation was read, for example by a new message. */
  laterRun: boolean;
  branch: string | null;
  prUrl: string | null;
  /** The loaded conversation, oldest first, or null. */
  items: readonly Item[] | null;
  hasOlder: boolean;
  /** The dashboard's latest verdict. It leaves out invalidated ones. */
  dashboardVerdict: Verdict | null;
  /** When the dashboard read this worker's verdicts, or null. */
  dashboardAt: number | null;
  /** Reviews that some loaded copy shows as invalidated. That is final. */
  invalidated: ReadonlySet<string>;
  /** This worker's visual sign-off requests. */
  requests: readonly Decision[];
  /** Requests that a later one replaced, also when that one isn't loaded. */
  superseded: ReadonlySet<string>;
  /** Whether every open request is loaded. A newer one ends what an earlier answer said. */
  requestsLoaded: boolean;
  visuals: ReadonlyMap<string, Visual>;
  knownWorker: (id: string) => boolean;
  now: number;
}

export function reviewEvidence(e: EvidenceInput): { evidence: ReviewEvidence; orderConflict: boolean; verdictConflict: boolean; unsure: boolean } {
  const items = e.items ?? [];
  const loaded = e.items !== null;
  const complete = loaded && !e.hasOlder;
  const reviews = items.map((item, at) => ({ item, at })).filter(x => x.item.kind === "review");
  const last = reviews.at(-1);
  // The conversation's order decides which verdict is the latest, as in the gate. Times that say otherwise make it unknown.
  const orderConflict = !!last && reviews.some(r => r.item.created_at > last.item.created_at);
  // The dashboard leaves out invalidated verdicts. One that it could see, and that would be its latest,
  // was invalidated after this conversation was cached (`publication::invalidate` sends one event).
  const history = reviews.map(r => {
    const v = verdictOf(r.item, e.projectId, e.knownWorker, e.now), d = e.dashboardVerdict;
    if (v.outcome === "stale") return v;
    const dropped = !orderConflict && v.at !== null && e.dashboardAt !== null && v.at < e.dashboardAt && (!d || (d.at !== null && v.at > d.at));
    return dropped || e.invalidated.has(r.item.id) ? { ...v, outcome: "stale" as const } : v;
  }).reverse();
  let latest = history[0] ?? null;
  // The dashboard was read after this conversation: its verdict is newer than anything loaded here.
  const ahead = !!e.dashboardVerdict && (!latest || (e.dashboardVerdict.at ?? 0) > (latest.at ?? Infinity));
  // The same verdict, or two that nothing orders, with different contents: neither copy can be trusted.
  const d = e.dashboardVerdict;
  const verdictConflict = !!d && !!latest && !ahead && latest.outcome !== "stale" &&
    (d.at === null || latest.at === null || d.at === latest.at) && (d.outcome !== latest.outcome || d.recordedCommit !== latest.recordedCommit);
  if (verdictConflict) history[0] = latest = { ...latest!, outcome: "unknown" };
  if (ahead) history.unshift(latest = d!);
  // What the work stands at (`dashboard::snapshot`): the latest verdict that wasn't invalidated.
  const valid = history.find(v => v.outcome !== "stale") ?? null;
  const standing = d && (!valid || (d.at ?? 0) > (valid.at ?? Infinity)) ? d : valid;
  const unsure = orderConflict || verdictConflict || standing?.outcome === "unknown" ||
    // The dashboard still lists a verdict that was invalidated since.
    (!!d && d.at !== null && history.some(v => v.outcome === "stale" && v.at === d.at)) ||
    // Two copies of it that differ.
    (!!d && !!valid && valid !== d && valid.at === d.at && (valid.outcome !== d.outcome || valid.recordedCommit !== d.recordedCommit));

  let publication: PublicationRecord | null = null, publishedAt = -1;
  let askedSince: boolean | null = latest && loaded && !ahead && !e.laterRun ? false : null;
  items.forEach((i, at) => {
    const p = publicationOf(i, e.now);
    if (p) { publication = p; publishedAt = at; }
    if (askedSince !== null && last && at > last.at && i.kind === "user" && i.status !== "failed") askedSince = true;
  });
  const published = publication as PublicationRecord | null;

  let binding: ReviewEvidence["binding"];
  if (orderConflict || verdictConflict || e.recordConflict || latest?.source === "dashboard") binding = "unknown";
  else if (!latest) binding = complete ? "none" : "unknown";
  else if (latest.outcome === "stale") binding = "stale";
  else if (!latest.revision) binding = "unbound";
  else if (latest.outcome === "unknown") binding = "unknown";
  else if (latest.branch !== e.branch) binding = "stale";
  else if (last && latest.outcome === "passed" && published && publishedAt > last.at && askedSince === false &&
      published.revision === latest.revision && published.url === e.prUrl) binding = "published";
  else binding = "unconfirmed";

  return {
    orderConflict, verdictConflict, unsure,
    evidence: {
      workerId: e.workerId, link: threadLink(e.projectId, e.workerId), binding, latest, standing: unsure ? null : standing, history,
      complete: complete && !ahead, askedSince, publication: published,
      signoff: signoffEvidence(e, items, complete, latest?.revision ?? null), prUrl: e.prUrl,
    },
  };
}

// `EXPIRED` in store/signoff.rs: the answer of a request that no longer covered the work.
const EXPIRED = "Expired visual request. No approval granted.";

/** The commit a sign-off entry covers. A concept approval covers none. */
export const signoffRevision = (i: Item): string | null => (i.data?.concept_only === true ? null : signoffSha(i.data?.commit));

const same = (a: unknown, b: readonly string[]) => Array.isArray(a) && a.length === b.length && a.every((v, n) => v === b[n]);

function signoffEvidence(e: EvidenceInput, items: readonly Item[], complete: boolean, reviewed: string | null): SignoffEvidence {
  const newest = Math.max(...e.requests.map(d => d.ts));
  const top = e.requests.filter(d => d.ts === newest);
  const request = top.length === 1 ? top[0] : null;
  const item = items.filter(i => i.kind === "signoff").at(-1) ?? null;
  const d = item?.data ?? {};
  // `check_images`: only this worker's own images count.
  const visual = (id: string) => { const v = e.visuals.get(id); return v?.thread_id === e.workerId ? v : undefined; };

  const decide = (): SignoffEvidence["state"] => {
    if (top.length > 1 || e.recordConflict || (request && e.superseded.has(request.id))) return "unknown";
    // The entry is written together with the answer, so this copy of the request is older. What the answer was isn't known.
    if (request && request.answer === null) return items.some(i => i.kind === "signoff" && i.data?.decision === request.id) ? "unknown" : "pending";
    if (!e.requestsLoaded) return "unknown";
    if (request?.answer?.startsWith(EXPIRED)) return "expired";
    if (!item) return !complete || e.visual === null || request ? "unknown" : e.visual ? "missing" : "not_required";
    // As `verify_approval`: the entry, the latest request and the images must all say the same.
    // An approval without its request can't be checked, so it isn't reported as one.
    if (!request || d.decision !== request.id || d.branch !== e.branch) return "unknown";
    const concept = request.concept_only;
    if ((d.concept_only === true) !== concept || !same(d.images, request.images)) return "unknown";
    if (concept ? d.commit != null || request.signoff_sha !== null : !signoffSha(d.commit) || d.commit !== request.signoff_sha) return "unknown";
    if (item.status === "changes" && d.approved === false && request.answer !== "Approve") return "changes_requested";
    if (item.status !== "approved" || d.approved !== true || request.answer !== "Approve") return "unknown";
    const images = request.images.map(visual);
    if (!images.length || new Set(request.images).size !== images.length || images.some(v => v?.status !== "approved")) return "unknown";
    if (concept) return images.every(v => v?.kind === "concept") ? "concept_only" : "unknown";
    return images.some(v => v?.kind === "final") ? "approved" : "unknown";
  };
  const state = decide();
  const asked = state === "pending" || state === "expired";
  const settled = state === "approved" || state === "changes_requested";
  const sha = asked ? signoffSha(request?.signoff_sha) : settled ? signoffRevision(item!) : null;
  const images: unknown = asked ? request?.images : d.images;
  return {
    state, revision: sha,
    matchesReview: sha && reviewed ? sha === reviewed : null,
    decisionId: asked ? request!.id : typeof d.decision === "string" ? d.decision : null,
    images: (Array.isArray(images) ? images : []).filter(id => typeof id === "string").map(id => {
      const v = visual(id);
      return { id, kind: v?.kind ?? null, status: v?.status ?? null };
    }),
    at: asked ? time(request!.ts, e.now) : time(item?.created_at, e.now),
    link: item && !asked ? threadLink(e.projectId, e.workerId, item.id) : asked ? chatLink(e.projectId) : null,
  };
}
