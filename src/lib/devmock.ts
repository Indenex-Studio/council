// Dev-only stand-in for the Rust side, so `npm run dev` renders in a normal browser for UI work.
// Never bundled in production: api.ts only imports it when import.meta.env.DEV is true and Tauri is absent.
import type { Account, Artifact, Chat, IndexTopic, Item, KnowledgeEntry, Message, Parked, Project, ProjectInput, ProjectChat, Visual, Seat, Settings, SetupReport, TestResult, Thread } from "./api.svelte";

let arts: (Artifact & { contents: string[] })[] = [];
const mockProjects: Project[] = [{ id: "p1", name: "Hearthwood", short: "hw", instructions: "Godot 4 game. Keep PRs small.", coordinator_rules: "", repo_path: "/home/user/Hearthwood", base_branch: "main", github_repo: "Indenex-Studio/Hearthwood", coordinator_backend: "claude", coordinator_account_id: "a1", default_worker_accounts: ["a1"], worker_tools: { mcp_off: [], account_connectors: false, codex_browser: true, codex_computer_use: false, coordinator_approves: false, repo_settings: false, cloud_default: false, codex_cloud_env: "", knowledge_paths: [] }, coordinator_prompt: "", reviewer_account_id: "a3", both_reply: false, board: "Indenex-Studio/1", created_at: 0, updated_at: 0 }];
mockProjects.push({
  ...structuredClone(mockProjects[0]), id: "p2", name: "Council", short: "co", instructions: "Linux desktop app built with Tauri and Svelte.",
  repo_path: "/home/user/council", github_repo: "Indenex-Studio/council", board: null,
});
const baseThread = { kind: "worker" as const, visual: false, cloud: false, cloud_env: null, project_id: "p1", model: null, session_id: "s", base: "main", issue: null as number | null, pr_url: null, updated_at: Date.now(), created_by: "user", error: null, extra_allow: [] as string[] };
const mockThreads: Thread[] = [
  { ...baseThread, issue: 5500, id: "t1", number: 1, title: "Fix login bug", task: "Fix the login bug in src/login.rs", backend: "claude", account_id: "a1", profile: "edit_in_worktree", status: "waiting_for_you", worktree_path: "/w/1", branch: "claude/hw-t1-fix-login-bug", started_at: Date.now() - 340000, last_activity: "Waiting for you: Run the test suite", plan: [{ text: "Read login.rs", status: "completed" }, { text: "Fix the check", status: "in_progress" }, { text: "Run tests", status: "pending" }] },
  { ...baseThread, id: "t2", number: 2, title: "Write save-system docs", task: "Document the save system", backend: "codex", account_id: "a3", profile: "read_only", status: "working", worktree_path: "/w/2", branch: "codex/hw-t2-write-save-system-docs", started_at: Date.now() - 90000, last_activity: "rg -n SaveGame src/", plan: null },
];
const card = (n: number, title: string, status: string, labels: string[] = [], assignees: string[] = []) => ({ id: `PVTI_${n}`, kind: "issue" as const, number: n, title, state: "OPEN", url: `https://github.com/Indenex-Studio/Hearthwood/issues/${n}`, repo: "Indenex-Studio/Hearthwood", assignees, labels, status, updated_at: "2026-12-1" + (n % 9) });
const mockBoard = {
  owner: "Indenex-Studio", number: 1, title: "Team board", url: "https://github.com/orgs/Indenex-Studio/projects/1", project_id: "PVT_1", status_field_id: "F1",
  columns: [{ id: "o1", name: "Todo" }, { id: "o2", name: "In Progress" }, { id: "o3", name: "Done" }],
  cards: [card(5671, "Weapon grip and thumbs along the haft per race", "Todo", ["art"]), card(5605, "Dwarf man playable", "Todo", ["gameplay"], ["Indenex"]), card(5606, "Starter outfits and skin hidden under clothes", "In Progress", ["art", "clothing"]), card(5777, "Draft shared coordination rules", "In Progress", ["process"]), card(5500, "Fix login bug", "Done", ["bug"])],
  fetched_at: 0,
};
const mockDecisions = [{ id: "d1", images: [], signoff_for: null, project_id: "p1", thread_id: "c1", asked_by: "Coordinator", question: "Should the save system docs go in the wiki or in docs/?", options: ["Wiki", "docs/ folder"], recommended: 1, answer: null as string | null, ts: Date.now() }];
const item = (id: string, kind: string, label: string, text: string, extra: object = {}) => ({ id, thread_id: "t1", kind, label, text, data: null, status: null, ref: null, created_at: Date.now(), ...extra }) as Item;
const mockItems: Item[] = [
  item("i0", "system", "Council", "Started Claude on Claude on branch `claude/hw-t1-fix-login-bug`, profile: edit in worktree."),
  item("i1", "user", "You", "Fix the login bug in src/login.rs"),
  item("i2", "assistant", "Claude", "I'll read the login code first."),
  item("i3", "tool", "read", "Read src/login.rs", { status: "ok", data: { input: { file_path: "src/login.rs" }, output: "fn login() {\n    todo!()\n}" } }),
  item("i4", "tool", "edit", "Edit src/login.rs", { status: "ok", data: { input: { file_path: "src/login.rs" }, output: "ok" } }),
  item("i5", "tool", "command", "cargo test login", { status: "error", data: { input: { command: "cargo test login" }, output: "error[E0425]: cannot find function" } }),
  item("i6", "approval", "Bash", "Run the full test suite", { status: "open", data: { tool: "Bash", input: { command: "./run-all-tests.sh --slow" } } }),
];
function artView(a: Artifact & { contents: string[] }): Artifact {
  const { contents, ...rest } = a;
  return { ...rest, latest: contents.length };
}

// ---- fake event bus and chat engine --------------------------------------------------------------
const listeners = new Map<string, Set<(p: unknown) => void>>();
export function mockListen(name: string, cb: (p: unknown) => void): () => void {
  if (!listeners.has(name)) listeners.set(name, new Set());
  listeners.get(name)!.add(cb);
  return () => listeners.get(name)?.delete(cb);
}
function fire(name: string, payload: unknown) {
  for (const cb of listeners.get(name) ?? []) cb(structuredClone(payload));
}
let chats: Chat[] = [];
let seats: Seat[] = [];
let messages: Message[] = [];
const timers = new Map<string, { timer: number; startedAt: number }>();
const SAMPLE = [
  "Here's a short answer with some **Markdown**.\n\n",
  "```html\n<!doctype html><h1 style=\"color:#b8572f\">Hello</h1><button onclick=\"this.textContent='Clicked'\">Click</button>\n```\n\n",
  "```csv\nname,score\nAda,10\nBob,9\nCy,12\n```\n\n",
  "- First point\n- Second point\n\n",
  "```rust\nfn main() {\n    println!(\"hi\");\n}\n```\n\n",
  "That should cover it.",
];
function addMsg(m: Partial<Message> & { chat_id: string; speaker: Message["speaker"] }): Message {
  const msg: Message = { id: crypto.randomUUID(), seat_id: null, label: "", text: "", status: "done", elapsed_ms: null, error: null, exchange: 0, created_at: Date.now(), ...m };
  messages.push(msg);
  const chat = chats.find((c) => c.id === msg.chat_id);
  if (chat) chat.updated_at = msg.created_at;
  return msg;
}
function stream(msg: Message, done?: () => void) {
  const acct = accounts.find((a) => a.id === seats.find((s) => s.id === msg.seat_id)?.account_id);
  const startedAt = performance.now();
  function schedule(step: () => void, delay: number) {
    timers.set(msg.id, { timer: window.setTimeout(step, delay), startedAt });
  }
  if (!acct) {
    schedule(() => {
      timers.delete(msg.id);
      Object.assign(msg, { status: "failed", text: "", elapsed_ms: null, error: "This seat's account was removed in Settings" });
      fire("chat-event", { kind: "finished", chat_id: msg.chat_id, message_id: msg.id });
      done?.();
    }, 0);
    return;
  }
  if (acct.id === "a2") {
    // Simulate an account at its usage limit.
    schedule(() => {
      timers.delete(msg.id);
      Object.assign(msg, { status: "usage_limit", elapsed_ms: Math.floor(performance.now() - startedAt), error: "You've hit your weekly limit · resets Dec 18, 9pm" });
      fire("account-limit", { account_id: acct.id, limited: true, resets_at: null });
      fire("chat-event", { kind: "finished", chat_id: msg.chat_id, message_id: msg.id });
      done?.();
    }, 900);
    return;
  }
  let i = 0;
  const step = () => {
    if (i < SAMPLE.length) {
      msg.text += SAMPLE[i];
      fire("chat-event", { kind: "delta", chat_id: msg.chat_id, message_id: msg.id, text: SAMPLE[i] });
      i++;
      schedule(step, 500 + Math.random() * 500);
    } else {
      Object.assign(msg, { status: "done", elapsed_ms: Math.floor(performance.now() - startedAt) });
      timers.delete(msg.id);
      fire("chat-event", { kind: "finished", chat_id: msg.chat_id, message_id: msg.id });
      done?.();
    }
  };
  schedule(step, 400);
}

// Track the current round reply separately from summaries in the same chat.
const engines = new Map<string, string>();

function clearReplyTimer(id: string) {
  clearTimeout(timers.get(id)?.timer);
  timers.delete(id);
}

function stopReply(m: Message) {
  const attempt = timers.get(m.id);
  if (!attempt) throw new Error("That reply isn't running");
  clearReplyTimer(m.id);
  Object.assign(m, { status: "stopped", elapsed_ms: Math.floor(performance.now() - attempt.startedAt) });
  fire("chat-event", { kind: "finished", chat_id: m.chat_id, message_id: m.id });
  if (engines.get(m.chat_id) === m.id) {
    engines.delete(m.chat_id);
    fire("group-state", { chat_id: m.chat_id, running: false, round: 0, rounds: 0, speaker: null, error: null, trimmed: 0 });
  }
}

function runGroup(chat: Chat, rounds: number, only: unknown) {
  if (chat.kind !== "group") throw new Error("Not a group chat");
  const chatId = chat.id;
  const participants = seats.filter((s) =>
    s.chat_id === chatId && s.role === "group" && (only == null || s.id === only));
  if (!participants.length) throw new Error("Seat not found in this chat");
  if (engines.has(chatId)) throw new Error("A round is already running");
  rounds = Math.min(5, Math.max(1, rounds));
  const order = Array.from({ length: rounds }, (_, r) => participants.map((s) => ({ r: r + 1, s }))).flat();
  const next = () => {
    const item = order.shift();
    if (!item) {
      engines.delete(chatId);
      fire("group-state", { chat_id: chatId, running: false, round: 0, rounds, speaker: null, error: null, trimmed: 0 });
      return;
    }
    const m = addMsg({ chat_id: chatId, seat_id: item.s.id, speaker: "seat", label: item.s.label, status: "running", exchange: item.r });
    engines.set(chatId, m.id);
    fire("group-state", { chat_id: chatId, running: true, round: item.r, rounds, speaker: item.s.label, error: null, trimmed: 0 });
    fire("chat-event", { kind: "changed", chat_id: chatId });
    stream(m, () => {
      if (m.status !== "done") {
        engines.delete(chatId);
        fire("group-state", { chat_id: chatId, running: false, round: item.r, rounds, speaker: null, error: `${item.s.label} couldn't reply. ${m.error ?? m.status}`, trimmed: 0 });
        return;
      }
      next();
    });
  };
  next();
}

let settings: Settings = {
  claude_path: "", codex_path: "", max_workers: 3,
  command_allowlist: ["cargo build", "cargo test", "npm test", "git status", "git diff", "git add", "git commit"],
  theme: "system", theme_light: "paper", theme_dark: "navy", github_enabled: false, notifications: true,
  claude_branch_pattern: "claude/{ticket}-{slug}", codex_branch_pattern: "codex/{ticket}-{slug}",
  claude_model: "", codex_model: "", user_name: "You", mcp_servers: [], gh_path: "", github_confirm_writes: true, auto_update: true, allowed_sites: ["docs.godotengine.org"], remote_enabled: false, remote_port: 47613, remote_public_host: "", coordinator_rules: "", worker_rules: "", reviewer_rules: "", visual_rules: "", heartbeat_minutes: 5, stall_minutes: 20, resume_after_restart: false, parking_auto: true, index_auto: true, font: "inter", text_size: 15, ui_zoom: 100, chunked_replies: true, coordinator_delegates: true, web_research: true, auto_approve: "reads", devices: [{ name: "laptop", host: "laptop", council: "", repos: { p1: "~/Hearthwood" } }], default_device: "", visual_device: "", runner_units: ["actions.runner.*", "hearthwood-d*"],
};
let accounts: Account[] = [
  { id: "a1", kind: "claude", name: "Claude", folder: null },
  { id: "a2", kind: "claude", name: "Claude 2 (claude-new)", folder: "/home/user/.claude-new" },
  { id: "a3", kind: "codex", name: "ChatGPT", folder: null },
];
let knN = 0;
function knE(kind: string, title: string, body: string, extra: Partial<KnowledgeEntry> = {}): KnowledgeEntry {
  return { id: `k${++knN}`, project_id: "p1", kind: kind as KnowledgeEntry["kind"], title, body, tags: [], source_kind: null, source_id: null, source_url: null, by_label: "Coordinator", pinned: false, created_at: Date.now() - knN * 3_600_000, updated_at: Date.now() - knN * 3_600_000, ...extra };
}
const kn: KnowledgeEntry[] = [
  knE("decision", "Loot rarity is rolled per drop", "**Question:** roll rarity per drop or per chest?\n\n**Answer:** per drop, weighted by zone level.", { tags: ["loot", "economy"], pinned: true }),
  knE("design", "Boss-only legendaries", "Legendary items only drop from bosses, so world drops never feel like a jackpot.", { tags: ["loot"] }),
  knE("work", "Thread 4: Inventory grid", "Added a 6×8 grid with drag and drop, stacking and split. Tests: 14 new, all pass.", { source_kind: "thread", source_id: "t2" }),
  knE("review", "Review of thread 4", "Changes asked: stacking ignores max stack size for potions.", { source_kind: "thread", source_id: "t2" }),
  knE("note", "Netcode budget", "Target 20 Hz server tick; interpolate at 100 ms.", { by_label: "You" }),
  knE("doc", "Combat › Damage formula", "## Damage formula\n\n`dmg = atk * (100 / (100 + def))`", { source_kind: "file", source_id: "docs/combat.md" }),
  knE("doc", "Combat › Crits", "## Crits\n\nCrit chance caps at 50%.", { source_kind: "file", source_id: "docs/combat.md" }),
  knE("doc", "Hearthwood", "# Hearthwood\n\nA cozy MMORPG.", { source_kind: "file", source_id: "README.md" }),
];

const parkedMock: Parked[] = [
  { id: "pk1", project_id: "p1", title: "Day/night cycle for the hub town", detail: "Came up while fixing lantern lighting; would change the mood a lot.", status: "parked", source_kind: "thread", source_id: "t1", source_item: null, by_label: "Caught automatically", created_at: Date.now() - 3_600_000, updated_at: Date.now() - 3_600_000 },
  { id: "pk2", project_id: "p1", title: "Guild bank tabs", detail: "You mentioned wanting per-rank permissions later.", status: "next", source_kind: "thread", source_id: "c1", source_item: null, by_label: "Coordinator", created_at: Date.now() - 7_200_000, updated_at: Date.now() - 7_200_000 },
  { id: "pk3", project_id: "p1", title: "Check netcode budget on 100 players", detail: "", status: "doing", source_kind: null, source_id: null, source_item: null, by_label: "You", created_at: Date.now() - 9_000_000, updated_at: Date.now() - 9_000_000 },
];
const indexMock: IndexTopic[] = [
  { id: "ix1", project_id: "p1", source_kind: "thread", source_id: "t1", item_id: null, title: "How loot rarity should roll per zone level", category: "Gameplay", tags: ["loot", "economy"], created_at: Date.now() - 600_000, updated_at: 0, source_label: "Project chat", project_name: "Hearthwood", open_as: "project_chat" },
  { id: "ix2", project_id: "p1", source_kind: "thread", source_id: "t2", item_id: null, title: "Water shader foam at shorelines looks banded", category: "Art", tags: ["shaders"], created_at: Date.now() - 3_600_000, updated_at: 0, source_label: "Thread 2: Write save-system docs", project_name: "Hearthwood", open_as: "thread" },
  { id: "ix3", project_id: null, source_kind: "chat", source_id: "c1", item_id: null, title: "Can Council transcribe meetings from another computer?", category: "Council", tags: ["voice"], created_at: Date.now() - 90_000_000, updated_at: 0, source_label: "Meeting ideas", project_name: null, open_as: "ask" },
  { id: "ix4", project_id: "p1", source_kind: "chat", source_id: "c2", item_id: null, title: "Boss-only legendary drops: good or frustrating?", category: "Gameplay", tags: ["loot"], created_at: Date.now() - 200_000_000, updated_at: 0, source_label: "Hearthwood: loot debate", project_name: "Hearthwood", open_as: "group" },
];
// Seed the actual conversations referenced by the index and parking lot.
for (const topic of indexMock.filter((t) => t.source_kind === "chat")) {
  const { source_id: id, project_id, created_at } = topic;
  const kind = project_id ? "group" : "ask";
  chats.push({ id, project_id, kind, title: topic.source_label, created_at, updated_at: created_at });
  addMsg({ chat_id: id, speaker: "user", label: "You", text: topic.title, created_at });
  for (const account of accounts.filter((a) => a.id === "a1" || a.id === "a3")) {
    seats.push({ id: crypto.randomUUID(), chat_id: id, account_id: account.id, backend: account.kind,
      label: account.name, session_id: null, role: kind });
  }
}

const visuals: Visual[] = [
  { id: "8a1c0000-0000-4000-8000-000000000001", project_id: "p1", thread_id: "t2", kind: "concept", caption: "Bridge concept: weathered stone, moss in the joints, one broken railing.", file: "a.png", mime: "image/png", by_label: "Thread 2: Write save-system docs", by_backend: "codex", status: "approved", feedback: null, created_at: Date.now() - 3600_000 },
  { id: "8a1c0000-0000-4000-8000-000000000002", project_id: "p1", thread_id: "t2", kind: "progress", caption: "Blockout in Godot from the camera's usual height.", file: "b.png", mime: "image/png", by_label: "Thread 2: Write save-system docs", by_backend: "codex", status: "new", feedback: null, created_at: Date.now() - 600_000 },
  { id: "8a1c0000-0000-4000-8000-000000000003", project_id: "p1", thread_id: null, kind: "final", caption: "Final pass with textures.", file: "c.png", mime: "image/png", by_label: "Coordinator", by_backend: "claude", status: "changes", feedback: "More cracks on the arches", created_at: Date.now() - 60_000 },
];

function projectChat(projectId: string): ProjectChat {
  const decisions = mockDecisions.filter((d) => d.project_id === projectId);
  // Only Hearthwood has a seeded conversation.
  if (projectId !== "p1") {
    return { coordinator: null, reviewer: null, coordinator_running: false, reviewer_running: false, items: [], decisions };
  }
  return {
    coordinator: { ...mockThreads[0], id: "c1", kind: "coordinator", title: "Coordinator", status: "idle", number: 0 },
    reviewer: { ...mockThreads[1], id: "r1", kind: "reviewer", title: "Reviewer", status: "idle", number: 0 },
    coordinator_running: true, reviewer_running: false,
    items: [
      { ...item("c0", "user", "You", "Fix the login bug and document the save system."), thread_id: "c1" },
      { ...item("c2", "tool", "mcp", "council.spawn_worker", { status: "ok" }), thread_id: "c1" },
      { ...item("c3", "assistant", "Claude", "Started two workers: **Fix login bug** (Claude) and **Write save-system docs** (Codex). I'll report back when they finish."), thread_id: "c1" },
      { ...item("c4", "note", "Council", "[Council] Thread 1 \"Fix login bug\" is waiting for the user: Run the full test suite"), thread_id: "c1" },
      { ...item("c5", "assistant", "ChatGPT", "Agree with the split. The docs worker should also cover the autosave timer."), thread_id: "r1" },
    ],
    decisions,
  };
}

function projectById(id: unknown): Project {
  const project = mockProjects.find((p) => p.id === id);
  if (!project) throw new Error("Project not found");
  return project;
}

function counts(values: string[]): [string, number][] {
  const totals = new Map<string, number>();
  for (const value of values) totals.set(value, (totals.get(value) ?? 0) + 1);
  return [...totals];
}

const files = [{ project_id: "p1", name: "design.md", size: 2048, modified: Date.now(), kind: "markdown", content: "# Design\n\nThe plan." }];

// Keep project notes and saved content with their owners when a conversation
// leaves. Only the index follows the conversation to its new project.
function detachChatSources(id: string, destination?: string | null) {
  for (const row of [...parkedMock, ...kn]) {
    if (row.source_kind !== "chat" || row.source_id !== id || row.project_id === destination) continue;
    row.source_kind = row.source_id = null;
    if ("source_item" in row) row.source_item = null;
  }
  for (const art of arts) {
    if (art.chat_id === id && art.project_id !== destination) art.chat_id = art.source_id = null;
  }
}

const wait = (ms: number) => new Promise((r) => setTimeout(r, ms));

export async function mockInvoke<T>(cmd: string, args: Record<string, unknown> = {}): Promise<T> {
  // Mirror the IPC boundary so edits to form data cannot mutate stored mock records.
  args = JSON.parse(JSON.stringify(args));
  await wait(150);
  const scope = args.projectId == null ? null : projectById(args.projectId);
  function project(): Project {
    if (!scope) throw new Error("Project not found");
    return scope;
  }
  function scoped<R extends { project_id: string | null }>(rows: R[]): R[] {
    const id = project().id;
    return rows.filter((row) => row.project_id === id);
  }
  // ID-only commands use globally unique IDs. A supplied project must also match.
  function byId<R extends { id: string; project_id?: string | null }>(rows: R[], id = args.id): R {
    const row = rows.find((x) => x.id === id);
    if (!row || (scope && "project_id" in row && row.project_id !== scope.id)) throw new Error("Record not found");
    return row;
  }
  function remove<R extends { id: string; project_id?: string | null }>(rows: R[]) {
    rows.splice(rows.indexOf(byId(rows)), 1);
    return null;
  }
  function checkSource(kind: unknown, id: unknown, owner: string, itemId: unknown = null) {
    if (kind === "chat") {
      const chat = chats.find((c) => c.id === id);
      if (!chat || (chat.project_id != null && chat.project_id !== owner)) throw new Error("Source not found");
      if (itemId != null && !messages.some((m) => m.chat_id === chat.id && m.id === itemId)) {
        throw new Error("Message not found in source chat");
      }
    } else if (kind === "thread") {
      const view = projectChat(owner);
      const thread = [...mockThreads, view.coordinator, view.reviewer].find((t) => t && t.id === id);
      if (thread?.project_id !== owner) throw new Error("Source not found");
      if (itemId != null && ![...mockItems, ...view.items].some((i) => i.thread_id === id && i.id === itemId)) {
        throw new Error("Item not found in source thread");
      }
    } else if (itemId != null) {
      throw new Error("Missing source for item");
    }
  }
  if (cmd === "group_post" || cmd === "group_stop" || cmd === "group_summarize" || cmd === "project_group_to_coordinator") {
    if (byId(chats, args.chatId).kind !== "group") throw new Error("Not a group chat");
  }
  const r = ((): unknown => {
    switch (cmd) {
      case "update_status": case "update_check": return { current: "0.1.0-dev", supported: true, auto: true, available: null, ready: "0.2.0", checked_at: Date.now(), error: null, installing: false };
      case "update_install": return null;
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
      case "chats_recent": return chats.filter((c) => c.project_id === null)
        .sort((a, b) => b.updated_at - a.updated_at).slice(0, 30);
      case "chat_get": {
        const chat = byId(chats);
        return { chat, seats: seats.filter((s) => s.chat_id === chat.id), messages: messages.filter((m) => m.chat_id === chat.id).map((m) => ({ ...m })), running_group: engines.has(chat.id) };
      }
      case "voice_status": return { ready: true, downloading: false, progress: 0, error: null, model_bytes: 3_095_033_483, loaded: false };
      case "voice_arm": case "voice_download": return null;
      case "voice_transcribe": return "This is dictated text from the mock.";
      case "parked_list": return scoped(parkedMock);
      case "parked_add": {
        const owner = project();
        if (args.sourceKind !== "chat" && args.sourceKind !== "thread" && (args.sourceKind != null || args.sourceId != null)) {
          throw new Error("Invalid parking source");
        }
        if (args.sourceKind === "chat" && !chats.some((c) => c.id === args.sourceId && c.kind === "group" && c.project_id === owner.id)) {
          throw new Error("Source chat changed projects");
        }
        checkSource(args.sourceKind, args.sourceId, owner.id, args.sourceItem);
        const card = {
          id: crypto.randomUUID(), project_id: owner.id, title: String(args.title), detail: String(args.detail), status: "parked",
          source_kind: args.sourceKind ?? null, source_id: args.sourceId ?? null, source_item: args.sourceItem ?? null,
          by_label: "You", created_at: Date.now(), updated_at: Date.now(),
        } as Parked;
        parkedMock.unshift(card);
        return card;
      }
      case "parked_update": { const p = byId(parkedMock); Object.assign(p, { title: args.title, detail: args.detail, status: args.status, updated_at: Date.now() }); return { ...p }; }
      case "parked_delete": return remove(parkedMock);
      case "parked_scan": return scoped(parkedMock).length ? 1 : 0;
      case "index_list": {
        const f = args.filter as { project_id?: string | null; q: string; category?: string | null; tag?: string | null };
        const owner = f.project_id == null ? scope : projectById(f.project_id);
        if (scope && owner !== scope) throw new Error("Project mismatch");
        const topics = owner ? indexMock.filter((t) => t.project_id === owner.id) : indexMock;
        const items = topics.filter((t) => (!f.category || t.category === f.category) && (!f.tag || t.tags.includes(f.tag)) && (t.title + " " + t.category + " " + t.tags.join(" ")).toLowerCase().includes((f.q || "").toLowerCase()));
        return { items, categories: counts(topics.map((t) => t.category)), tags: counts(topics.flatMap((t) => t.tags)), unindexed: topics.length ? 12 : 0 };
      }
      case "index_update": return Object.assign(byId(indexMock), { title: args.title, category: args.category, tags: args.tags });
      case "index_delete": return remove(indexMock);
      case "index_backfill": return 3;
      case "devices_set": case "devices_default": case "device_clone": { if (cmd === "devices_default") settings = { ...settings, default_device: String(args.device) }; if (cmd === "devices_set") settings = { ...settings, devices: args.devices as Settings["devices"], default_device: String(args.defaultDevice) }; return null; }
      case "device_check": return { ok: true, version: "0.1.26", host: "laptop", home: "/home/ky", programs: { claude: "/home/ky/.local/bin/claude", codex: "/home/ky/.local/bin/codex", git: "/usr/bin/git", gh: null } };
      case "runners_overview": return [
        { device: "", label: "This computer (desktop)", error: null, runners: [1, 2, 3, 4, 5, 6, 7, 8].map((n) => ({ unit: `hearthwood-d${n}.service`, state: "active", user: true })).concat([{ unit: "actions.runner.Indenex-Studio.gpu-2.service", state: "inactive", user: false }]) },
        { device: "laptop", label: "laptop", error: null, runners: [1, 2].map((n) => ({ unit: `hearthwood-l${n}.service`, state: "inactive", user: true })) },
      ];
      case "runners_set": return [];
      case "runners_move": return "started 2 on laptop; stopped 8 on this computer";
      case "runners_rule": return { rule: "// rule", path: "/etc/polkit-1/rules.d/50-council-runners.rules" };
      case "runners_patterns": return null;
      case "backup_status": return { state: { last_at: Date.now() - 3_600_000, last_commit: "4f9dbe88bde642fa", last_error: null, skipped: ["data/projects/p1/visuals/big.mp4 (240 MB)"], files: 312, bytes: 48_000_000, restored_from: null }, running: false, repo: "example-user/council-backup", hours: 24, media: true, sync: true, device: "desktop", device_name: "" };
      case "backup_configure": case "backup_restore": return null;
      case "backup_now": return { last_at: Date.now(), last_commit: "aa11bb22cc33", last_error: null, skipped: [], files: 312, bytes: 48_000_000, restored_from: null };
      case "backup_list": return [{ commit: "aa11bb22cc33dd44", at: Date.now() - 3_600_000, message: "Backup" }, { commit: "bb22cc33dd44ee55", at: Date.now() - 90_000_000, message: "Backup" }];
      case "backup_create_repo": return "example-user/" + args.name;
      case "knowledge_overview": {
        const entries = scoped(kn);
        return {
          counts: counts(entries.map((e) => e.kind)),
          recent: entries.filter((e) => e.kind !== "doc"),
          docs: counts(entries.flatMap((e) => e.kind === "doc" && e.source_id ? [e.source_id] : [])),
        };
      }
      case "knowledge_list": return scoped(kn).filter((e) => (!args.file || e.source_id === args.file) && (!args.kind || e.kind === args.kind));
      case "knowledge_get": return byId(kn);
      case "knowledge_search": return scoped(kn).filter((e) => (e.title + e.body).toLowerCase().includes(String(args.query).toLowerCase())).map((e) => ({ source: "entry", id: e.id, kind: e.kind, title: e.title, snippet: e.body.slice(0, 80).replace(String(args.query), `⟦${args.query}⟧`), parent_id: null, at: e.updated_at }));
      case "knowledge_save": {
        const n = args.entry as KnowledgeEntry;
        const owner = projectById(n.project_id);
        if (scope && owner !== scope) throw new Error("Project mismatch");
        if (n.source_id != null) checkSource(n.source_kind, n.source_id, owner.id);
        const entry = knE(n.kind, n.title || n.body.split("\n")[0].slice(0, 80), n.body, {
          project_id: owner.id, tags: n.tags ?? [], source_kind: n.source_kind ?? null, source_id: n.source_id ?? null,
          created_at: Date.now(), updated_at: Date.now(), by_label: "You",
        });
        kn.unshift(entry);
        return entry;
      }
      case "knowledge_update": { const e = byId(kn); Object.assign(e, { title: args.title, body: args.body, tags: args.tags, pinned: args.pinned, updated_at: Date.now() }); return { ...e }; }
      case "knowledge_delete": return remove(kn);
      case "knowledge_ask": {
        const entries = scoped(kn).slice(0, 2);
        const sources = entries.map(({ id, kind, title }, i) => ({ n: i + 1, id, kind, title }));
        const answer = entries.map((e, i) => e.body + " [" + (i + 1) + "]").join("\n\n");
        return { answer: answer || "No project knowledge yet.", sources, account: "Claude" };
      }
      case "visuals_list": return scoped(visuals).filter((v) => args.threadId == null || v.thread_id === args.threadId);
      case "visual_delete": return remove(visuals);
      case "visual_get": return byId(visuals);
      case "visual_upload": {
        const visual: Visual = {
          id: crypto.randomUUID(), project_id: project().id, thread_id: null, kind: args.kind as Visual["kind"],
          caption: String(args.caption), file: String(args.name), mime: "image/png", by_label: "You", by_backend: "user",
          status: "new", feedback: null, created_at: Date.now(),
        };
        visuals.unshift(visual);
        return visual;
      }
      case "project_group_chats": return scoped(chats).filter((c) => c.kind === "group")
        .sort((a, b) => b.updated_at - a.updated_at);
      case "project_group_start": {
        const owner = project();
        const history = projectChat(owner.id).items.filter((m) => m.kind === "user" || m.kind === "assistant");
        const requested = args.accountIds as string[] | undefined;
        const ids = requested?.length ? requested : [owner.coordinator_account_id, owner.reviewer_account_id];
        const participants = [...new Set(ids)].flatMap((id) => id == null ? [] : [byId(accounts, id)]);
        if (participants.length < 2) throw new Error("A group chat needs at least two seats");
        const id = crypto.randomUUID();
        const title = owner.name + ": " + (history.find((m) => m.kind === "user")?.text ?? "Group chat");
        chats.push({ id, project_id: owner.id, kind: "group", title, created_at: Date.now(), updated_at: Date.now() });
        for (const a of participants) {
          seats.push({ id: crypto.randomUUID(), chat_id: id, account_id: a.id, backend: a.kind, label: a.name, session_id: null, role: "group" });
        }
        for (const m of history) addMsg({ chat_id: id, speaker: m.kind === "user" ? "user" : "seat", label: m.label, text: m.text });
        addMsg({ chat_id: id, speaker: "system", text: "Group chat opened from " + owner.name + "." });
        return id;
      }
      case "project_group_to_coordinator": return null;
      case "chat_set_project": {
        const chat = chats.find((c) => c.id === args.chatId);
        if (!chat) throw new Error("Chat not found");
        if (chat.kind !== "group") throw new Error("Only group chats can belong to a project");
        const destination = scope?.id ?? null;
        if (chat.project_id !== destination) detachChatSources(chat.id, destination);
        chat.project_id = destination;
        for (const topic of indexMock.filter((t) => t.source_kind === "chat" && t.source_id === chat.id)) {
          topic.project_id = chat.project_id;
          topic.project_name = scope?.name ?? null;
          topic.open_as = scope ? "group" : "ask";
        }
        return null;
      }
      case "chat_delete": {
        const chat = byId(chats);
        detachChatSources(chat.id);
        engines.delete(chat.id);
        for (const m of messages) if (m.chat_id === chat.id) clearReplyTimer(m.id);
        messages = messages.filter((m) => m.chat_id !== chat.id);
        seats = seats.filter((s) => s.chat_id !== chat.id);
        for (const topic of indexMock.filter((t) => t.source_kind === "chat" && t.source_id === chat.id)) {
          topic.open_as = "none";
          topic.source_label = "Deleted chat";
        }
        return remove(chats);
      }
      case "chat_rename": {
        const chat = byId(chats);
        chat.title = String(args.title);
        for (const topic of indexMock.filter((t) => t.source_kind === "chat" && t.source_id === chat.id)) {
          topic.source_label = chat.title;
        }
        return null;
      }
      case "account_limits": return [];
      case "artifacts_list": return (scope ? scoped(arts) : arts.filter((a) => a.project_id === null)).map(artView).sort((a, b) => b.updated_at - a.updated_at);
      case "artifact_create": {
        const r = args.req as { title: string; kind: Artifact["kind"]; lang: string | null; content: string; message_id: string | null; expected_source?: { project_id: string | null } };
        const m = r.message_id ? byId(messages, r.message_id) : null;
        const owner = m ? byId(chats, m.chat_id).project_id : null;
        if (m && r.expected_source && r.expected_source.project_id !== owner) throw new Error("The source chat changed projects");
        const seat = seats.find((s) => s.id === m?.seat_id);
        const a = { id: crypto.randomUUID(), project_id: owner, title: r.title, kind: r.kind, lang: r.lang, source_kind: m ? "message" : "user", source_id: r.message_id, chat_id: m?.chat_id ?? null, author_backend: seat?.backend ?? "user", author_label: m?.label ?? "You", created_at: Date.now(), updated_at: Date.now(), latest: 1, contents: [r.content] } as Artifact & { contents: string[] };
        arts.push(a);
        return artView(a);
      }
      case "artifact_get": {
        const a = byId(arts);
        return { artifact: artView(a), versions: a.contents.map((_, i) => ({ n: i + 1, note: i ? "Edited by hand" : "Created", author: "You", created_at: Date.now() })) };
      }
      case "artifact_read": return byId(arts).contents[Number(args.n) - 1];
      case "artifact_save": { const a = byId(arts); a.contents.push(String(args.content)); a.updated_at = Date.now(); return a.contents.length; }
      case "artifact_diff": { const a = byId(arts); const x = a.contents[Number(args.a) - 1].split("\n"), y = a.contents[Number(args.b) - 1].split("\n"); return [`--- v${args.a}`, `+++ v${args.b}`, "@@ mock @@", ...x.filter((l) => !y.includes(l)).map((l) => "-" + l), ...y.filter((l) => !x.includes(l)).map((l) => "+" + l)].join("\n"); }
      case "artifact_preview_url": { const a = byId(arts); const c = a.contents[Number(args.n) - 1]; return a.kind === "svg" ? "data:image/svg+xml;charset=utf-8," + encodeURIComponent(c) : "data:text/html;charset=utf-8," + encodeURIComponent(a.kind === "mermaid" ? "<pre>" + c + "</pre><p>(Mermaid renders in the real app)</p>" : c); }
      case "artifact_export": case "artifact_open_external": case "artifact_rename": case "pane_popout": return null;
      case "selftest_mode": return null;
      case "projects_list": return mockProjects;
      case "project_get": {
        if (scope && scope.id !== args.id) throw new Error("Project not found");
        return projectById(args.id);
      }
      case "project_create": {
        const input = args.project as ProjectInput;
        const created = {
          ...input, id: crypto.randomUUID(), coordinator_backend: input.coordinator_backend ?? "claude",
          created_at: Date.now(), updated_at: Date.now(),
        };
        mockProjects.push(created);
        return created;
      }
      case "project_update": {
        const index = mockProjects.findIndex((project) => project.id === args.id);
        if (index < 0 || (scope && scope.id !== args.id)) throw new Error("Project not found");
        const previous = mockProjects[index];
        const input = args.project as ProjectInput;
        const updated = {
          ...previous, ...input, id: previous.id, created_at: previous.created_at,
          coordinator_backend: input.coordinator_backend ?? "claude", updated_at: Date.now(),
        };
        mockProjects[index] = updated;
        return updated;
      }
      case "mcp_import_candidates": return [{ name: "blender", command: "/home/user/Apps/blender/uv", args: ["run", "blender-mcp"], env: {}, url: null, enabled: true }, { name: "cascadeur", command: null, args: [], env: {}, url: "http://127.0.0.1:8765/mcp", enabled: true }];
      case "decisions_open": return (scope ? scoped(mockDecisions) : mockDecisions).filter((d) => !d.answer);
      case "decision_answer": { const d = byId(mockDecisions); d.answer = String(args.answer); fire("decision", { decision: d }); return null; }
      case "threads_list": return scoped(mockThreads);
      case "project_chat": return projectChat(project().id);
      case "chat_image_add": return crypto.randomUUID();
      case "project_chat_send": case "seat_stop": case "seat_interrupt": project(); return null;
      case "board_get": case "board_set_status": {
        if (project().id !== "p1" || !project().board) throw new Error("Board not found");
        if (cmd === "board_set_status") { const c = byId(mockBoard.cards, args.itemId); c.status = String(args.column); }
        return { ...mockBoard, fetched_at: Date.now() - 60000 };
      }
      case "github_issue_update": case "from_issue": case "github_issue": {
        const c = mockBoard.cards.find((x) => project().id === "p1" && x.number === args.number);
        if (!c) throw new Error("Issue not found");
        if (cmd !== "github_issue") return null;
        return { number: c.number, title: c.title, state: "OPEN", url: c.url, labels: c.labels, assignees: c.assignees, body: "Make the grip follow the haft for every race.\n\n- [ ] Dwarf\n- [ ] Elf", comments: [{ author: "Indenex", body: "Starting with dwarves.", created_at: new Date().toISOString() }], updated_at: null }; }
      case "github_issues": return (project().id === "p1" ? mockBoard.cards : []).map((c) => ({ number: c.number, title: c.title, state: "OPEN", url: c.url, labels: c.labels, assignees: c.assignees, body: null, comments: [], updated_at: null }));
      case "open_github": return null;
      case "thread_release":
      case "thread_pr_state": byId(mockThreads); return null;
      case "repo_check": return String(args.path) + " · on main";
      case "workers_list": return (scope ? scoped(mockThreads) : mockThreads).map((t) => ({ thread: t, project_name: projectById(t.project_id).name, account_name: accounts.find((a) => a.id === t.account_id)?.name ?? "", running: ["working", "waiting_for_you"].includes(t.status) }));
      case "thread_get": { const t = byId(mockThreads); return { thread: t, items: mockItems.filter((i) => i.thread_id === t.id), running: true, dirty: true, delivery: { uncommitted: true, unpushed: 2, pushed: false, commits: 2 } }; }
      case "thread_changes": byId(mockThreads); return [{ path: "src/login.rs", status: "modified", added: 3, removed: 1, patch: "@@ -1,3 +1,5 @@\n fn login() {\n-    todo!()\n+    check_password()?;\n+    start_session()\n }" }, { path: "notes.md", status: "untracked", added: 1, removed: 0, patch: "new file notes.md\n+hi" }];
      case "thread_answer": {
        const thread = byId(mockThreads);
        const item = byId(mockItems, args.itemId);
        if (item.thread_id !== thread.id || item.kind !== "approval" || item.status !== "open") {
          throw new Error("That request isn't open any more");
        }
        item.status = args.allow ? (args.remember ? "approved_for_thread" : "approved") : "denied";
        fire("thread-event", { thread_id: thread.id, kind: "item_updated", item });
        if (!mockItems.some((i) => i.thread_id === thread.id && i.kind === "approval" && i.status === "open")) {
          thread.status = "working";
          thread.error = null;
          thread.updated_at = Date.now();
          thread.last_activity = "Working";
          fire("thread-event", { thread_id: thread.id, kind: "status", status: thread.status, error: null });
        }
        return null;
      }
      case "files_list": return scoped(files).map(({ name, size, modified, kind }) => ({ name, size, modified, kind }));
      case "file_upload": {
        const name = String(args.name);
        const bytes = Uint8Array.from(atob(String(args.base64)), (c) => c.charCodeAt(0));
        const file = { project_id: project().id, name, size: bytes.length, modified: Date.now(), kind: name.endsWith(".md") ? "markdown" : "text", content: new TextDecoder().decode(bytes) };
        const existing = scoped(files).find((f) => f.name === name);
        if (existing) Object.assign(existing, file);
        else files.push(file);
        return file;
      }
      case "file_delete": case "file_read": case "file_open_external": {
        const file = scoped(files).find((f) => f.name === args.name);
        if (!file) throw new Error("File not found");
        if (cmd === "file_read") return { kind: file.kind, content: file.content, truncated: false };
        if (cmd === "file_delete") files.splice(files.indexOf(file), 1);
        return null;
      }
      case "thread_send": case "thread_stop": case "thread_interrupt": case "thread_resume": case "thread_mark_done": byId(mockThreads); return null;
      case "ask_send": {
        if (typeof args.prompt !== "string" || !args.prompt.trim()) throw new Error("Enter a prompt");
        if (!Array.isArray(args.accountIds) || !args.accountIds.length) throw new Error("Pick at least one seat");
        // Resolve every account before creating the chat, adding a prompt or starting a reply.
        const participants = args.accountIds.map((id) => byId(accounts, id));
        let chat = args.chatId == null ? null : byId(chats, args.chatId);
        if (chat && chat.kind !== "ask") throw new Error("This is a group chat");
        if (!chat) {
          chat = { id: crypto.randomUUID(), project_id: null, kind: "ask", title: args.prompt.slice(0, 60), created_at: Date.now(), updated_at: Date.now() };
          chats.push(chat);
        }
        const chatId = chat.id;
        const ex = messages.filter((m) => m.chat_id === chatId && m.speaker === "user").length;
        addMsg({ chat_id: chatId, speaker: "user", label: settings.user_name, text: args.prompt, exchange: ex });
        for (const a of participants) {
          let seat = seats.find((s) => s.chat_id === chatId && s.account_id === a.id && s.role === "ask");
          if (!seat) {
            seat = { id: crypto.randomUUID(), chat_id: chatId, account_id: a.id, backend: a.kind, label: a.name, session_id: null, role: "ask" };
            seats.push(seat);
          }
          stream(addMsg({ chat_id: chatId, seat_id: seat.id, speaker: "seat", label: a.name, status: "running", exchange: ex }));
        }
        return { chat_id: chatId };
      }
      case "reply_stop": {
        const m = byId(messages, args.messageId);
        byId(chats, m.chat_id);
        stopReply(m);
        return null;
      }
      case "reply_retry": {
        const m = byId(messages, args.messageId);
        const chat = byId(chats, m.chat_id);
        if (chat.kind !== "ask" || m.speaker !== "seat") throw new Error("Only Ask replies can be retried");
        if (timers.has(m.id)) throw new Error("That reply is still running");
        if (!seats.some((s) => s.id === m.seat_id && s.chat_id === chat.id && s.role === "ask")) {
          throw new Error("Reply has no Ask seat");
        }
        if (!messages.some((p) => p.chat_id === chat.id && p.speaker === "user" && p.exchange === m.exchange)) {
          throw new Error("Missing prompt for this reply");
        }
        Object.assign(m, { status: "running", text: "", error: null, elapsed_ms: null });
        stream(m);
        fire("chat-event", { kind: "changed", chat_id: m.chat_id });
        return null;
      }
      case "group_start": {
        const chat = byId(chats, args.chatId);
        if (chat.kind === "group") return null;
        if (chat.kind !== "ask") throw new Error("Only Ask chats can become group chats");
        if (messages.some((m) => m.chat_id === chat.id && m.status === "running")) {
          throw new Error("Wait for the answers to finish (or stop them) first");
        }
        const participants = seats.filter((s) => s.chat_id === chat.id && s.role === "ask");
        if (participants.length < 2) throw new Error("A group chat needs at least two seats");
        for (const s of participants) seats.push({ ...s, id: crypto.randomUUID(), role: "group", session_id: null });
        chat.kind = "group";
        addMsg({ chat_id: chat.id, speaker: "system", text: "Group chat started. Everyone now sees the whole conversation." });
        fire("chat-event", { kind: "changed", chat_id: chat.id });
        return null;
      }
      case "group_post": {
        if (typeof args.text !== "string" || !args.text.trim()) throw new Error("Enter a prompt");
        addMsg({ chat_id: String(args.chatId), speaker: "user", label: settings.user_name, text: args.text });
        fire("chat-event", { kind: "changed", chat_id: args.chatId });
        return null;
      }
      case "group_run": runGroup(byId(chats, args.chatId), Number(args.rounds), args.only); return null;
      case "group_stop": {
        const replyId = engines.get(String(args.chatId));
        if (!replyId) throw new Error("Nothing is running in this chat");
        stopReply(byId(messages, replyId));
        return null;
      }
      case "group_summarize": {
        if (engines.has(String(args.chatId))) throw new Error("Wait for the round to finish first");
        const s = seats.find((x) => x.chat_id === args.chatId && x.account_id === args.accountId && x.role === "group");
        if (!s) throw new Error("Seat not found");
        const m = addMsg({ chat_id: String(args.chatId), seat_id: s.id, speaker: "summary", label: s.label, status: "running" });
        fire("chat-event", { kind: "changed", chat_id: args.chatId });
        stream(m);
        return null;
      }
      default: throw new Error(`mock: unknown command ${cmd}`);
    }
  })();
  return structuredClone(r) as T;
}
