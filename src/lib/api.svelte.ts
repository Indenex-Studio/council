// Typed wrappers over the Rust commands. The front end talks to nothing else.
import type { PatchAnswer, PreferencePatch } from "./ui131/preferences";
import type { Category, Lane, NewCard, PartChange, Plan, Recent, Summary } from "./design/plan";
import type { DesignState, Entry as DesignEntry, EntryDataOf, EntryKind, Evidence, ImportPreview, StoredFile } from "./design/types";
import type { Left, ProfileCheck, SaveFailure, StartFailure } from "./accountSignin/model";
import { forgetHistory } from "./historyCache";
import { readGroupList } from "./groupLists";
import { invoke as tauriInvoke } from "@tauri-apps/api/core";
import { listen as tauriListen } from "@tauri-apps/api/event";

// In `npm run dev` outside Tauri, use a mock so the UI can be worked on in a browser.
export const inTauri = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
/** Council Remote: this page is served by Council to a paired phone or laptop (see remote/mod.rs). */
export const isRemote = !inTauri && !import.meta.env.DEV;

/** Set when this browser isn't (or is no longer) paired; App shows how to pair. */
export const remoteState = $state({ unpaired: false, offline: false });

const DESKTOP_ONLY = "That only works in Council on your computer.";

// Requests can fail long after a later one got through. Only news from the
// latest one may say that Council is out of reach.
let sent = 0;
let reached = 0;

async function remoteInvoke<T>(cmd: string, args?: Record<string, unknown>, signal?: AbortSignal): Promise<T> {
  const request = ++sent;
  let r: Response;
  try {
    r = await fetch(`/api/invoke/${cmd}`, { method: "POST", headers: { "content-type": "application/json", "x-council": "1" }, body: JSON.stringify(args ?? {}), signal });
  } catch {
    // Given up here, which says nothing about the connection.
    if (signal?.aborted) throw "Cancelled";
    if (request > reached && !remoteState.offline) {
      remoteState.offline = true;
      if (!lostAt) emit("remote-lost", { stream: false });
    }
    throw "Can't reach Council. Is your computer on, and is Tailscale connected?";
  }
  reached = Math.max(reached, request);
  const back = remoteState.offline;
  remoteState.offline = false;
  // The stream never closed, so no reconnect follows. A lost one reports its own.
  if (back && !lostAt) emit("remote-reachable", null);
  if (r.status === 401) {
    remoteState.unpaired = true;
    forgetHistory(null);
    throw "This device isn't paired with Council.";
  }
  const j = await r.json().catch(() => ({ error: `Council answered ${r.status}` }));
  if ("error" in j) throw j.error;
  return j.ok as T;
}

/** `signal` ends a Remote request. The desktop app can't take back a call to Rust. */
async function invoke<T>(cmd: string, args?: Record<string, unknown>, signal?: AbortSignal): Promise<T> {
  if (import.meta.env.DEV && !inTauri) {
    const { mockInvoke } = await import("./devmock");
    return mockInvoke<T>(cmd, args);
  }
  if (isRemote) return remoteInvoke<T>(cmd, args, signal);
  return tauriInvoke<T>(cmd, args);
}

// One event stream for the whole page, shared by every listener.
type Listener = (payload: unknown) => void;
const listeners = new Map<string, Set<Listener>>();
const emit = (name: string, payload: unknown) => listeners.get(name)?.forEach(cb => cb(payload));
let source: EventSource | null = null;
let lostAt = $state(0);
/** The event stream dropped and hasn't reopened. A request may still get through meanwhile. */
export const streamLost = () => lostAt > 0;
function ensureSource() {
  if (source) return;
  source = new EventSource("/api/events");
  source.onmessage = (e) => {
    try {
      const { name, payload } = JSON.parse(e.data) as { name: string; payload: unknown };
      listeners.get(name)?.forEach((cb) => cb(payload));
    } catch {
      /* ignore */
    }
  };
  source.onopen = () => {
    reached = sent;
    remoteState.offline = false;
    // Back after a while away (phone asleep): reload rather than show stale state.
    if (lostAt && Date.now() - lostAt > 20_000) location.reload();
    else if (lostAt) listeners.get("remote-reconnected")?.forEach(cb => cb(null));
    lostAt = 0;
  };
  source.addEventListener("resync", () => location.reload());
  source.onerror = () => {
    if (!lostAt) {
      lostAt = Date.now();
      emit("remote-lost", { stream: true });
    }
    remoteState.offline = true;
    // A 401 closes the stream for good: check whether we're still paired, then retry.
    if (source?.readyState === EventSource.CLOSED) {
      source = null;
      setTimeout(() => {
        void remoteInvoke("app_info").then(ensureSource, () => {});
      }, 5000);
    }
  };
}

/** Subscribe to an event from the Rust side. Returns an unsubscribe function. */
export async function onEvent<T>(name: string, cb: (payload: T) => void): Promise<() => void> {
  if (import.meta.env.DEV && !inTauri) {
    const { mockListen } = await import("./devmock");
    return mockListen(name, cb as (p: unknown) => void);
  }
  if (isRemote) {
    if (!listeners.has(name)) listeners.set(name, new Set());
    const l = cb as Listener;
    listeners.get(name)!.add(l);
    ensureSource();
    return () => listeners.get(name)?.delete(l);
  }
  return tauriListen<T>(name, (e) => cb(e.payload));
}

export type BackendKind = "claude" | "codex";

export interface Account {
  id: string;
  kind: BackendKind;
  name: string;
  folder: string | null;
}

export interface McpServer {
  name: string;
  command: string | null;
  args: string[];
  env: Record<string, string>;
  url: string | null;
  enabled: boolean;
}

export interface WorkerTools {
  mcp_off: string[];
  account_connectors: boolean;
  codex_browser: boolean;
  codex_computer_use: boolean;
  coordinator_approves: boolean;
  repo_settings: boolean;
  cloud_default: boolean;
  claude_cloud_default: boolean;
  codex_cloud_env: string;
  /** Extra repo folders (or .md files) indexed into Knowledge, besides the root, docs/ and wiki/. */
  knowledge_paths: string[];
  /** Problems players report as GitHub issues, which Council imports and starts workers on. */
  player_reports: PlayerReports;
}

export interface PlayerReports {
  enabled: boolean;
  title_prefix: string;
  label: string;
  at_once: number;
  per_day: number;
  merge_without_asking: boolean;
}

export interface Settings {
  claude_path: string;
  codex_path: string;
  max_workers: number;
  command_allowlist: string[];
  /** "system" (follow the OS between theme_light and theme_dark) or a theme id from themes.ts. "light"/"dark" are older values meaning theme_light/theme_dark. */
  theme: string;
  theme_light: string;
  theme_dark: string;
  github_enabled: boolean;
  notifications: boolean;
  claude_branch_pattern: string;
  codex_branch_pattern: string;
  claude_model: string;
  codex_model: string;
  user_name: string;
  mcp_servers: McpServer[];
  gh_path: string;
  github_confirm_writes: boolean;
  copy_unapproved_work: boolean;
  auto_update: boolean;
  allowed_sites: string[];
  remote_enabled: boolean;
  remote_port: number;
  remote_public_host: string;
  coordinator_rules: string;
  worker_rules: string;
  reviewer_rules: string;
  visual_rules: string;
  heartbeat_minutes: number;
  stall_minutes: number;
  /** Days until a finished, merged local worker's folder is removed (0 = never). */
  worktree_keep_days: number;
  resume_after_restart: boolean;
  autonomous_handoffs: boolean;
  single_owner: boolean;
  local_leads: boolean;
  cloud_first: boolean;
  codex_reviews_here: boolean;
  cloud_overflow: boolean;
  cloud_overflow_limit: number;
  cloud_task_limit: number;
  settings_version: number;
  adaptive_routing: boolean;
  parking_auto: boolean;
  index_auto: boolean;
  font: string;
  text_size: number;
  ui_zoom: number;
  /** Text spacing and each project's appearance, in a versioned format; {} = nothing recorded yet. Missing = this backend would drop it. Keep what you don't know. */
  ui_preferences?: Record<string, unknown>;
  chunked_replies: boolean;
  coordinator_delegates: boolean;
  web_research: boolean;
  auto_approve: "off" | "reads" | "routine" | "all";
  devices: DeviceConfig[];
  runner_units: string[];
  default_device: string;
  visual_device: string;
}

export interface RemoteDevice {
  id: string;
  name: string;
  created_at: number;
  last_seen: number;
}

export interface RemoteStatus {
  enabled: boolean;
  port: number;
  listening: boolean;
  error: string | null;
  tailscale: { installed: boolean; running: boolean; state: string; dns_name: string | null; served: boolean };
  serve_command: string;
  url: string | null;
  devices: RemoteDevice[];
  public_host: string;
  cloudflared: { installed: boolean; running: boolean };
}

export interface CliStatus {
  kind: BackendKind;
  path: string | null;
  version: string | null;
  error: string | null;
  fix: string | null;
}

export interface AccountStatus {
  id: string;
  signed_in: boolean;
  detail: string;
  email: string | null;
  expires_at: string | null;
  error: string | null;
  fix: string | null;
}

export type BackendError = "usage_limit" | "not_signed_in" | "other";

export interface TestResult {
  id: string;
  ok: boolean;
  reply: string;
  elapsed_ms: number;
  error: BackendError | null;
  message: string | null;
  fix: string | null;
}

/** What the sign-in commands answer (src-tauri/src/signin.rs). */
export type SignInStarted = { state: "waiting" } | { state: "terminal"; command: string } | { state: "failed"; reason: StartFailure };
export type SignInEnded = { state: "checked"; check: ProfileCheck } | { state: "timed_out" | "stopped" | "stop_unconfirmed" };
/** `gone`: the program is confirmed stopped. `left`: what the profile holds now, when known. */
export type SignInCancelled = { gone: boolean; left: Left | null };
export type SignInSaved = { state: "saved"; account_id: string } | { state: "failed"; reason: SaveFailure };

export interface SetupReport {
  clis: CliStatus[];
  accounts: AccountStatus[];
}

export interface AppInfo {
  version: string;
  data_dir: string;
  config_dir: string;
}

export interface Chat {
  id: string;
  association_generation: number;
  project_id: string | null;
  kind: "ask" | "group" | "project";
  title: string;
  created_at: number;
  updated_at: number;
}

export interface Seat {
  id: string;
  chat_id: string;
  account_id: string;
  backend: BackendKind;
  label: string;
  session_id: string | null;
  role: "ask" | "group";
}

export type MessageStatus = "running" | "done" | "failed" | "stopped" | "usage_limit" | "not_signed_in" | "timed_out";

export interface Message {
  images?: string[];
  id: string;
  chat_id: string;
  seat_id: string | null;
  speaker: "user" | "seat" | "system" | "summary";
  label: string;
  text: string;
  status: MessageStatus;
  elapsed_ms: number | null;
  error: string | null;
  exchange: number;
  created_at: number;
}

export interface ChatView {
  revision: string;
  unchanged: boolean;
  has_older: boolean;
  has_newer?: boolean;
  running_after?: string | null;
  latest_summary: string | null;
  has_answer: boolean;
  chat: Chat;
  seats: Seat[];
  messages: Message[];
  running_group: boolean;
}

export type ChatEvent =
  | { kind: "delta"; chat_id: string; message_id: string; text: string }
  | { kind: "activity"; chat_id: string; message_id: string; text: string }
  | { kind: "finished"; chat_id: string; message_id: string }
  | { kind: "changed"; chat_id: string };

export interface GroupState {
  chat_id: string;
  running: boolean;
  round: number;
  rounds: number;
  speaker: string | null;
  error: string | null;
  trimmed: number;
}

export interface AccountLimit {
  account_id: string;
  limited: boolean;
  resets_at: number | null;
  /** 0–100: the tightest usage window, as the CLI last reported it. */
  used_pct?: number | null;
  usage_resets_at?: number | null;
  checked_at?: number | null;
}

export type ArtifactKind = "html" | "md" | "code" | "svg" | "mermaid" | "csv";

export interface Artifact {
  id: string;
  project_id: string | null;
  title: string;
  kind: ArtifactKind;
  lang: string | null;
  source_kind: "message" | "user" | "thread";
  source_id: string | null;
  chat_id: string | null;
  author_backend: "claude" | "codex" | "user" | null;
  author_label: string;
  created_at: number;
  updated_at: number;
  latest: number;
}

export interface ArtifactVersion {
  n: number;
  note: string | null;
  author: string | null;
  created_at: number;
}

export interface Project {
  id: string;
  name: string;
  short: string;
  instructions: string;
  repo_path: string | null;
  base_branch: string | null;
  github_repo: string | null;
  coordinator_backend: BackendKind;
  coordinator_account_id: string | null;
  default_worker_accounts: string[];
  worker_tools: WorkerTools;
  coordinator_prompt: string;
  coordinator_rules: string;
  reviewer_account_id: string | null;
  both_reply: boolean;
  board: string | null;
  created_at: number;
  updated_at: number;
}

export interface ProjectInput {
  name: string;
  short: string;
  instructions: string;
  repo_path: string | null;
  base_branch: string | null;
  github_repo: string | null;
  coordinator_backend: BackendKind | null;
  coordinator_account_id: string | null;
  default_worker_accounts: string[];
  worker_tools: WorkerTools;
  coordinator_prompt: string;
  coordinator_rules: string;
  reviewer_account_id: string | null;
  both_reply: boolean;
  board: string | null;
}

export type ThreadStatus = "cloud_pending" | "queued" | "starting" | "working" | "waiting_for_you" | "idle" | "done" | "failed" | "stopped" | "usage_limit";
export type Profile = "read_only" | "edit_in_worktree" | "edit_and_push";

export interface CloudMonitor {
  state: "connecting" | "live" | "busy" | "unknown" | "stale" | "completed" | "failed" | "unsupported" | "unavailable";
  passive?: boolean;
  stream_generation?: number | null;
  since: number;
  last_event: number | null;
  last_activity: number | null;
  activity: string | null;
  last_busy: number | null;
  last_check: number | null;
  transport_error: number | null;
  warned: boolean;
  disconnected: boolean;
}

// Newer backends include this verdict on snapshots and events. Relative ages
// describe that read only. The UI clock uses the original monitor timestamps.
export interface CloudStatus {
  connectivity: "confirmed" | "unknown";
  provider_status: "live" | "stale" | "busy_at_last_attempt" | "unknown";
  passive_reconciliation: "unsupported";
  // Local monitor recovery after a restart. Never a remote cancellation.
  recovery?: "none" | "pending" | "unconfirmed" | "timed_out";
  recovery_deadline_ms?: number | null;
  provider_progress_age_minutes: number | null;
  inactivity_age_minutes: number | null;
  busy_age_minutes: number | null;
}

/** A Claude web session as far as its check-ins and pushes show it (`WebSession` in Rust). Times are when Council first saw them. */
export interface WebSession {
  state: "starting" | "working" | "asked" | "messaged" | "quiet" | "finished" | "stopped" | "unread";
  sign_at: number | null;
  check_in_at: number | null;
  check_in: string | null;
  pushed_at: number | null;
  /** Only when it is stopped: "finished", or "failed" and the kind of error. */
  ended: string | null;
}

export interface Thread {
  cloud_monitor?: CloudMonitor | null;
  cloud_status?: CloudStatus | null;
  /** Only while the thread is `cloud_pending`. Older backends don't send it. */
  web_session?: WebSession | null;
  id: string;
  project_id: string;
  number: number;
  title: string;
  /** Empty in the list of workers. `threadInstructions` has it. */
  task: string;
  backend: BackendKind;
  account_id: string | null;
  model: string | null;
  profile: Profile;
  status: ThreadStatus;
  generation?: number;
  session_id: string | null;
  worktree_path: string | null;
  branch: string | null;
  base: string | null;
  issue: number | null;
  pr_url: string | null;
  started_at: number | null;
  updated_at: number | null;
  last_activity: string | null;
  created_by: string;
  error: string | null;
  plan: { text: string; status: string }[] | null;
  extra_allow: string[];
  kind: "worker" | "coordinator" | "reviewer";
  visual: boolean;
  cloud: boolean;
  cloud_env: string | null;
}

/** The message a project chat message answers, as the timeline keeps it. */
export interface ReplyTo {
  id: string;
  from: string;
  text: string;
}

/** A text file sent with a chat message, as the timeline keeps it. */
export type SentFile = { name: string; chars: number };

export interface Item {
  id: string;
  thread_id: string;
  kind: "user" | "assistant" | "tool" | "approval" | "denied" | "error" | "system" | "note" | "review" | "image" | "signoff";
  label: string;
  text: string;
  data: any;
  status: string | null;
  ref: string | null;
  created_at: number;
}

export interface Decision {
  id: string;
  project_id: string;
  thread_id: string;
  asked_by: string;
  question: string;
  options: string[];
  recommended: number | null;
  answer: string | null;
  ts: number;
  images: string[];
  signoff_for: string | null;
  signoff_sha: string | null;
  concept_only: boolean;
  /** Looks of a graphical worker to pick from, and that worker. Missing from an older Council. */
  looks?: { name: string; note: string; images: string[] }[] | null;
  looks_for?: string | null;
}

export interface Visual {
  id: string;
  project_id: string;
  thread_id: string | null;
  kind: "concept" | "progress" | "final";
  caption: string;
  file: string;
  mime: string;
  by_label: string;
  by_backend: string;
  status: "new" | "approved" | "changes";
  feedback: string | null;
  created_at: number;
  /** The media this one is the "after" of. */
  before_id?: string | null;
}

/** The largest video that the window plays from memory. WebKitGTK breaks off larger ones, from about 2 MB, with a
 *  decode error although the file is fine. */
export const VIDEO_IN_MEMORY = 1024 * 1024;

/** An address that a <video> plays. `path` is the video's path in council-visual://localhost. Whoever asked calls
 *  URL.revokeObjectURL when done, which does nothing to an address on this computer. A video from memory lets the
 *  page copy its frames; WebKitGTK refuses that for the other kind, so those videos have no still pictures. */
export function playerUrl(video: Blob, path: string): Promise<string> {
  return inTauri && video.size > VIDEO_IN_MEMORY ? tauriInvoke<string>("video_address", { path }) : Promise.resolve(URL.createObjectURL(video));
}

/** Where the window loads a shared image from (a placeholder drawing in the browser dev mock). */
export function visualUrl(id: string): string {
  if (import.meta.env.DEV && !inTauri) {
    const hue = [...id].reduce((h, c) => h + c.charCodeAt(0), 0) % 360;
    return "data:image/svg+xml," + encodeURIComponent(`<svg xmlns="http://www.w3.org/2000/svg" width="640" height="400"><rect width="640" height="400" fill="hsl(${hue},35%,35%)"/><path d="M0 300 L160 180 L300 260 L460 120 L640 280 V400 H0Z" fill="hsl(${hue},40%,22%)"/><circle cx="520" cy="90" r="40" fill="hsl(${hue},60%,75%)"/></svg>`);
  }
  return isRemote ? `/api/visual/${id}` : `council-visual://localhost/${id}`;
}

/** The same picture made small, for cards and lists: the page keeps every picture it shows decoded at its full size. */
export function previewUrl(id: string): string {
  const url = visualUrl(id);
  return url.startsWith("data:") ? url : url + "/preview";
}

export interface ProjectChat {
  revision: string;
  unchanged: boolean;
  has_older: boolean;
  coordinator: Thread | null;
  reviewer: Thread | null;
  coordinator_running: boolean;
  reviewer_running: boolean;
  /** While no account can take the coordinator's next turn: when one can again (unix ms), if known. */
  out_of_usage?: { until: number | null; paused?: boolean } | null;
  items: Item[];
  decisions: Decision[];
}

export interface Issue {
  number: number;
  title: string;
  state: string;
  url: string;
  labels: string[];
  assignees: string[];
  body: string | null;
  comments: { author: string; body: string; created_at: string }[];
  updated_at: string | null;
}

export interface Card {
  id: string;
  kind: "issue" | "pull_request" | "draft";
  number: number | null;
  title: string;
  state: string;
  url: string | null;
  repo: string | null;
  assignees: string[];
  labels: string[];
  status: string | null;
  updated_at: string;
}

export interface Board {
  owner: string;
  number: number;
  title: string;
  url: string;
  project_id: string;
  status_field_id: string | null;
  columns: { id: string; name: string }[];
  cards: Card[];
  fetched_at: number;
}

export interface IssueChange {
  add_labels?: string[];
  remove_labels?: string[];
  add_assignees?: string[];
  remove_assignees?: string[];
  comment?: string | null;
  close?: boolean;
}

export interface ThreadView {
  decisions: Decision[];
  revision: string;
  unchanged: boolean;
  has_older: boolean;
  thread: Thread;
  items: Item[];
  running: boolean;
  dirty: boolean | null;
  git_error: string | null;
  /** Where a local worker's commits stand. */
  delivery: { uncommitted: boolean; unpushed: number; pushed: boolean; commits: number } | null;
}

/** A finished worker's folder on this computer. `keep`: why it stays; null when it can go. */
export interface WorktreeRow { id: string; number: number; title: string; project: string; done: boolean; bytes: number; keep: { key: string; why: string } | null }
export interface WorktreeSurvey {
  phase: "" | "looking" | "looked" | "removing" | "removed";
  done: number;
  total: number;
  rows: WorktreeRow[];
  /** Folders that no worker here belongs to. */
  unknown: number;
  removed: number;
  freed: number;
  error: string | null;
}

export interface FileChange {
  path: string;
  status: "added" | "modified" | "deleted" | "renamed" | "untracked";
  added: number;
  removed: number;
  patch: string;
}

export interface FileInfo {
  name: string;
  size: number;
  modified: number;
  kind: "text" | "markdown" | "image" | "pdf" | "other";
}

export interface UpdateStatus {
  current: string;
  supported: boolean;
  auto: boolean;
  available: { version: string; notes: string | null; date: string | null } | null;
  ready: string | null;
  checked_at: number | null;
  error: string | null;
  installing: boolean;
}

export interface WorkerRow {
  thread: Thread;
  project_name: string;
  account_name: string;
  running: boolean;
  /** Hidden from the board and thread lists; still reachable by link. */
  archived?: boolean;
  /** The worker this one was started to review. */
  review_of?: string | null;
}

export type ThreadEvent = { generation?: number; project_id?: string; account_id?: string | null; thread_kind?: Thread["kind"] } & (
  | { thread_id: string; kind: "cloud_monitor"; monitor: CloudMonitor; cloud_status?: CloudStatus | null; session_id: string | null }
  | { thread_id: string; kind: "pr"; url: string }
  /** Council just looked for check-ins and pushes of this web session. */
  | { thread_id: string; kind: "web_session" }
  | { thread_id: string; kind: "process"; generation: number; running: boolean; requeued?: boolean }
  | { thread_id: string; kind: "item" | "item_updated"; item: Item }
  | { thread_id: string; kind: "status"; status: ThreadStatus; cloud_status?: CloudStatus | null; session_id?: string | null; error?: string | null; turn_id?: string }
  | { thread_id: string; kind: "delta" | "activity"; text: string; turn_id?: string; message_id?: string }
  | { thread_id: string; kind: "plan"; plan: { text: string; status: string }[] });

export type KnowledgeKind = "decision" | "design" | "work" | "review" | "signoff" | "note" | "summary" | "doc";

export interface KnowledgeEntry {
  id: string;
  project_id: string;
  kind: KnowledgeKind;
  title: string;
  body: string;
  tags: string[];
  /** "thread", "file" (repo doc; source_id is the path), "chat" … */
  source_kind: string | null;
  source_id: string | null;
  source_url: string | null;
  by_label: string;
  pinned: boolean;
  created_at: number;
  updated_at: number;
}

export interface KnowledgeHit {
  source: "entry" | "message" | "item";
  id: string;
  kind: string;
  title: string;
  /** Matched words wrapped in ⟦ ⟧. */
  snippet: string;
  parent_id: string | null;
  at: number;
}

export interface KnowledgeOverview {
  counts: [string, number][];
  recent: KnowledgeEntry[];
  docs: [string, number][];
}

export interface KnowledgeAnswer {
  answer: string;
  sources: { n: number; id: string; kind: string; title: string }[];
  account: string;
}

/** How much a backup, or this computer, holds. */
export interface BackupContents { projects: number; chats: number; threads: number; entries: number }
export interface BackupState {
  last_at: number | null;
  last_commit: string | null;
  last_error: string | null;
  skipped: string[];
  files: number;
  bytes: number;
  restored_from: string | null;
  base?: string | null;
  dirty?: boolean;
  conflict?: { commit: string; message: string; first: boolean; there?: BackupContents | null; here?: BackupContents | null; much_less?: boolean } | null;
  pulled?: string | null;
}
export interface BackupStatus { problem?: string | null; state: BackupState; running: boolean; repo: string; hours: number; media: boolean; sync: boolean; device: string; device_name: string }
export interface BackupEntry { commit: string; at: number; message: string; much_less?: boolean; unknown?: boolean }

export interface VoiceStatus { ready: boolean; downloading: boolean; progress: number; error: string | null; model_bytes: number; loaded: boolean }

export type ParkStatus = "parked" | "next" | "doing" | "done" | "dropped";
export interface Parked {
  id: string;
  project_id: string;
  title: string;
  detail: string;
  status: ParkStatus;
  source_kind: "thread" | "chat" | null;
  source_id: string | null;
  source_item: string | null;
  by_label: string;
  created_at: number;
  updated_at: number;
}

export interface IndexTopic {
  id: string;
  project_id: string | null;
  source_kind: "thread" | "chat";
  source_id: string;
  item_id: string | null;
  title: string;
  category: string;
  tags: string[];
  created_at: number;
  updated_at: number;
  source_label: string;
  project_name: string | null;
  open_as: "thread" | "project_chat" | "group" | "ask" | "none";
}
export interface IndexData { items: IndexTopic[]; categories: [string, number][]; tags: [string, number][]; unindexed: number }

export interface DeviceConfig { name: string; host: string; council: string; repos: Record<string, string> }
export interface DeviceHello { ok: boolean; version: string; host: string; home: string; programs: Record<string, string | null> }

export interface RunnerUnit { unit: string; state: string; user: boolean }
export interface ComputerRunners { device: string; label: string; runners: RunnerUnit[]; error: string | null }

export type Provider = "claude" | "codex";
export interface OrchestrationPolicy {
  profile?: "balanced" | "quality" | "performance" | "conservation" | "custom";
  provider?: Provider;
  model?: string;
  effort?: string;
  speed?: "standard";
  pinned?: boolean;
  preferred?: string[];
  fallbacks?: string[];
  denied?: string[];
  allowed?: string[];
  account_id?: string;
  provider_caps?: Partial<Record<Provider, number>>;
  role_defaults?: Partial<Record<"coordinator" | "reviewer" | "worker", { model?: string; effort?: string }>>;
  cross_provider_review?: "off" | "prefer" | "require";
  review_providers?: Provider[];
  max_parallel?: number;
  max_retries?: number;
}
/** One deliverable (`project_delivery`). Its five states are separate on purpose. */
export interface Deliverable {
  id: string;
  number: number;
  title: string;
  backend: Provider;
  account: string | null;
  cloud: boolean;
  branch: string | null;
  head: string | null;
  pr_url: string | null;
  acceptance: string | null;
  assignment: "open" | "accepted" | "closed";
  execution: "queued" | "sent" | "acknowledged" | "running" | "disconnected" | "uncertain" | "stopped" | "failed" | "completed";
  files: { paths: string[]; held: boolean };
  review: "not handed in" | "waiting for a reviewer" | "under review" | "partly reviewed" | "changes requested" | "failed" | "passed";
  publication: string;
  ready_sha: string | null;
  milestone: { text: string; sha: string | null; at: number } | null;
  blockers: string[];
  next: { who: "you" | "owner" | "coordinator" | "council" | "reviewer" | "nobody"; action: string };
  decisions: { id: string; question: string }[];
  findings: { id: string; problem: string; origin: string }[];
  parts: { id: string; number: number; output: string; state: "working" | "handed" | "integrated" | "dropped"; why: string }[];
  part_of: number | null;
  led_by: number | null;
  evidence: { kind: string; command: string; outcome: string; commit: string; tree: string | null; environment: string | null; skipped: string[]; failures: string[]; current: boolean; at: number }[];
  metrics: Record<string, number | null>;
}
export interface ProjectDelivery {
  enabled: boolean;
  paused: {
    since: number;
    reason: string | null;
    stopped: { id: string; number: number; title: string; confirmed: boolean }[];
    remote: { id: string; number: number; title: string; execution: string }[];
    reminders_cancelled: number;
  } | null;
  deliverables: Deliverable[];
}
export interface OrchestrationTask {
  task_kind?: string;
  review_of?: string;
  dependencies?: string[];
  files?: string[];
  acceptance?: string;
  risk?: "routine" | "standard" | "low" | "medium" | "high" | "critical";
  complexity?: "low" | "medium" | "high" | "critical";
  blocking?: boolean;
  context_tokens?: number;
  max_retries?: number;
}
export interface OrchestrationInput {
  preview_kind?: "policy";
  cloud?: boolean;
  task?: OrchestrationTask & { visual?: boolean };
  account_id?: string;
  scope: "global" | "provider" | "project" | "agent";
  provider?: Provider;
  project_id?: string;
  thread_id?: string;
  policy?: OrchestrationPolicy;
}
interface Runner { provider: Provider; account_id: string }
export interface OrchestrationState {
  cloud?: boolean;
  inherited_effort?: boolean;
  /** Per model and effort in this project over 30 days: tasks accepted, mean first pass and corrections. */
  track_record?: { provider: string; model: string; effort: string | null; task_kind: string; tasks: number; mean_first_pass_ms: number; mean_corrections: number }[];
  constraints?: OrchestrationPolicy | null;
  supported_policy_fields?: string[];
  benchmark?: { status: string; rows: import("./orchestration").BenchmarkRow[] };
  policy: OrchestrationPolicy;
  models: (Runner & { id: string; capability_sources?: Record<string, string>; effort_source?: string; context_source?: string; evidence_ref?: string; can_confirm?: boolean; superseded?: boolean; source?: string; observed_at_ms?: number; billing_source?: string; generation_source?: string; expires_at_ms?: number; transport?: "local" | "cloud"; billing?: string; auto?: boolean; verified?: boolean; account_available?: boolean; available: boolean; efforts: string[]; speeds: string[]; context_window: number | null; capabilities: string[] })[];
  usage: (Runner & { remaining_pct: number | null; weekly_remaining_pct: number | null; reset_at_ms: number | null; weekly_reset_at_ms: number | null; observed_at_ms: number; input_tokens: number | null; output_tokens: number | null })[];
  agents: (Runner & { thread_id: string; generation: number; requested_model: string | null; confirmed_model: string | null; confirmed_effort?: string; effort: string | null; speed: string; reason: string })[];
}
export interface OrchestrationPreview {
  effort_source?: "provider_managed" | "requested";
  account_id?: string | null;
  status: "selected" | "blocked" | "unverified";
  provider: Provider | null;
  model: string | null;
  effort: string | null;
  speed: string | null;
  reason: string;
}

/** A cloud launch that was never confirmed. `hold` is the exact state to acknowledge. */
export interface DispatchHold {
  hold: {
    project: string;
    id: string;
    row: number;
    revision: string;
    attempt: number;
    phase: "uncertain" | "launch_unknown";
    /** null once the worker is gone. */
    worker_generation: number | null;
  };
  project_name: string | null;
  title: string | null;
  worker_status: string | null;
  next_action: string;
  provider: Provider;
  account_id: string;
  files: string[] | null;
}

export interface MigrationRoute {
  role: string;
  status: string;
  reason: string;
  assignment: "candidate" | "saved";
  account_id: string | null;
  thread_id: string | null;
  stored_account_id: string | null;
  stored_model: string | null;
  transport: "local" | "cloud" | null;
  model: string | null;
  effort: string | null;
  model_source?: string;
  coverage: string;
  allowance: string;
}
export interface MigrationChoice { status: string; account_id: string | null; provider: Provider | null; reason: string }
export interface MigrationPreview {
  project_id: string;
  status: "preview" | "unknown";
  reason?: string;
  legacy?: Record<string, unknown>;
  delegation?: Record<"default" | Provider, MigrationChoice>;
  overrides: { scope: string; id: string; provider: string; policy: OrchestrationPolicy }[];
  routes: MigrationRoute[];
}

export type DashStage =
  | "blocked" | "ready" | "running" | "reviewing" | "needs_you" | "awaiting_review" | "in_review"
  | "correcting" | "verified" | "reviewed" | "done" | "failed" | "stopped" | "limited"
  | "unreviewed" | "finished" | "review_failed";
export interface DashVerdict { passed: boolean; commit: string | null; summary: string; by_thread: string | null; at: number }
export interface DashTask {
  id: string; number: number; title: string; status: string; stage: DashStage;
  backend: BackendKind; model: string | null; cloud: boolean; task_kind: string | null; priority: number | null;
  review_of: string | null; dependencies: string[]; blocked_by: string[]; reviewers: string[];
  queue_phase: string | null; attempts: number; started_at: number | null; updated_at: number | null;
  last_activity: string | null; error: string | null; branch: string | null; pr_url: string | null;
  latest_review: DashVerdict | null; reviews_passed: number; reviews_failed: number; ready_since: number | null;
  archived: boolean; untracked: string | null;
}
export interface StaleTask {
  id: string; number: number; title: string; stage: DashStage; reason: string; idle_ms: number;
  branch: string | null; pr_url: string | null; dependents: number[];
}
export interface ArchiveOutcome { archived: string[]; skipped: [string, string][] }
export interface DashSummary {
  total: number; stages: Partial<Record<DashStage, number>>; running: number; local_running_all: number;
  max_workers: number; free_slots: number; idle_ready: number; oldest_ready_ms: number | null;
  reviews_passed: number; reviews_failed: number; awaiting_correction: number; retries: number;
  archived: number;
}
export interface OrchestrationDashboard {
  project_id: string; generated_at: number; auto_approve: string; summary: DashSummary; tasks: DashTask[];
  edges: { from: string; to: string; kind: "dependency" | "review" }[];
  seats: { kind: string; status: string; backend: BackendKind; updated_at: number | null }[];
  actions: { thread_id: string; action: string; sha: string; detail: string | null; at: number }[];
}

/** Settings → Optimization (orchestration/overview.rs). Null means Council couldn't measure it. */
export interface Overview {
  generated_at: number;
  /** Start of the measured time, at most 24 hours ago. Null when Council has no records yet. */
  measured_from: number | null;
  projects: OverviewProject[];
  computer: {
    supported: boolean; cpu_used_pct: number | null; memory_used_pct: number | null; memory_total_bytes: number | null;
    slots_used: number; slots: number;
    /** 0 to 1. */
    slot_use: number | null;
    idle_while_ready_ms: number; builds: number; builds_waiting: number;
  };
  devices: { name: string; running: number }[];
  accounts: OverviewAccount[];
  codex: CodexHealth;
}
/** How often the connection to Codex is lost. Counted in sessions. */
export interface CodexHealth {
  /** Newest version first. `version` is null for work from before Council kept this. */
  groups: { version: string | null; codex: string | null; role: "coordinator" | "lead" | "worker" | "reviewer"; cloud: boolean; sessions: number; lost: number; answered: number }[];
  recent: { project_id: string; thread_id: string; number: number; role: "coordinator" | "lead" | "worker" | "reviewer"; at: number; why: string; ran_ms: number | null; silent_ms: number | null; answered: boolean }[];
}
export interface OverviewProject {
  id: string; name: string; local: number; cloud: number; needs_you: number; quiet: number; queued: number;
  waiting: { reason: string; workers: { id: string; number: number }[] }[];
  unchecked: number; finished: number; median_wait_ms: number | null;
}
export interface OverviewAccount {
  id: string; name: string; kind: BackendKind; running: number;
  models: { name: string; workers: number; confirmed: boolean }[];
  limited: boolean; limited_until: number | null;
  short_used_pct: number | null; short_resets_at: number | null;
  weekly_used_pct: number | null; weekly_resets_at: number | null; usage_read_at: number | null;
}

export const api = {
  orchestrationHolds: (after: number | null) =>
    isRemote ? Promise.reject(DESKTOP_ONLY) : invoke<{ total: number; holds: DispatchHold[]; next: number | null }>("orchestration_holds", { after }),
  orchestrationHoldAcknowledge: (input: { hold: DispatchHold["hold"]; remote_may_continue: true }) =>
    inTauri ? tauriInvoke<{ acknowledged: DispatchHold["hold"] }>("orchestration_hold_acknowledge", { input }) : Promise.reject(DESKTOP_ONLY),
  optimizationSnapshot: () => isRemote ? Promise.reject(DESKTOP_ONLY) : invoke<Overview>("optimization_snapshot"),
  orchestrationMigrationPreview: (projectId: string) =>
    inTauri ? tauriInvoke<MigrationPreview>("orchestration_migration_preview", { projectId }) : Promise.reject(DESKTOP_ONLY),
  orchestrationSubscription: (input: { account_id: string; provider: Provider; model: string; transport: "local" | "cloud" } &
    ({ action: "confirm"; subscription_only: true; expires_at_ms: number; current_generation?: boolean; capabilities?: string[]; efforts?: string[]; context_window?: number; evidence_ref?: string } | { action: "revoke" })) =>
    inTauri ? tauriInvoke<{ action: "confirm" | "revoke" }>("orchestration_subscription", { input }) : Promise.reject(DESKTOP_ONLY),
  projectDelivery: (projectId: string) => invoke<ProjectDelivery>("project_delivery", { projectId }),
  projectPause: (projectId: string, reason: string | null) => invoke<unknown>("project_pause", { projectId, reason }),
  projectResume: (projectId: string) => invoke<unknown>("project_resume", { projectId }),
  orchestrationDashboard: (projectId: string) =>
    isRemote ? Promise.reject(DESKTOP_ONLY) : invoke<OrchestrationDashboard>("orchestration_dashboard", { projectId }),
  orchestrationStale: (projectId: string) =>
    isRemote ? Promise.reject(DESKTOP_ONLY) : invoke<StaleTask[]>("orchestration_stale", { projectId }),
  orchestrationArchive: (projectId: string, ids: string[]) =>
    isRemote ? Promise.reject(DESKTOP_ONLY) : invoke<ArchiveOutcome>("orchestration_archive", { projectId, ids }),
  orchestrationRestore: (projectId: string, ids: string[]) =>
    isRemote ? Promise.reject(DESKTOP_ONLY) : invoke<number>("orchestration_restore", { projectId, ids }),
  orchestrationGet: (input: OrchestrationInput) => invoke<OrchestrationState>("orchestration_get", { input }),
  orchestrationSet: (input: OrchestrationInput & { policy: OrchestrationPolicy }) => invoke<OrchestrationState>("orchestration_set", { input }),
  orchestrationPreview: (input: OrchestrationInput) => invoke<OrchestrationPreview>("orchestration_preview", { input }),
  appInfo: () => invoke<AppInfo>("app_info"),
  settingsGet: () => invoke<Settings>("settings_get"),
  /** Changes only what differs from `base`, the copy the form was opened with. Fails, and saves nothing, when one of those was changed elsewhere meanwhile. */
  settingsSet: (settings: Settings, base: Settings) => invoke<Settings>("settings_set", { settings, base }),
  /** Changes only appearance settings, and only while they still are as `expected`. */
  preferencesPatch: ({ expected, changes }: PreferencePatch) => invoke<PatchAnswer>("preferences_patch", { expected, changes }),
  accountsList: () => invoke<Account[]>("accounts_list"),
  accountAdd: (kind: BackendKind, name: string, folder: string) =>
    invoke<Account>("account_add", { account: { kind, name, folder } }),
  accountRename: (id: string, name: string) => invoke<Account>("account_rename", { id, name }),
  accountRemove: (id: string) => invoke<void>("account_remove", { id }),
  signinStart: (attempt: string, kind: BackendKind, accountId: string | null) => invoke<SignInStarted>("signin_start", { attempt, kind, accountId }),
  signinWait: (attempt: string) => invoke<SignInEnded>("signin_wait", { attempt }),
  /** True once the CLI is confirmed gone. */
  signinCancel: (attempt: string) => invoke<SignInCancelled>("signin_cancel", { attempt }),
  /** Null: the CLI may still be running. */
  signinTerminal: (attempt: string, unreachable: boolean) => invoke<string | null>("signin_terminal", { attempt, unreachable }),
  signinCheck: (attempt: string) => invoke<ProfileCheck>("signin_check", { attempt }),
  signinSave: (attempt: string, name: string) => invoke<SignInSaved>("signin_save", { attempt, name }),
  setupStatus: () => invoke<SetupReport>("setup_status"),
  setupTestPrompt: (id: string) => invoke<TestResult>("setup_test_prompt", { id }),
  chatsRecent: () => invoke<Chat[]>("chats_recent"),
  chatInfo: (id: string) => invoke<Chat>("chat_info", { id }),
  chatGet: (id: string, limit?: number, known?: string, after?: string, refresh?: string[], runningAfter?: string) => invoke<ChatView>("chat_get", { id, limit, known, after, refresh, runningAfter }),
  chatRename: (id: string, title: string) => invoke<void>("chat_rename", { id, title }),
  chatDelete: (id: string, expectedProject: string | null, expectedGeneration: number) => invoke<void>("chat_delete", { id, expectedProject, expectedGeneration }).then(result => { forgetHistory({ kind: "chat", id }); return result; }),
  askSend: (chatId: string | null, prompt: string, accountIds: string[], images?: string[], sendId?: string) =>
    invoke<{ chat_id: string }>("ask_send", { chatId, prompt, accountIds, images, sendId }),
  replyStop: (messageId: string, expectedProject: string | null, expectedGeneration: number) => invoke<void>("reply_stop", { messageId, expectedProject, expectedGeneration }),
  replyRetry: (messageId: string) => invoke<void>("reply_retry", { messageId }),
  groupStart: (chatId: string) => invoke<void>("group_start", { chatId }),
  groupPost: (chatId: string, text: string, expectedProject: string | null, expectedGeneration: number, images?: string[], sendId?: string) => invoke<void>("group_post", { chatId, text, expectedProject, expectedGeneration, images, sendId }),
  groupRun: (chatId: string, rounds: number, only: string | null, expectedProject: string | null, expectedGeneration: number) => invoke<void>("group_run", { chatId, rounds, only, expectedProject, expectedGeneration }),
  groupStop: (chatId: string, expectedProject: string | null, expectedGeneration: number) => invoke<void>("group_stop", { chatId, expectedProject, expectedGeneration }),
  groupSummarize: (chatId: string, accountId: string, expectedProject: string | null, expectedGeneration: number) => invoke<void>("group_summarize", { chatId, accountId, expectedProject, expectedGeneration }),
  projectGroupStart: (projectId: string, accountIds: string[] = []) => invoke<string>("project_group_start", { projectId, accountIds }),
  threadInstructions: (id: string) => invoke<{ instructions: string; task: string; cloud: boolean }>("thread_instructions", { id }),
  chatSetProject: (chatId: string, projectId: string | null, expectedProject: string | null, expectedGeneration: number) => invoke<void>("chat_set_project", { chatId, projectId, expectedProject, expectedGeneration }),
  projectGroupChats: (projectId: string) => readGroupList(projectId, () => invoke<Chat[]>("project_group_chats", { projectId })),
  projectGroupToCoordinator: (chatId: string, expectedProject: string | null, expectedGeneration: number) => invoke<void>("project_group_to_coordinator", { chatId, expectedProject, expectedGeneration }),
  visualsList: (projectId: string, threadId: string | null = null) => invoke<Visual[]>("visuals_list", { projectId, threadId }),
  visualDelete: (id: string) => invoke<void>("visual_delete", { id }),
  visualGet: (id: string) => invoke<Visual>("visual_get", { id }),
  /** Add an image, video or model from the user's disk (raw bytes, no base64). */
  visualUpload: async (projectId: string, file: File, kind: Visual["kind"], caption: string): Promise<Visual> => {
    if (import.meta.env.DEV && !inTauri) return invoke<Visual>("visual_upload", { projectId, name: file.name, kind, caption });
    if (isRemote) {
      const r = await fetch("/api/upload/visual", { method: "POST", headers: { "x-council": "1", "x-project": encodeURIComponent(projectId), "x-kind": kind, "x-caption": encodeURIComponent(caption) }, body: file });
      const j = await r.json().catch(() => ({ error: `Council answered ${r.status}` }));
      if ("error" in j) throw j.error;
      return j.ok as Visual;
    }
    const bytes = new Uint8Array(await file.arrayBuffer());
    return tauriInvoke<Visual>("visual_upload", bytes, { headers: { "x-project": encodeURIComponent(projectId), "x-kind": kind, "x-caption": encodeURIComponent(caption) } });
  },
  accountLimits: () => invoke<AccountLimit[]>("account_limits"),
  artifactsList: (projectId: string | null = null) => invoke<Artifact[]>("artifacts_list", { projectId }),
  artifactGet: (id: string) => invoke<{ artifact: Artifact; versions: ArtifactVersion[] }>("artifact_get", { id }),
  artifactRead: (id: string, n: number) => invoke<string>("artifact_read", { id, n }),
  artifactCreate: (req: { title: string; kind: ArtifactKind; lang: string | null; content: string; message_id: string | null }) =>
    invoke<Artifact>("artifact_create", { req }),
  artifactSave: (id: string, content: string, note: string | null, author: string | null = null) =>
    invoke<number>("artifact_save", { id, content, note, author }),
  artifactRename: (id: string, title: string) => invoke<void>("artifact_rename", { id, title }),
  artifactDiff: (id: string, a: number, b: number) => invoke<string>("artifact_diff", { id, a, b }),
  artifactPreviewUrl: async (id: string, n: number) => {
    const u = await invoke<string>("artifact_preview_url", { id, n });
    return isRemote ? u.replace(/^council-artifact:\/\/localhost\//, "/artifact/") : u;
  },
  artifactExport: (id: string, n: number, path: string) => isRemote ? Promise.reject(DESKTOP_ONLY) : invoke<void>("artifact_export", { id, n, path }),
  artifactOpenExternal: (id: string, n: number) => isRemote ? Promise.reject(DESKTOP_ONLY) : invoke<void>("artifact_open_external", { id, n }),
  panePopout: (id: string) => isRemote ? Promise.reject(DESKTOP_ONLY) : invoke<void>("pane_popout", { id }),
  projectsList: () => invoke<Project[]>("projects_list"),
  projectGet: (id: string) => invoke<Project>("project_get", { id }),
  /** The Council assistant's own project, made on first use. `projectsList` leaves it out. */
  assistantProject: () => invoke<Project>("assistant_project"),
  projectCreate: (project: ProjectInput) => invoke<Project>("project_create", { project }),
  projectUpdate: (id: string, project: ProjectInput) => invoke<Project>("project_update", { id, project }),
  projectDelete: async (id: string) => {
    const removed = await invoke<{ groups: string[]; threads: string[]; cleanup_warning: string | null }>("project_delete", { id });
    for (const group of removed.groups) forgetHistory({ kind: "chat", id: group });
    forgetHistory({ kind: "project", id, threads: removed.threads });
    return removed.cleanup_warning;
  },
  mcpImportCandidates: () => invoke<McpServer[]>("mcp_import_candidates"),
  projectChat: (projectId: string, limit?: number, known?: string) => invoke<ProjectChat>("project_chat", { projectId, limit, known }),
  projectChatSend: (projectId: string, text: string, images: string[] = [], expectedSeats?: [string, string | null, boolean], sendId?: string, replyTo?: string, files?: { name: string; text: string }[], page?: string) => invoke<void>("project_chat_send", { projectId, text, images, expectedSeats, sendId, replyTo, files, page }),
  clipboardImage: inTauri ? () => invoke<string | null>("clipboard_image") : undefined,
  /** Desktop only: the bytes of a file from the latest drop on the window. */
  droppedFile: (drop: number, index: number) => invoke<ArrayBuffer>("dropped_file", { drop, index }),
  /** Save a pasted image (a data URL) and return its ID. */
  chatImageAdd: (data: string) => invoke<string>("chat_image_add", { data }),
  decisionAnswer: (id: string, answer: string) => invoke<void>("decision_answer", { id, answer }),
  decisionsOpen: () => invoke<Decision[]>("decisions_open"),
  seatStop: (projectId: string, kind: "coordinator" | "reviewer", seat: Thread) =>
    invoke<void>("seat_stop", { projectId, kind, id: seat.id, accountId: seat.account_id, generation: seat.generation }),
  seatInterrupt: (projectId: string, kind: "coordinator" | "reviewer", seat: Thread) =>
    invoke<void>("seat_interrupt", { projectId, kind, id: seat.id, accountId: seat.account_id, generation: seat.generation }),
  githubIssues: (projectId: string, search: string | null = null) => invoke<Issue[]>("github_issues", { projectId, search }),
  githubIssue: (projectId: string, number: number) => invoke<Issue>("github_issue", { projectId, number }),
  githubIssueUpdate: (projectId: string, number: number, change: IssueChange) => invoke<void>("github_issue_update", { projectId, number, change }),
  githubIssueCreate: (projectId: string, title: string, body: string, status: string | null) => invoke<string>("github_issue_create", { projectId, title, body, status }),
  boardGet: (projectId: string, refresh: boolean) => invoke<Board>("board_get", { projectId, refresh }),
  boardSetStatus: (projectId: string, itemId: string, column: string) => invoke<Board>("board_set_status", { projectId, itemId, column }),
  githubBoards: (owner: string) => invoke<{ number: number; title: string; owner: string; items: number }[]>("github_boards", { owner }),
  threadOpenPr: (id: string, title: string, closes: boolean) => invoke<string>("thread_open_pr", { id, title, closes }),
  threadRelease: (id: string, note: string) => invoke<void>("thread_release", { id, note }),
  threadPrState: (id: string) => invoke<{ state: string; url: string } | null>("thread_pr_state", { id }),
  fromIssue: (projectId: string, number: number, note: string) => invoke<void>("from_issue", { projectId, number, note }),
  remoteStatus: () => invoke<RemoteStatus>("remote_status"),
  remoteSet: (enabled: boolean, port: number, publicHost: string) => invoke<void>("remote_set", { enabled, port, publicHost }),
  remotePair: (via: "tailscale" | "cloudflare") => invoke<{ url: string; qr_svg: string; expires_in_secs: number }>("remote_pair", { via }),
  remoteRevoke: (id: string) => invoke<void>("remote_revoke", { id }),
  /** On a paired device: which one this is. */
  remoteWhoami: async (): Promise<RemoteDevice | null> => {
    const r = await fetch("/api/whoami");
    return r.ok ? ((await r.json()).device as RemoteDevice) : null;
  },
  openClaudeCloud: async (session: string) => {
    if (!/^(session_|cse_)[a-zA-Z0-9_-]{8,128}$/.test(session)) throw new Error("Invalid Claude session");
    if (isRemote) {
      window.open(`https://claude.ai/code/${session}`, "_blank", "noopener");
      return;
    }
    return invoke<void>("open_claude_cloud", { session });
  },
  openGithub: async (url: string) => {
    if (isRemote) {
      if (/^https:\/\/github\.com\//.test(url)) window.open(url, "_blank", "noopener");
      return;
    }
    return invoke<void>("open_github", { url });
  },
  repoCheck: (path: string) => invoke<string>("repo_check", { path }),
  repoClone: (path: string, repo: string, branch: string) => isRemote ? Promise.reject(DESKTOP_ONLY) : invoke<string>("repo_clone", { path, repo, branch }),
  filesList: (projectId: string) => invoke<FileInfo[]>("files_list", { projectId }),
  fileUpload: (projectId: string, name: string, base64: string) => invoke<FileInfo>("file_upload", { projectId, name, base64 }),
  fileRead: (projectId: string, name: string) => invoke<{ kind: string; content: string; truncated: boolean }>("file_read", { projectId, name }),
  fileDelete: (projectId: string, name: string) => invoke<void>("file_delete", { projectId, name }),
  fileOpenExternal: (projectId: string, name: string) => isRemote ? Promise.reject(DESKTOP_ONLY) : invoke<void>("file_open_external", { projectId, name }),
  threadCreate: (req: { project_id: string; title: string; task: string; account_id: string; profile: Profile; model: string | null; orchestration_task?: OrchestrationTask & { review_head?: string }; effort?: string; speed?: "standard"; issue?: number | null; visual?: boolean; small_tweak?: boolean; cloud?: boolean; device?: string | null }) =>
    invoke<Thread>("thread_create", { req }),
  threadsList: (projectId: string) => invoke<Thread[]>("threads_list", { projectId }),
  // Header reads may target a reserved assistant ID. Page reads validate a revision.
  threadGet: (id: string, limit?: number, key?: string | string[]) => invoke<ThreadView>("thread_get",
    Array.isArray(key) ? { id, limit, messageIds: key } : limit === 0 ? { id, limit, messageId: key } : { id, limit, known: key }),
  threadCloudRecover: (id: string, generation: number, itemId: string, expected: string) =>
    invoke<void>("thread_cloud_recover", { id, generation, itemId, expected }),
  threadSend: (id: string, text: string, images?: string[], expectedAccount?: string, sendId?: string) => invoke<void>("thread_send", { id, text, images, expectedAccount, sendId }),
  threadAllowSite: (id: string, itemId: string, generation: number, site: string) =>
    invoke<void>("thread_allow_site", { id, itemId, generation, site }),
  threadAnswer: (id: string, itemId: string, allow: boolean, remember = false) => invoke<void>("thread_answer", { id, itemId, allow, remember }),
  threadInterrupt: (id: string) => invoke<void>("thread_interrupt", { id }),
  threadStop: (id: string) => invoke<void>("thread_stop", { id }),
  threadResume: (id: string, message: string | null) => invoke<void>("thread_resume", { id, message }),
  threadSwitch: (id: string, accountId: string, model: string | null) => invoke<void>("thread_switch", { id, accountId, model }),
  threadMarkDone: (id: string) => invoke<void>("thread_mark_done", { id }),
  threadRerunDenied: (id: string, itemId: string) => invoke<void>("thread_rerun_denied", { id, itemId }),
  worktreesFound: () => invoke<WorktreeSurvey>("worktrees_found"),
  worktreesLook: () => invoke<WorktreeSurvey>("worktrees_look"),
  worktreesRemove: (ids: string[]) => invoke<WorktreeSurvey>("worktrees_remove", { ids }),
  threadRemove: (id: string, deleteWorktree: boolean, force: boolean) => invoke<void>("thread_remove", { id, deleteWorktree, force }).then(result => { forgetHistory({ kind: "thread", id }); return result; }),
  threadChanges: (id: string) => invoke<FileChange[]>("thread_changes", { id }),
  threadRunning: (id: string) => invoke<boolean>("thread_running", { id }),
  workersList: (signal?: AbortSignal) => invoke<WorkerRow[]>("workers_list", undefined, signal),
  updateStatus: () => invoke<UpdateStatus>("update_status"),
  updateCheck: () => invoke<UpdateStatus>("update_check"),
  updateInstall: () => invoke<void>("update_install"),
  knowledgeOverview: (projectId: string) => invoke<KnowledgeOverview>("knowledge_overview", { projectId }),
  knowledgeList: (projectId: string, kind: string | null, file: string | null = null) => invoke<KnowledgeEntry[]>("knowledge_list", { projectId, kind, file }),
  knowledgeSearch: (projectId: string, query: string) => invoke<KnowledgeHit[]>("knowledge_search", { projectId, query }),
  knowledgeGet: (id: string) => invoke<KnowledgeEntry>("knowledge_get", { id }),
  knowledgeSave: (entry: { project_id: string; kind: "decision" | "design" | "note" | "summary"; title: string; body: string; tags?: string[]; source_kind?: string | null; source_id?: string | null; auto_title?: boolean }, expectedGeneration?: number) =>
    invoke<KnowledgeEntry>("knowledge_save", { entry, expectedGeneration }),
  knowledgeUpdate: (id: string, title: string, body: string, tags: string[], pinned: boolean) => invoke<KnowledgeEntry>("knowledge_update", { id, title, body, tags, pinned }),
  knowledgeDelete: (id: string) => invoke<void>("knowledge_delete", { id }),
  knowledgeAsk: (projectId: string, question: string) => invoke<KnowledgeAnswer>("knowledge_ask", { projectId, question }),
  backupStatus: () => invoke<BackupStatus>("backup_status"),
  backupConfigure: (repo: string, hours: number, media: boolean, sync: boolean | null = null, deviceName: string | null = null) => isRemote ? Promise.reject(DESKTOP_ONLY) : invoke<void>("backup_configure", { repo, hours, media, sync, deviceName }),
  syncResolve: (keepMine: boolean) => invoke<void>("sync_resolve", { keepMine }),
  backupCreateRepo: (name: string) => isRemote ? Promise.reject(DESKTOP_ONLY) : invoke<string>("backup_create_repo", { name }),
  backupNow: () => invoke<BackupState>("backup_now"),
  backupList: () => invoke<BackupEntry[]>("backup_list"),
  backupRestore: (commit: string) => isRemote ? Promise.reject(DESKTOP_ONLY) : invoke<void>("backup_restore", { commit }),
  voiceStatus: () => invoke<VoiceStatus>("voice_status"),
  voiceDownload: () => isRemote ? Promise.reject(DESKTOP_ONLY) : invoke<void>("voice_download"),
  voiceArm: () => invoke<void>("voice_arm"),
  /** 16 kHz mono samples → text, transcribed on the computer running Council. */
  voiceTranscribe: async (pcm: Float32Array, hint: string, fast = false): Promise<string> => {
    const headers: Record<string, string> = { "x-hint": encodeURIComponent(hint) };
    if (fast) headers["x-fast"] = "1";
    if (import.meta.env.DEV && !inTauri) return invoke<string>("voice_transcribe", {});
    if (isRemote) {
      const r = await fetch("/api/upload/voice", { method: "POST", headers: { "x-council": "1", ...headers }, body: new Blob([new Float32Array(pcm)]) });
      const j = await r.json().catch(() => ({ error: `Council answered ${r.status}` }));
      if ("error" in j) throw j.error;
      return j.ok as string;
    }
    return tauriInvoke<string>("voice_transcribe", new Uint8Array(pcm.buffer, pcm.byteOffset, pcm.byteLength), { headers });
  },
  parkedList: (projectId: string) => invoke<Parked[]>("parked_list", { projectId }),
  parkedAdd: (projectId: string, title: string, detail: string, source: { kind: "thread" | "chat"; id: string; item?: string | null } | null = null, autoTitle = false, expectedGeneration?: number) =>
    invoke<Parked | null>("parked_add", { projectId, title, detail, sourceKind: source?.kind ?? null, sourceId: source?.id ?? null, sourceItem: source?.item ?? null, autoTitle, expectedGeneration }),
  parkedUpdate: (id: string, title: string, detail: string, status: ParkStatus) => invoke<Parked>("parked_update", { id, title, detail, status }),
  parkedDelete: (id: string) => invoke<void>("parked_delete", { id }),
  parkedMoveMany: (projectId: string, ids: string[], status: ParkStatus) => invoke<number>("parked_move_many", { projectId, ids, status }),
  parkedDeleteMany: (projectId: string, ids: string[]) => invoke<number>("parked_delete_many", { projectId, ids }),
  parkedScan: (projectId: string) => invoke<number>("parked_scan", { projectId }),
  indexList: (filter: { q?: string; category?: string | null; tag?: string | null; project_id?: string | null; limit?: number }) => invoke<IndexData>("index_list", { filter: { q: "", ...filter } }),
  indexUpdate: (id: string, title: string, category: string, tags: string[]) => invoke<unknown>("index_update", { id, title, category, tags }),
  indexDelete: (id: string) => invoke<void>("index_delete", { id }),
  indexBackfill: (limit: number) => invoke<number>("index_backfill", { limit }),
  devicesSet: (devices: DeviceConfig[], defaultDevice: string, visualDevice?: string) => isRemote ? Promise.reject(DESKTOP_ONLY) : invoke<void>("devices_set", { devices, defaultDevice, visualDevice: visualDevice ?? null }),
  devicesDefault: (device: string) => invoke<void>("devices_default", { device }),
  deviceCheck: (device: DeviceConfig) => isRemote ? Promise.reject(DESKTOP_ONLY) : invoke<DeviceHello>("device_check", { device }),
  deviceClone: (device: string, projectId: string, path: string) => isRemote ? Promise.reject(DESKTOP_ONLY) : invoke<void>("device_clone", { device, projectId, path }),
  runnersOverview: () => invoke<ComputerRunners[]>("runners_overview"),
  runnersSet: (device: string, start: boolean, units: string[] = []) => invoke<RunnerUnit[]>("runners_set", { device, start, units }),
  runnersMove: (to: string) => invoke<string>("runners_move", { to }),
  runnersRule: () => invoke<{ rule: string; path: string }>("runners_rule"),
  runnersPatterns: (patterns: string[]) => isRemote ? Promise.reject(DESKTOP_ONLY) : invoke<void>("runners_patterns", { patterns }),
  // The Design Studio (src/lib/design, src-tauri/src/design). Everything it reads was imported before; nothing is written back.
  designGet: (projectId: string) => invoke<DesignState>("design_get", { projectId }),
  designEnable: (projectId: string, enabled: boolean) => invoke<DesignState>("design_enable", { projectId, enabled }),
  /** Reads and checks a folder on this computer, and saves nothing. */
  designPreview: (projectId: string, path: string) => isRemote ? Promise.reject(DESKTOP_ONLY) : invoke<ImportPreview>("design_preview", { projectId, path }),
  /** Imports the folder as a new revision and opens it. Fails when it no longer is what the preview showed. */
  designImport: (projectId: string, path: string, revision: string) => isRemote ? Promise.reject(DESKTOP_ONLY) : invoke<DesignState>("design_import", { projectId, path, revision }),
  /** Stops a running preview or import. Nothing of it is kept. */
  designCancel: (projectId: string) => isRemote ? Promise.reject(DESKTOP_ONLY) : invoke<void>("design_cancel", { projectId }),
  /** Opens another stored revision, for example to go back. */
  designSwitch: (projectId: string, revision: string) => invoke<DesignState>("design_switch", { projectId, revision }),
  /** Removes Council's copies of the imported files. Notes and decisions stay, and so do the source files. */
  designClear: (projectId: string) => invoke<DesignState>("design_clear", { projectId }),
  designFiles: (projectId: string, revision: string) => invoke<StoredFile[]>("design_files", { projectId, revision }),
  /** The texts of stored JSON, CSV and Markdown files, in the order asked for. */
  designTexts: (projectId: string, revision: string, paths: string[]) => invoke<string[]>("design_texts", { projectId, revision, paths }),
  /** A stored picture or video as a data URL. */
  designMedia: (projectId: string, revision: string, path: string) => invoke<string>("design_media", { projectId, revision, path }),
  designEntrySave: <K extends EntryKind>(projectId: string, entry: { id: string | null; kind: K; subject: string | null; revision: string; data: EntryDataOf[K] }) =>
    invoke<DesignEntry<K>>("design_entry_save", { projectId, entry }),
  designEntryDelete: (projectId: string, id: string) => invoke<void>("design_entry_delete", { projectId, id }),
  /** Writes an export (.md, .json or .csv) to a path the person chose in the Save dialog. */
  designExport: (path: string, text: string) => isRemote ? Promise.reject(DESKTOP_ONLY) : invoke<void>("design_export", { path, text }),
  /** The Plan board: the project's GitHub board, with what Council knows about each card. `refresh` asks GitHub again. */
  designPlan: (projectId: string, refresh = false) => invoke<Plan>("design_plan", { projectId, refresh }),
  /** The cards that were worked on, completed and pushed in the last minutes, at most a day. Asks GitHub each time. */
  designPlanRecent: (projectId: string, minutes: number) => invoke<Recent>("design_plan_recent", { projectId, minutes }),
  /** A few sentences about the same work, written by a model. It uses the person's account: only when they ask. */
  designPlanSummary: (projectId: string, minutes: number) => invoke<Summary>("design_plan_summary", { projectId, minutes }),
  /** Turns Council's own upkeep of the board on or off, and says which column each lane uses. */
  designPlanSet: (projectId: string, auto: boolean, lanes: Record<Lane, string | null>) => invoke<Plan>("design_plan_set", { projectId, auto, lanes }),
  /** Makes a GitHub issue with its labels, in Planned. Without a number GitHub couldn't be reached, and Council tries again. */
  designPlanAdd: (projectId: string, card: NewCard) => invoke<{ number: number | null; plan: Plan }>("design_plan_add", { projectId, card }),
  /** Asks the coordinator to start on a card, in the project chat. */
  designPlanStart: (projectId: string, number: number) => invoke<void>("design_plan_start", { projectId, number }),
  designPlanMove: (projectId: string, id: string, lane: Lane) => invoke<Plan>("design_plan_move", { projectId, id, lane }),
  /** Drops a card that never got onto GitHub's board. */
  designPlanDrop: (projectId: string, id: string) => invoke<Plan>("design_plan_drop", { projectId, id }),
  designPlanTag: (projectId: string, id: string, category: Category | null, tags: string[]) => invoke<Plan>("design_plan_tag", { projectId, id, category, tags }),
  /** One version of a design doc, as Markdown. */
  designPlanDoc: (projectId: string, id: string, version: number) => invoke<string>("design_plan_doc", { projectId, id, version }),
  /** A new version, or a new doc without `id`. `number` links it to a card. */
  designPlanDocSave: (projectId: string, doc: { id: string | null; title: string; text: string; number: number | null }) => invoke<Plan>("design_plan_doc_save", { projectId, ...doc }),
  /** Adds a part to the design model, or changes one. */
  designPlanPartSave: (projectId: string, part: PartChange) => invoke<Plan>("design_plan_part_save", { projectId, part }),
  /** Takes a part out. What is in it moves up. */
  designPlanPartRemove: (projectId: string, id: string) => invoke<Plan>("design_plan_part_remove", { projectId, id }),
  /** Says which part a card (by issue number) or a doc (by ID) belongs to. */
  designPlanFile: (projectId: string, what: { number: number } | { doc: string }, part: string | null) => invoke<Plan>("design_plan_file", { projectId, number: null, doc: null, ...what, part }),
  /** Asks the coordinator to build or tidy the design model. */
  designPlanArrange: (projectId: string) => invoke<void>("design_plan_arrange", { projectId }),
  /** What GitHub says about links in the project's own repository. Read-only. */
  designEvidence: (projectId: string, urls: string[], refresh = false) => invoke<Evidence[]>("design_evidence", { projectId, urls, refresh }),
  selftestMode: () => invoke<string | null>("selftest_mode"),
  selftestArtifact: (kind: "html" | "mermaid") => invoke<string>("selftest_artifact", { kind }),
  selftestReport: (report: { results: Record<string, string>; top_still_app: boolean; mermaid: string }) => invoke<void>("selftest_report", { report }),
};

export function backendLabel(k: BackendKind): string {
  return k === "claude" ? "Claude" : "ChatGPT";
}
