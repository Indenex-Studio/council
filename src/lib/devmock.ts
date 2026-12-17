// Dev-only stand-in for the Rust side, so `npm run dev` renders in a normal browser for UI work.
// Never bundled in production: api.ts only imports it when import.meta.env.DEV is true and Tauri is absent.
import type { Account, Settings, SetupReport, TestResult } from "./api";

let settings: Settings = {
  claude_path: "", codex_path: "", max_workers: 3,
  command_allowlist: ["cargo build", "cargo test", "npm test", "git status", "git diff", "git add", "git commit"],
  theme: "system", github_enabled: false, notifications: true,
  claude_branch_pattern: "claude/{ticket}-{slug}", codex_branch_pattern: "codex/{ticket}-{slug}",
  claude_model: "", codex_model: "", user_name: "You",
};
let accounts: Account[] = [
  { id: "a1", kind: "claude", name: "Claude", folder: null },
  { id: "a2", kind: "claude", name: "Claude 2 (claude-new)", folder: "/home/user/.claude-new" },
  { id: "a3", kind: "codex", name: "ChatGPT", folder: null },
];
const wait = (ms: number) => new Promise((r) => setTimeout(r, ms));

export async function mockInvoke<T>(cmd: string, args: Record<string, unknown> = {}): Promise<T> {
  await wait(150);
  const r = ((): unknown => {
    switch (cmd) {
      case "app_info": return { version: "0.1.0-dev", data_dir: "~/.local/share/council", config_dir: "~/.config/council" };
      case "settings_get": return settings;
      case "settings_set": settings = args.settings as Settings; return settings;
      case "accounts_list": return accounts;
      case "account_add": {
        const a = args.account as { kind: Account["kind"]; name: string; folder: string };
        const acc = { id: crypto.randomUUID(), kind: a.kind, name: a.name, folder: a.folder || null };
        accounts = [...accounts, acc];
        return acc;
      }
      case "account_rename": accounts = accounts.map((a) => (a.id === args.id ? { ...a, name: String(args.name) } : a)); return accounts.find((a) => a.id === args.id);
      case "account_remove": accounts = accounts.filter((a) => a.id !== args.id); return null;
      case "setup_status": return {
        clis: [
          { kind: "claude", path: "/home/user/.local/bin/claude", version: "2.1.351 (Claude Code)", error: null, fix: null },
          { kind: "codex", path: "/home/user/.local/bin/codex", version: "codex-cli 0.178.0", error: null, fix: null },
        ],
        accounts: accounts.map((a, i) => ({
          id: a.id, signed_in: i !== 1, detail: a.kind === "claude" ? "claude.ai · max" : "Logged in using ChatGPT",
          email: a.kind === "claude" ? `person${i}@example.com` : null,
          expires_at: a.kind === "claude" ? new Date(Date.now() + 27 * 86_400_000).toISOString() : null,
          error: i === 1 ? "Not signed in (or the sign-in expired)" : null,
          fix: i === 1 ? "Run `CLAUDE_CONFIG_DIR=/home/user/.claude-new claude` in a terminal and sign in, then check again." : null,
        })),
      } satisfies SetupReport;
      case "setup_test_prompt": return { id: args.id, ok: true, reply: "ok", elapsed_ms: 3400, error: null, message: null, fix: null } as TestResult;
      default: throw new Error(`mock: unknown command ${cmd}`);
    }
  })();
  return r as T;
}
