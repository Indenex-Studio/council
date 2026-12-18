// Typed wrappers over the Rust commands. The front end talks to nothing else.
import { invoke as tauriInvoke } from "@tauri-apps/api/core";
import { listen as tauriListen } from "@tauri-apps/api/event";

// In `npm run dev` outside Tauri, use a mock so the UI can be worked on in a browser.
const inTauri = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
async function invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  if (import.meta.env.DEV && !inTauri) {
    const { mockInvoke } = await import("./devmock");
    return mockInvoke<T>(cmd, args);
  }
  return tauriInvoke<T>(cmd, args);
}

/** Subscribe to an event from the Rust side. Returns an unsubscribe function. */
export async function onEvent<T>(name: string, cb: (payload: T) => void): Promise<() => void> {
  if (import.meta.env.DEV && !inTauri) {
    const { mockListen } = await import("./devmock");
    return mockListen(name, cb as (p: unknown) => void);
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
  codex_cloud_env: string;
}

export interface Settings {
  claude_path: string;
  codex_path: string;
  max_workers: number;
  command_allowlist: string[];
  theme: "system" | "light" | "dark";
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
  auto_update: boolean;
  allowed_sites: string[];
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
  reviewer_account_id: string | null;
  both_reply: boolean;
  board: string | null;
}

export type ThreadStatus = "queued" | "starting" | "working" | "waiting_for_you" | "idle" | "done" | "failed" | "stopped" | "usage_limit";
export type Profile = "read_only" | "edit_in_worktree" | "edit_and_push";

export interface Thread {
  id: string;
  project_id: string;
  number: number;
  title: string;
  task: string;
  backend: BackendKind;
  account_id: string | null;
  model: string | null;
  profile: Profile;
  status: ThreadStatus;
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
}

/** Where the window loads a shared image from (a placeholder drawing in the browser dev mock). */
export function visualUrl(id: string): string {
  if (import.meta.env.DEV && !inTauri) {
    const hue = [...id].reduce((h, c) => h + c.charCodeAt(0), 0) % 360;
    return "data:image/svg+xml," + encodeURIComponent(`<svg xmlns="http://www.w3.org/2000/svg" width="640" height="400"><rect width="640" height="400" fill="hsl(${hue},35%,35%)"/><path d="M0 300 L160 180 L300 260 L460 120 L640 280 V400 H0Z" fill="hsl(${hue},40%,22%)"/><circle cx="520" cy="90" r="40" fill="hsl(${hue},60%,75%)"/></svg>`);
  }
  return `council-visual://localhost/${id}`;
}

export interface ProjectChat {
  coordinator: Thread | null;
  reviewer: Thread | null;
  coordinator_running: boolean;
  reviewer_running: boolean;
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
  thread: Thread;
  items: Item[];
  running: boolean;
  dirty: boolean | null;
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
}

export type ThreadEvent =
  | { thread_id: string; kind: "item" | "item_updated"; item: Item }
  | { thread_id: string; kind: "status"; status: ThreadStatus; error?: string | null }
  | { thread_id: string; kind: "delta" | "activity"; text: string }
  | { thread_id: string; kind: "plan"; plan: { text: string; status: string }[] };

export const api = {
  appInfo: () => invoke<AppInfo>("app_info"),
  settingsGet: () => invoke<Settings>("settings_get"),
  settingsSet: (settings: Settings) => invoke<Settings>("settings_set", { settings }),
  accountsList: () => invoke<Account[]>("accounts_list"),
  accountAdd: (kind: BackendKind, name: string, folder: string) =>
    invoke<Account>("account_add", { account: { kind, name, folder } }),
  accountRename: (id: string, name: string) => invoke<Account>("account_rename", { id, name }),
  accountRemove: (id: string) => invoke<void>("account_remove", { id }),
  setupStatus: () => invoke<SetupReport>("setup_status"),
  setupTestPrompt: (id: string) => invoke<TestResult>("setup_test_prompt", { id }),
  chatsRecent: () => invoke<Chat[]>("chats_recent"),
  chatGet: (id: string) => invoke<ChatView>("chat_get", { id }),
  chatRename: (id: string, title: string) => invoke<void>("chat_rename", { id, title }),
  chatDelete: (id: string) => invoke<void>("chat_delete", { id }),
  askSend: (chatId: string | null, prompt: string, accountIds: string[]) =>
    invoke<{ chat_id: string }>("ask_send", { chatId, prompt, accountIds }),
  replyStop: (messageId: string) => invoke<void>("reply_stop", { messageId }),
  replyRetry: (messageId: string) => invoke<void>("reply_retry", { messageId }),
  groupStart: (chatId: string) => invoke<void>("group_start", { chatId }),
  groupPost: (chatId: string, text: string) => invoke<void>("group_post", { chatId, text }),
  groupRun: (chatId: string, rounds: number) => invoke<void>("group_run", { chatId, rounds }),
  groupStop: (chatId: string) => invoke<void>("group_stop", { chatId }),
  groupSummarize: (chatId: string, accountId: string) => invoke<void>("group_summarize", { chatId, accountId }),
  projectGroupStart: (projectId: string, accountIds: string[] = []) => invoke<string>("project_group_start", { projectId, accountIds }),
  projectGroupChats: (projectId: string) => invoke<Chat[]>("project_group_chats", { projectId }),
  projectGroupToCoordinator: (chatId: string) => invoke<void>("project_group_to_coordinator", { chatId }),
  visualsList: (projectId: string, threadId: string | null = null) => invoke<Visual[]>("visuals_list", { projectId, threadId }),
  visualDelete: (id: string) => invoke<void>("visual_delete", { id }),
  visualGet: (id: string) => invoke<Visual>("visual_get", { id }),
  /** Add an image, video or model from the user's disk (raw bytes, no base64). */
  visualUpload: async (projectId: string, file: File, kind: Visual["kind"], caption: string): Promise<Visual> => {
    if (import.meta.env.DEV && !inTauri) return invoke<Visual>("visual_upload", { projectId, name: file.name, kind, caption });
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
  artifactPreviewUrl: (id: string, n: number) => invoke<string>("artifact_preview_url", { id, n }),
  artifactExport: (id: string, n: number, path: string) => invoke<void>("artifact_export", { id, n, path }),
  artifactOpenExternal: (id: string, n: number) => invoke<void>("artifact_open_external", { id, n }),
  panePopout: (id: string) => invoke<void>("pane_popout", { id }),
  projectsList: () => invoke<Project[]>("projects_list"),
  projectGet: (id: string) => invoke<Project>("project_get", { id }),
  projectCreate: (project: ProjectInput) => invoke<Project>("project_create", { project }),
  projectUpdate: (id: string, project: ProjectInput) => invoke<Project>("project_update", { id, project }),
  projectDelete: (id: string) => invoke<void>("project_delete", { id }),
  mcpImportCandidates: () => invoke<McpServer[]>("mcp_import_candidates"),
  projectChat: (projectId: string) => invoke<ProjectChat>("project_chat", { projectId }),
  projectChatSend: (projectId: string, text: string) => invoke<void>("project_chat_send", { projectId, text }),
  decisionAnswer: (id: string, answer: string) => invoke<void>("decision_answer", { id, answer }),
  decisionsOpen: () => invoke<Decision[]>("decisions_open"),
  seatStop: (projectId: string, kind: "coordinator" | "reviewer") => invoke<void>("seat_stop", { projectId, kind }),
  seatInterrupt: (projectId: string, kind: "coordinator" | "reviewer") => invoke<void>("seat_interrupt", { projectId, kind }),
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
  openGithub: (url: string) => invoke<void>("open_github", { url }),
  repoCheck: (path: string) => invoke<string>("repo_check", { path }),
  filesList: (projectId: string) => invoke<FileInfo[]>("files_list", { projectId }),
  fileUpload: (projectId: string, name: string, base64: string) => invoke<FileInfo>("file_upload", { projectId, name, base64 }),
  fileRead: (projectId: string, name: string) => invoke<{ kind: string; content: string; truncated: boolean }>("file_read", { projectId, name }),
  fileDelete: (projectId: string, name: string) => invoke<void>("file_delete", { projectId, name }),
  fileOpenExternal: (projectId: string, name: string) => invoke<void>("file_open_external", { projectId, name }),
  threadCreate: (req: { project_id: string; title: string; task: string; account_id: string; profile: Profile; model: string | null; issue?: number | null; visual?: boolean; cloud?: boolean }) =>
    invoke<Thread>("thread_create", { req }),
  threadsList: (projectId: string) => invoke<Thread[]>("threads_list", { projectId }),
  threadGet: (id: string) => invoke<ThreadView>("thread_get", { id }),
  threadSend: (id: string, text: string) => invoke<void>("thread_send", { id, text }),
  threadAnswer: (id: string, itemId: string, allow: boolean, remember = false) => invoke<void>("thread_answer", { id, itemId, allow, remember }),
  threadInterrupt: (id: string) => invoke<void>("thread_interrupt", { id }),
  threadStop: (id: string) => invoke<void>("thread_stop", { id }),
  threadResume: (id: string, message: string | null) => invoke<void>("thread_resume", { id, message }),
  threadSwitch: (id: string, accountId: string, model: string | null) => invoke<void>("thread_switch", { id, accountId, model }),
  threadMarkDone: (id: string) => invoke<void>("thread_mark_done", { id }),
  threadRerunDenied: (id: string, itemId: string) => invoke<void>("thread_rerun_denied", { id, itemId }),
  threadRemove: (id: string, deleteWorktree: boolean, force: boolean) => invoke<void>("thread_remove", { id, deleteWorktree, force }),
  threadChanges: (id: string) => invoke<FileChange[]>("thread_changes", { id }),
  workersList: () => invoke<WorkerRow[]>("workers_list"),
  updateStatus: () => invoke<UpdateStatus>("update_status"),
  updateCheck: () => invoke<UpdateStatus>("update_check"),
  updateInstall: () => invoke<void>("update_install"),
  selftestMode: () => invoke<string | null>("selftest_mode"),
  selftestArtifact: (kind: "html" | "mermaid") => invoke<string>("selftest_artifact", { kind }),
  selftestReport: (report: { results: Record<string, string>; top_still_app: boolean; mermaid: string }) => invoke<void>("selftest_report", { report }),
};

export function backendLabel(k: BackendKind): string {
  return k === "claude" ? "Claude" : "ChatGPT";
}
