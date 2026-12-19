// App-wide state (Svelte 5 runes). One instance, imported where needed.
import { chat } from "./chat.svelte";
import { Flash } from "./flash.svelte";
import { projects } from "./projects.svelte";
import { applyLook } from "./fonts";
import { api, type Account, type AccountStatus, type CliStatus, type Settings, type TestResult } from "./api.svelte";
import { applyThemeChoice } from "./themes";

export type View =
  | { kind: "ask" }
  | { kind: "settings" }
  | { kind: "setup" }
  | { kind: "artifacts" }
  | { kind: "index"; q?: string }
  | { kind: "project"; id: string; section: "chat" | "files" | "artifacts" | "settings" | "new_thread" | "board" | "group" | "visuals" | "knowledge" | "parking"; issue?: number; chat?: string }
  | { kind: "project_new" }
  | { kind: "thread"; id: string; projectId: string };

export type RightTab = "workers" | "artifact" | "file";

class AppState {
  view = $state<View>({ kind: "ask" });
  rightTab = $state<RightTab>("workers");
  rightOpen = $state(true);
  switcherOpen = $state(false);
  /** A message to scroll to once its conversation is open (from the Index). */
  focusItem = $state<string | null>(null);

  settings = $state<Settings | null>(null);
  accounts = $state<Account[]>([]);
  isolationError = $state<string | null | undefined>(undefined);
  clis = $state<CliStatus[]>([]);
  accountStatus = $state<Record<string, AccountStatus>>({});
  tests = $state<Record<string, TestResult | "running">>({});
  checking = $state(false);
  #err = new Flash();
  /** The last error; clears itself after a few seconds. */
  get error(): string | null {
    return this.#err.text;
  }
  set error(v: string | null) {
    this.#err.set(v);
  }

  async load() {
    try {
      const [settings, accounts] = await Promise.all([api.settingsGet(), api.accountsList()]);
      this.settings = settings;
      this.accounts = accounts;
      applyTheme(settings);
      applyLook(settings);
    } catch (e) {
      this.error = String(e);
    }
    void chat.init();
    void projects.init();
    // Status commands only (no model call), so it is fine to run on every start.
    void this.refreshStatus();
  }

  async refreshAccounts() {
    this.accounts = await api.accountsList();
  }

  async refreshStatus() {
    this.checking = true;
    try {
      const r = await api.setupStatus();
      this.isolationError = r.isolation_error;
      this.clis = r.clis;
      this.accountStatus = Object.fromEntries(r.accounts.map((a) => [a.id, a]));
    } catch (e) {
      this.error = String(e);
    } finally {
      this.checking = false;
    }
  }

  async runTest(id: string) {
    this.tests[id] = "running";
    try {
      this.tests[id] = await api.setupTestPrompt(id);
    } catch (e) {
      this.tests[id] = { id, ok: false, reply: "", elapsed_ms: 0, error: "other", message: String(e), fix: null };
    }
  }

  async saveSettings(s: Settings) {
    this.settings = await api.settingsSet(s);
    applyTheme(this.settings);
    applyLook(this.settings);
  }

  /** "limited" wins over "ok" when a test said so; "unknown" until checked. */
  accountHealth(id: string): "ok" | "signed_out" | "limited" | "unknown" {
    const t = this.tests[id];
    if (t && t !== "running" && t.error === "usage_limit") return "limited";
    if (chat.limits[id]?.limited) return "limited";
    const s = this.accountStatus[id];
    if (!s) return "unknown";
    return s.signed_in ? "ok" : "signed_out";
  }
}

export function applyTheme(s: Pick<Settings, "theme" | "theme_light" | "theme_dark">) {
  applyThemeChoice(s);
}

export const app = new AppState();
