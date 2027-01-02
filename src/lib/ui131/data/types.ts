// The one read-only model behind Command, Workers, Map, Monitor, Timeline and Review.
// Types only. What each source can and can't prove is in docs/ui131-data.md.
import type {
  BackendKind, Chat, Decision, DashStage, DispatchHold, OrchestrationDashboard, Project, ProjectChat,
  ThreadStatus, ThreadView, Visual, WorkerRow,
} from "../../api.svelte";

/** Snapshots the app already holds. Leave out what isn't loaded: absent means unknown, never empty. */
export interface ModelInput {
  projectId: string;
  /** The caller's clock (for example `chat.now`). Selectors never read the time themselves. */
  now: number;
  /** False while Remote has lost its stream (`remoteState.offline`): nothing is confirmed as live then. */
  connected?: boolean;
  project?: Project | null;
  /** `projects.workers`. Other projects' rows are left out. */
  workers?: readonly WorkerRow[] | null;
  /** `api.orchestrationDashboard`. Desktop only. */
  dashboard?: OrchestrationDashboard | null;
  /** The project chat, with its coordinator and reviewer seats. */
  chat?: ProjectChat | null;
  /** Worker conversations that are already open or cached. */
  views?: readonly ThreadView[] | null;
  /** `projects.openDecisions`, plus any answered ones the caller has. */
  decisions?: readonly Decision[] | null;
  /** `api.orchestrationHolds` pages. `complete` only once `next` came back null. Desktop only. */
  holds?: { rows: readonly DispatchHold[]; complete: boolean } | null;
  visuals?: readonly Visual[] | null;
  groupChats?: readonly Chat[] | null;
}

/** Where to go, in the shape of `app.view`. `itemId` is for `app.focusItem`. */
export type Link =
  | { view: { kind: "thread"; id: string; projectId: string }; itemId: string | null }
  | { view: { kind: "project"; id: string; section: "chat" }; itemId: string | null }
  | { view: { kind: "project"; id: string; section: "group"; chat: string }; itemId: string | null };

export type ActivityState =
  /** Council has current evidence that a turn is running. */
  | "running"
  /** A live local process that waits for the user's answer. */
  | "waiting"
  /** The saved status says something is going on, and nothing current confirms it. */
  | "unconfirmed"
  | "not_running";
export type ActivityReason =
  | "process_running" | "live_stream" | "web_signs" | "asked_you"
  | "starting" | "process_unknown" | "process_gone" | "web_session" | "monitor_only" | "stream_stale"
  | "busy_at_last_attempt" | "stream_unknown" | "sources_disagree" | "offline" | "unknown_status"
  /** Council stopped only its own monitor. The Codex task may still run. */
  | "recovery_timed_out"
  /** Council's launcher or monitor for a Codex task ended. Whether the task did, or was made, isn't known. */
  | "monitor_stopped"
  | "queued" | "turn_finished" | "ended" | "saved_history";
export interface Activity { state: ActivityState; reason: ActivityReason }

/** Something the worker's own CLI or provider did. Council's writes never count. */
export interface ConfirmedEvent { at: number; source: "provider_progress" | "provider_event" | "conversation"; itemId: string | null }
/** When Council last looked or wrote. Says nothing about progress. */
export interface Observation { at: number; source: "provider_check" | "dashboard" | "record" }

export type Device =
  | { kind: "this_computer" }
  | { kind: "device"; name: string }
  | { kind: "cloud"; provider: BackendKind }
  | { kind: "unknown" };

export interface Role {
  kind: "coordinator" | "chat_reviewer" | "worker" | "reviewer";
  /** The worker it reviews, when that is recorded and in this project. */
  reviewOf: string | null;
  /** "title": no record says it reviews; its read-only profile and title do. */
  basis: "record" | "title";
}

export interface Dependency {
  id: string;
  /** "done": marked done, and no hold or queue phase contradicts it. Admission checks more, so never read it as "may start". */
  state: "done" | "open" | "unknown";
  /** Null when the task isn't in this project's data (removed, or another project's). */
  number: number | null;
  title: string | null;
}

export type Hold =
  | { state: "none" }
  | { state: "unknown" }
  | {
      state: "held";
      phase: "uncertain" | "running" | "launch_unknown" | "worker_missing" | "worker_died";
      /**
       * True only with the `record` that the user can acknowledge in Settings. False: there is nothing to
       * acknowledge. Null: the holds list isn't loaded, so nothing shows who can clear it.
       */
      ownerCanClear: boolean | null;
      /** The exact state from the holds list, needed to acknowledge it in Settings. */
      record: DispatchHold["hold"] | null;
      /** Whether the record names the worker's current run. */
      currentGeneration: boolean | null;
      nextAction: string | null;
    };

export interface Blocking {
  /** Who can move it on. "council": it waits for Council's own next step. "unassigned": nobody is on it. */
  kind: "you" | "worker" | "reviewer" | "council" | "provider" | "cycle" | "unassigned" | "unknown";
  reason:
    | "hold" | "answer_needed" | "dependencies" | "dependency_unknown" | "dependency_cycle"
    /** Every local slot is taken. Only then: Council doesn't publish its other reasons. */
    | "waiting_for_slot"
    /** Its dependencies are done. What else it waits for isn't known. */
    | "queue_reason_unknown"
    | "in_review" | "awaiting_review" | "correcting" | "usage_limit" | "failed" | "stopped"
    | "review_failed" | "not_reviewed" | "no_data"
    /** Marked done, but the queue has no verified result of it. */
    | "result_unverified";
  /** Workers it waits for, in this project. */
  workers: string[];
}

export interface Stage {
  value: DashStage;
  /** False when the dashboard is old, or other records contradict it. Show it as past. */
  current: boolean;
}

export interface Verdict {
  outcome: "passed" | "failed" | "stale" | "unknown";
  /** The full commit it names. Null when it doesn't name exactly one, or when that can't be checked (dashboard). */
  revision: string | null;
  /** What was recorded, exact or not. For display only. */
  recordedCommit: string | null;
  branch: string | null;
  summary: string;
  /** Only when that reviewer is in this project. */
  reviewerId: string | null;
  reviewerLabel: string | null;
  at: number | null;
  source: "conversation" | "dashboard";
  link: Link;
}

export interface SignoffEvidence {
  state:
    | "approved" | "changes_requested" | "pending" | "expired" | "missing" | "not_required"
    /** Approves the idea for the worker. Never covers a commit. */
    | "concept_only"
    | "unknown";
  revision: string | null;
  /** Same commit as the latest verdict. Null when either is unknown. */
  matchesReview: boolean | null;
  decisionId: string | null;
  images: { id: string; kind: Visual["kind"] | null; status: Visual["status"] | null }[];
  at: number | null;
  link: Link | null;
}

export interface PublicationRecord { url: string; revision: string; at: number | null; itemId: string }

/** Evidence, not permission. Council's own gate decides at the time of each action. */
export interface ReviewEvidence {
  workerId: string;
  link: Link;
  /**
   * How the latest verdict relates to the work.
   * - published: Council's publication record names the same commit and the worker's pull request
   * - unconfirmed: it names one commit; whether that is still the head isn't known here
   * - stale: Council invalidated it, or the worker is on another branch
   * - unbound: it doesn't name one exact commit
   * - none: the whole conversation is loaded and has no verdict
   * - unknown: only the dashboard's verdict is known, or the records contradict each other
   */
  binding: "published" | "unconfirmed" | "stale" | "unbound" | "none" | "unknown";
  latest: Verdict | null;
  /** The latest verdict that wasn't invalidated: the dashboard's stage follows it. Null: none, or the records contradict each other. */
  standing: Verdict | null;
  /** Newest first. */
  history: Verdict[];
  /** Whether `history` is everything. */
  complete: boolean;
  /** The worker was sent something after the latest verdict. Null when not known. */
  askedSince: boolean | null;
  publication: PublicationRecord | null;
  signoff: SignoffEvidence;
  prUrl: string | null;
}

export interface WorkerModel {
  id: string;
  projectId: string;
  /** Null when no source gives it. */
  number: number | null;
  title: string;
  /** The saved status. Use `activity` to say whether it runs. */
  status: ThreadStatus | string;
  statusConflict: boolean;
  activity: Activity;
  role: Role;
  stage: Stage | null;
  backend: BackendKind;
  model: string | null;
  accountName: string | null;
  device: Device;
  /** Null when unset, or when records of the same time disagree. The same for `prUrl`. */
  branch: string | null;
  prUrl: string | null;
  generation: number | null;
  archived: boolean;
  startedAt: number | null;
  readySince: number | null;
  activityText: string | null;
  error: string | null;
  lastConfirmedEvent: ConfirmedEvent | null;
  lastObservation: Observation | null;
  /** Null: not known, because no dashboard is loaded. */
  dependencies: Dependency[] | null;
  /** Workers in this project that list this one as a dependency. */
  dependents: string[];
  reviewers: string[];
  hold: Hold;
  /** Null: nothing recorded holds it up. */
  blocking: Blocking | null;
  review: ReviewEvidence;
  link: Link;
  createdBy: string | null;
}

export interface SeatModel {
  role: Role;
  /** Null when only the dashboard knows the seat. */
  id: string | null;
  status: string;
  activity: Activity;
  backend: BackendKind;
  device: Device;
  lastConfirmedEvent: ConfirmedEvent | null;
  lastObservation: Observation | null;
  link: Link;
}

export interface Issue {
  code:
    | "foreign_snapshot" | "duplicate_worker" | "status_conflict" | "future_timestamp" | "missing_dependency"
    | "dependency_cycle" | "foreign_review_target" | "foreign_item" | "record_conflict" | "review_order" | "review_conflict" | "dashboard_stale";
  workerId: string | null;
  detail: string;
}

export interface DecisionModel {
  id: string;
  kind: "question" | "signoff" | "concept";
  question: string;
  askedBy: string;
  open: boolean;
  /** A later sign-off request for the same worker replaced it. An answer to it approves nothing. */
  superseded: boolean;
  /** The worker or seat that asked, and waits for the answer. */
  askedIn: string;
  /** The worker it is about or was asked in. Null for the project chat. */
  workerId: string | null;
  revision: string | null;
  at: number | null;
  link: Link;
}

export interface TimelineEvent {
  id: string;
  kind:
    | "message" | "approval" | "denied" | "error" | "note" | "review" | "signoff" | "publication"
    | "decision" | "visual" | "action";
  at: number | null;
  workerId: string | null;
  label: string;
  text: string;
  status: string | null;
  revision: string | null;
  link: Link;
}

export interface ProjectModel {
  projectId: string;
  projectName: string | null;
  now: number;
  connected: boolean;
  /** Which snapshots were usable. False: whatever only they know is unknown. */
  loaded: { workers: boolean; dashboard: boolean; chat: boolean; holds: boolean };
  dashboardAt: number | null;
  /** Null without a dashboard. */
  dashboardStale: boolean | null;
  coordinator: SeatModel | null;
  chatReviewer: SeatModel | null;
  /** By number, then id. Archived ones included. */
  workers: WorkerModel[];
  workerById: ReadonlyMap<string, WorkerModel>;
  decisions: DecisionModel[];
  /** Holds without a worker in this data. `worker_generation` is null when Council removed the worker. */
  unmatchedHolds: DispatchHold[];
  /** Unfinished dependency loops. Each lists its workers by number. */
  cycles: string[][];
  /** Newest first; entries without a usable time come last. */
  events: TimelineEvent[];
  /** Requests of a run that waits right now. `workerId` is null for the coordinator and the chat's reviewer. */
  openApprovals: { itemId: string; threadId: string; workerId: string | null; text: string; at: number | null; link: Link }[];
  capacity: { maxWorkers: number; localRunning: number; freeSlots: number } | null;
  groupChats: { id: string; title: string; link: Link }[];
  issues: Issue[];
}
