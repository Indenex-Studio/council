// What saved records prove about one worker. Mirrors the rules in projects/publication.rs,
// store/signoff.rs and `workerStatus`, but only reports: nothing here grants or repeats a permission.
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

type ActivityThread = Pick<Thread, "status" | "cloud" | "backend" | "generation" | "cloud_monitor" | "cloud_status"> & Partial<Thread>;

/** Whether a turn runs now. `running`: Council's process registry for this run, null when not known. */
export function activityOf(t: ActivityThread, running: boolean | null, now: number, connected = true): Activity {
  const found = observedActivity(t, running, now);
  // Without a stream these are the last things heard, not what happens now.
  return !connected && (found.state === "running" || found.state === "waiting") ? { state: "unconfirmed", reason: "offline" } : found;
}

function observedActivity(t: ActivityThread, running: boolean | null, now: number): Activity {
  const unconfirmed = (reason: Activity["reason"]): Activity => ({ state: "unconfirmed", reason });
  if (isSavedHistory(t as Thread)) return { state: "not_running", reason: "saved_history" };
  const codexCloud = t.cloud && t.backend === "codex";
  const m = t.cloud_monitor, p = t.cloud_status;
  const stale = m?.state === "stale" || p?.provider_status === "stale";
  // Restoring an observer registers a local process, even for a completed turn.
  if (codexCloud && m?.passive && ["starting", "working", "idle"].includes(t.status)) {
    return unconfirmed(stale ? "stream_stale" : "monitor_only");
  }
  switch (t.status) {
    case "queued": return { state: "not_running", reason: "queued" };
    case "idle": return { state: "not_running", reason: "turn_finished" };
    case "done": case "failed": case "stopped": case "usage_limit": return { state: "not_running", reason: "ended" };
    // A Claude web session keeps this status while it works and after it.
    case "cloud_pending": return unconfirmed("web_session");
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
    if ((legacy || confirmed) && m.disconnected === false && time(m.last_event, now)) return { state: "running", reason: "live_stream" };
  }
  if (m?.state === "busy" && (legacy || p?.provider_status === "busy_at_last_attempt") && time(m.last_busy, now)) {
    return unconfirmed("busy_at_last_attempt");
  }
  if (m?.state === "completed") return { state: "not_running", reason: "turn_finished" };
  return unconfirmed("stream_unknown");
}

// What the worker's own CLI produced. Notes, reviews, sign-offs and messages to it are somebody else's.
const OWN = new Set<Item["kind"]>(["assistant", "tool", "approval", "denied"]);

export function lastEvent(t: Pick<Thread, "cloud_monitor"> | null, items: readonly Item[], now: number): ConfirmedEvent | null {
  let best: ConfirmedEvent | null = null;
  const offer = (at: number | null, source: ConfirmedEvent["source"], itemId: string | null = null) => {
    if (at !== null && (!best || at > best.at)) best = { at, source, itemId };
  };
  offer(time(t?.cloud_monitor?.last_activity, now), "provider_progress");
  offer(time(t?.cloud_monitor?.last_event, now), "provider_event");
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
    outcome: stale ? "stale" : i.status === "failed" || d.passed === false ? "failed"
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
  /** The newest record of the worker. Null when only the dashboard knows it. */
  thread: Pick<Thread, "branch" | "visual" | "pr_url"> | null;
  branch: string | null;
  prUrl: string | null;
  /** The loaded conversation, oldest first, or null. */
  items: readonly Item[] | null;
  hasOlder: boolean;
  /** The dashboard's latest verdict. It leaves out invalidated ones. */
  dashboardVerdict: Verdict | null;
  /** This worker's visual sign-off requests. */
  requests: readonly Decision[];
  visuals: ReadonlyMap<string, Visual>;
  knownWorker: (id: string) => boolean;
  now: number;
}

export function reviewEvidence(e: EvidenceInput): { evidence: ReviewEvidence; orderConflict: boolean } {
  const items = e.items ?? [];
  const loaded = e.items !== null;
  const complete = loaded && !e.hasOlder;
  const reviews = items.map((item, at) => ({ item, at })).filter(x => x.item.kind === "review");
  const last = reviews.at(-1);
  // The conversation's order decides which verdict is the latest, as in the gate. Times that say otherwise make it unknown.
  const orderConflict = !!last && reviews.some(r => r.item.created_at > last.item.created_at);
  const history = reviews.map(r => verdictOf(r.item, e.projectId, e.knownWorker, e.now)).reverse();
  let latest = history[0] ?? null;
  // The dashboard was read after this conversation: its verdict is newer than anything loaded here.
  const ahead = !!e.dashboardVerdict && (!latest || (e.dashboardVerdict.at ?? 0) > (latest.at ?? Infinity));
  if (ahead) history.unshift(latest = e.dashboardVerdict!);

  let publication: PublicationRecord | null = null, publishedAt = -1;
  let askedSince: boolean | null = latest && loaded && !ahead ? false : null;
  items.forEach((i, at) => {
    const p = publicationOf(i, e.now);
    if (p) { publication = p; publishedAt = at; }
    if (askedSince !== null && last && at > last.at && i.kind === "user" && i.status !== "failed") askedSince = true;
  });
  const published = publication as PublicationRecord | null;

  let binding: ReviewEvidence["binding"];
  if (orderConflict) binding = "unknown";
  else if (!latest) binding = complete ? "none" : "unknown";
  else if (latest.outcome === "stale") binding = "stale";
  else if (!latest.revision) binding = "unbound";
  else if (latest.source === "conversation" && latest.branch !== e.branch) binding = "stale";
  else if (!ahead && last && latest.outcome === "passed" && published && publishedAt > last.at && askedSince === false &&
      published.revision === latest.revision && published.url === e.prUrl) binding = "published";
  else binding = "unconfirmed";

  return {
    orderConflict,
    evidence: {
      workerId: e.workerId, link: threadLink(e.projectId, e.workerId), binding, latest, history,
      complete: complete && !ahead, askedSince, publication: published,
      signoff: signoffEvidence(e, items, complete, latest?.revision ?? null), prUrl: e.prUrl,
    },
  };
}

// `EXPIRED` in store/signoff.rs: the answer of a request that no longer covered the work.
const EXPIRED = "Expired visual request. No approval granted.";

function signoffEvidence(e: EvidenceInput, items: readonly Item[], complete: boolean, reviewed: string | null): SignoffEvidence {
  const newest = Math.max(...e.requests.map(d => d.ts));
  const top = e.requests.filter(d => d.ts === newest);
  const request = top.length === 1 ? top[0] : null;
  const item = items.filter(i => i.kind === "signoff").at(-1) ?? null;
  const d = item?.data ?? {};
  const revision = exactRevision(d.commit);

  const decide = (): SignoffEvidence["state"] => {
    if (top.length > 1) return "unknown";
    if (request && request.answer === null) return "pending";
    if (request?.answer?.startsWith(EXPIRED)) return "expired";
    if (!item) {
      if (!complete || !e.thread || request) return "unknown";
      return e.thread.visual ? "missing" : "not_required";
    }
    // An answered request without its own entry: the entry shown is from an earlier round.
    if (request && d.decision !== request.id) return "unknown";
    if (item.status === "changes" && d.approved !== true) return "changes_requested";
    if (item.status !== "approved" || d.approved !== true) return "unknown";
    if (d.concept_only === true) return "concept_only";
    return revision && d.branch === e.branch && (!request?.signoff_sha || request.signoff_sha === revision) ? "approved" : "unknown";
  };
  const state = decide();
  const asked = state === "pending" || state === "expired";
  const sha = asked ? exactRevision(request?.signoff_sha) : revision;
  const images: unknown = asked ? request?.images : d.images;
  return {
    state, revision: sha,
    matchesReview: sha && reviewed ? sha === reviewed : null,
    decisionId: asked ? request!.id : typeof d.decision === "string" ? d.decision : null,
    images: (Array.isArray(images) ? images : []).filter(id => typeof id === "string").map(id => {
      const v = e.visuals.get(id);
      return { id, kind: v?.kind ?? null, status: v?.status ?? null };
    }),
    at: asked ? time(request!.ts, e.now) : time(item?.created_at, e.now),
    link: item && !asked ? threadLink(e.projectId, e.workerId, item.id) : asked ? chatLink(e.projectId) : null,
  };
}
