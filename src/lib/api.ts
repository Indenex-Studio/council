// Typed wrappers over the Rust commands. The front end talks to nothing else.
import { invoke as tauriInvoke } from "@tauri-apps/api/core";

// In `npm run dev` outside Tauri, use a mock so the UI can be worked on in a browser.
const inTauri = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
async function invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  if (import.meta.env.DEV && !inTauri) {
    const { mockInvoke } = await import("./devmock");
    return mockInvoke<T>(cmd, args);
  }
  return tauriInvoke<T>(cmd, args);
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
};

export function backendLabel(k: BackendKind): string {
  return k === "claude" ? "Claude" : "ChatGPT";
}
