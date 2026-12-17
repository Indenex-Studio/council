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
  selftestMode: () => invoke<string | null>("selftest_mode"),
  selftestArtifact: (kind: "html" | "mermaid") => invoke<string>("selftest_artifact", { kind }),
  selftestReport: (report: { results: Record<string, string>; top_still_app: boolean; mermaid: string }) => invoke<void>("selftest_report", { report }),
};

export function backendLabel(k: BackendKind): string {
  return k === "claude" ? "Claude" : "ChatGPT";
}
