// Dev-only stand-in for the Rust side, so `npm run dev` renders in a normal browser for UI work.
// Never bundled in production: api.ts only imports it when import.meta.env.DEV is true and Tauri is absent.
import type { OrchestrationInput, OrchestrationPolicy, Account, Artifact, Chat, IndexTopic, Item, KnowledgeEntry, Message, Parked, Project, Seat, Settings, SetupReport, TestResult, Thread, WorktreeSurvey } from "./api.svelte";
import { mockDelivery } from "./deliveryMock";
import { mockDashboard } from "./dashboardMock";
import { mockOverview } from "./optimization/mock";
import { isDesign, mockDesign } from "./design/mock";

const policies = new Map<string, OrchestrationPolicy>();
let arts: (Artifact & { contents: string[] })[] = [];
const mockProjects: Project[] = [{ id: "p1", name: "Hearthwood", short: "hw", instructions: "Godot 4 game. Keep PRs small.", coordinator_rules: "", repo_path: "/home/user/Hearthwood", base_branch: "main", github_repo: "Indenex-Studio/Hearthwood", coordinator_backend: "claude", coordinator_account_id: "a1", default_worker_accounts: ["a1"], worker_tools: { mcp_off: [], account_connectors: false, codex_browser: true, codex_computer_use: false, coordinator_approves: false, repo_settings: false, cloud_default: false, claude_cloud_default: false, codex_cloud_env: "", knowledge_paths: [], player_reports: { enabled: false, title_prefix: "", label: "", at_once: 2, per_day: 10, merge_without_asking: false } }, coordinator_prompt: "", reviewer_account_id: "a3", both_reply: false, board: "Indenex-Studio/1", created_at: 0, updated_at: 0 }];
const mockAssistant: Project = { ...mockProjects[0], id: "assistant", name: "Assistant", short: "assistant", instructions: "", repo_path: null, base_branch: null, github_repo: null, default_worker_accounts: [], reviewer_account_id: null, board: null };
const baseThread = { generation: 0, kind: "worker" as const, visual: false, cloud: false, cloud_env: null, cloud_monitor: null, cloud_status: null, project_id: "p1", model: null, session_id: "s", base: "main", issue: null as number | null, pr_url: null, updated_at: Date.now(), created_by: "user", error: null, extra_allow: [] as string[] };
const mockThreads: Thread[] = [
  { ...baseThread, id: "cloud", number: 3, title: "Cloud build", task: "Check the build", backend: "claude", account_id: "a1", profile: "edit_in_worktree", status: "cloud_pending", cloud: true, session_id: "session_mock1234", worktree_path: null, branch: "claude/hw-t3-cloud-build", started_at: Date.now(), last_activity: null, plan: null, web_session: { state: "working", sign_at: Date.now() - 4 * 60_000, check_in_at: Date.now() - 4 * 60_000, check_in: "taking in the preview branch and reading the platform service", pushed_at: Date.now() - 22 * 60_000, ended: null } },
  { ...baseThread, issue: 5500, id: "t1", number: 1, title: "Fix login bug", task: "Fix the login bug in src/login.rs", backend: "claude", account_id: "a1", profile: "edit_in_worktree", status: "waiting_for_you", worktree_path: "/w/1", branch: "claude/hw-t1-fix-login-bug", started_at: Date.now() - 340000, last_activity: "Waiting for you: Run the test suite", plan: [{ text: "Read login.rs", status: "completed" }, { text: "Fix the check", status: "in_progress" }, { text: "Run tests", status: "pending" }] },
  { ...baseThread, id: "t2", number: 2, title: "Write save-system docs", task: "Document the save system", backend: "codex", account_id: "a3", profile: "read_only", status: "working", worktree_path: "/w/2", branch: "codex/hw-t2-write-save-system-docs", started_at: Date.now() - 90000, last_activity: "rg -n SaveGame src/", plan: null },
  { ...baseThread, id: "t4", number: 4, title: "Review: Fix login bug, second pass after the session fixes", task: "Review T1", backend: "claude", account_id: "a1", profile: "read_only", status: "queued", cloud: true, worktree_path: null, branch: "claude/hw-t4-review-fix-login-bug", started_at: null, last_activity: null, plan: null },
  { ...baseThread, id: "t5", number: 5, title: "Review: Fix login bug", task: "Review T1", backend: "codex", account_id: "a3", profile: "read_only", status: "failed", cloud: true, worktree_path: null, branch: "codex/hw-t5-review-fix-login-bug", started_at: Date.now() - 9_000_000, last_activity: null, plan: null },
  { ...baseThread, id: "t6", number: 6, title: "CI migration · cloud check runner with real exit codes", task: "Move CI", backend: "claude", account_id: "a1", profile: "edit_in_worktree", status: "idle", worktree_path: "/w/6", branch: "claude/hw-t6-ci-migration", started_at: Date.now() - 900_000, last_activity: null, plan: null },
  { ...baseThread, id: "t7", number: 7, title: "CI migration · verify proof reports", task: "Move CI", backend: "claude", account_id: "a1", profile: "edit_in_worktree", status: "done", worktree_path: "/w/7", branch: "claude/hw-t7-ci-migration-proof", started_at: Date.now() - 9_900_000, last_activity: null, plan: null },
  { ...baseThread, id: "t8", number: 8, title: "Review: CI migration", task: "Review T6", backend: "codex", account_id: "a3", profile: "read_only", status: "idle", worktree_path: "/w/8", branch: "codex/hw-t8-review-ci-migration", started_at: Date.now() - 800_000, last_activity: null, plan: null },
];
// Synthetic commits for the Review page: T6 was corrected once and now waits for a look at its status page.
const REVIEWED = "3f9c1e7ab2d40586c7e1f0a9b8d6c5e4f3a2b1c0", CORRECTED = "b81d0c5e6f7a4932d1e0c9b8a7f6e5d4c3b2a190";
const card = (n: number, title: string, status: string, labels: string[] = [], assignees: string[] = []) => ({ id: `PVTI_${n}`, kind: "issue" as const, number: n, title, state: "OPEN", url: `https://github.com/Indenex-Studio/Hearthwood/issues/${n}`, repo: "Indenex-Studio/Hearthwood", assignees, labels, status, updated_at: "2026-12-1" + (n % 9) });
const mockBoard = {
  owner: "Indenex-Studio", number: 1, title: "Team board", url: "https://github.com/orgs/Indenex-Studio/projects/1", project_id: "PVT_1", status_field_id: "F1",
  columns: [{ id: "o1", name: "Todo" }, { id: "o2", name: "In Progress" }, { id: "o3", name: "Done" }],
  cards: [card(5671, "Weapon grip and thumbs along the haft per race", "Todo", ["art"]), card(5605, "Dwarf man playable", "Todo", ["gameplay"], ["Indenex"]), card(5606, "Starter outfits and skin hidden under clothes", "In Progress", ["art", "clothing"]), card(5777, "Draft shared coordination rules", "In Progress", ["process"]), card(5500, "Fix login bug", "Done", ["bug"])],
  fetched_at: 0,
};
const mockDecisions = [{ id: "d1", project_id: "p1", thread_id: "c1", asked_by: "Coordinator", question: "Should the save system docs (T2) go in the wiki or in docs/?", options: ["Wiki", "docs/ folder"], recommended: 1, answer: null as string | null, ts: Date.now(), images: [] as string[], signoff_for: null as string | null, signoff_sha: null as string | null, concept_only: false },
  { id: "d2", project_id: "p1", thread_id: "t6", asked_by: "Thread 6", question: "Is the status page of the check runner ready to publish?", options: ["Approve", "Ask for changes"], recommended: null, answer: null as string | null, ts: Date.now() - 120_000, images: ["8a1c0000-0000-4000-8000-000000000004"], signoff_for: "t6", signoff_sha: CORRECTED, concept_only: false }];
// `?looks` adds a card with looks to pick from.
if (typeof location !== "undefined" && new URLSearchParams(location.search).has("looks")) {
  const look = (n: number, name: string, note: string, more: string[] = []) => ({ name, note, images: [`8a1c0000-0000-4000-8000-00000000001${n}`, ...more] });
  const looks = [look(1, "Fine drizzle, wet ground", "Closest to real rain. The ground does most of the work, and it costs the least."),
    look(5, "Heavy downpour", "Dramatic, with splashes and grey sheets in the distance. Costs the most.", ["8a1c0000-0000-4000-8000-000000000018"]),
    look(7, "Soft mist", "Calm and cheap, but it hides the far hills.")];
  mockDecisions.splice(0, mockDecisions.length, Object.assign({ id: "d3", project_id: "p1", thread_id: "t2", asked_by: "Coordinator", question: "Which rain should go in the game?", options: looks.map(l => l.name), recommended: 0, answer: null, ts: Date.now(), images: looks.flatMap(l => l.images), signoff_for: null, signoff_sha: null, concept_only: false }, { looks, looks_for: "t2" }));
}
const item = (id: string, kind: string, label: string, text: string, extra: object = {}) => ({ id, thread_id: "t1", kind, label, text, data: null, status: null, ref: null, created_at: Date.now(), ...extra }) as Item;
const mockItems: Item[] = [
  item("i0", "system", "Council", "Started Claude on Claude on branch `claude/hw-t1-fix-login-bug`, profile: edit in worktree."),
  item("i1", "user", "You", "Fix the login bug in src/login.rs"),
  item("i2", "assistant", "Claude", "I'll read the login code first."),
  item("i3", "tool", "read", "Read src/login.rs", { status: "ok", data: { input: { file_path: "src/login.rs" }, output: "fn login() {\n    todo!()\n}" } }),
  item("i4", "tool", "edit", "Edit src/login.rs", { status: "ok", data: { input: { file_path: "src/login.rs" }, output: "ok" } }),
  item("i5", "tool", "command", "cargo test login", { status: "error", data: { input: { command: "cargo test login" }, output: "error[E0425]: cannot find function" } }),
  ...[
    item("v0", "user", "You", "Move CI to the cloud check runner.", { created_at: Date.now() - 900_000 }),
    item("v1", "review", "Review: CI migration", "R1 [broken_feature] A failed step still ends with exit code 0.", { status: "failed", created_at: Date.now() - 600_000,
      data: { branch: "claude/hw-t6-ci-migration", commit: REVIEWED, expected_sha: REVIEWED, passed: false, by_thread: "t8", invalidated: false } }),
    item("v2", "user", "Council", "Correct R1, then push again.", { created_at: Date.now() - 590_000 }),
    item("v3", "assistant", "Claude", `**Council proof: PASS**\n\nCommit \`${CORRECTED}\`, tree \`9c0d1e2f3a4b5c6d7e8f90a1b2c3d4e5f6a7b8c9\`, on top of origin/main.\n\n| Check | Result | Time |\n|---|---|---|\n| Script tests | pass: 48 tests passed, 0 skipped | 12 s |`, { created_at: Date.now() - 300_000 }),
    item("v4", "review", "Review: CI migration", "R1 is fixed. Exit codes reach the runner.", { status: "passed", created_at: Date.now() - 200_000,
      data: { branch: "claude/hw-t6-ci-migration", commit: CORRECTED, expected_sha: CORRECTED, passed: true, by_thread: "t8", invalidated: false } }),
  ].map(i => ({ ...i, thread_id: "t6" })),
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
export function fire(name: string, payload: unknown) {
  for (const cb of listeners.get(name) ?? []) cb(payload);
}
let chats: Chat[] = [];
let seats: Seat[] = [];
let messages: Message[] = [];
const timers = new Map<string, number>();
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
  return msg;
}
function stream(msg: Message, done?: () => void) {
  const acct = accounts.find((a) => a.id === seats.find((s) => s.id === msg.seat_id)?.account_id);
  if (acct?.id === "a2") {
    // Simulate an account at its usage limit.
    const t = window.setTimeout(() => {
      Object.assign(msg, { status: "usage_limit", elapsed_ms: 900, error: "You've hit your weekly limit · resets Dec 18, 9pm" });
      fire("account-limit", { account_id: acct.id, limited: true, resets_at: null });
      fire("chat-event", { kind: "finished", chat_id: msg.chat_id, message_id: msg.id });
      done?.();
    }, 900);
    timers.set(msg.id, t);
    return;
  }
  let i = 0;
  const step = () => {
    if (i < SAMPLE.length) {
      msg.text += SAMPLE[i];
      fire("chat-event", { kind: "delta", chat_id: msg.chat_id, message_id: msg.id, text: SAMPLE[i] });
      i++;
      timers.set(msg.id, window.setTimeout(step, 500 + Math.random() * 500));
    } else {
      Object.assign(msg, { status: "done", elapsed_ms: Date.now() - msg.created_at });
      timers.delete(msg.id);
      fire("chat-event", { kind: "finished", chat_id: msg.chat_id, message_id: msg.id });
      done?.();
    }
  };
  timers.set(msg.id, window.setTimeout(step, 400));
}
const engines = new Map<string, boolean>();
function runGroup(chatId: string, rounds: number) {
  const gs = seats.filter((s) => s.chat_id === chatId && s.role === "group");
  engines.set(chatId, true);
  const order = Array.from({ length: rounds }, (_, r) => gs.map((s) => ({ r: r + 1, s }))).flat();
  const next = () => {
    const item = order.shift();
    if (!item || !engines.get(chatId)) {
      engines.delete(chatId);
      fire("group-state", { chat_id: chatId, running: false, round: 0, rounds, speaker: null, error: null, trimmed: 0 });
      return;
    }
    fire("group-state", { chat_id: chatId, running: true, round: item.r, rounds, speaker: item.s.label, error: null, trimmed: 0 });
    const m = addMsg({ chat_id: chatId, seat_id: item.s.id, speaker: "seat", label: item.s.label, status: "running", exchange: item.r });
    fire("chat-event", { kind: "changed", chat_id: chatId });
    stream(m, () => {
      if (m.status !== "done") {
        engines.delete(chatId);
        fire("group-state", { chat_id: chatId, running: false, round: item.r, rounds, speaker: null, error: `${item.s.label} couldn't reply (usage limit).`, trimmed: 0 });
        return;
      }
      next();
    });
  };
  next();
}

let mockPaused = false;
let mockWorktrees: WorktreeSurvey = { phase: "", done: 0, total: 0, rows: [], unknown: 0, removed: 0, freed: 0, error: null };
let settings: Settings = {
  claude_path: "", codex_path: "", max_workers: 3,
  command_allowlist: ["cargo build", "cargo test", "npm test", "git status", "git diff", "git add", "git commit"],
  theme: "system", theme_light: "paper", theme_dark: "navy", github_enabled: false, notifications: true,
  claude_branch_pattern: "claude/{ticket}-{slug}", codex_branch_pattern: "codex/{ticket}-{slug}",
  claude_model: "", codex_model: "", user_name: "You", mcp_servers: [], gh_path: "", github_confirm_writes: false, copy_unapproved_work: true, auto_update: true, allowed_sites: ["docs.godotengine.org"], remote_enabled: false, remote_port: 47613, remote_public_host: "", coordinator_rules: "", worker_rules: "", reviewer_rules: "", visual_rules: "", heartbeat_minutes: 5, stall_minutes: 20, worktree_keep_days: 3, resume_after_restart: false, autonomous_handoffs: true, single_owner: true, local_leads: true, cloud_first: true, codex_reviews_here: true, cloud_overflow: false, cloud_overflow_limit: 2, cloud_task_limit: 12, settings_version: 2, adaptive_routing: true, parking_auto: true, index_auto: true, font: "inter", text_size: 15, ui_zoom: 100, ui_preferences: {}, chunked_replies: true, coordinator_delegates: true, web_research: true, auto_approve: "reads", devices: [{ name: "laptop", host: "laptop", council: "", repos: { p1: "~/Hearthwood" } }], default_device: "", visual_device: "", runner_units: ["actions.runner.*", "hearthwood-d*"],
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
  { id: "pk2", project_id: "p1", title: "Guild bank tabs", detail: "You mentioned wanting per-rank permissions later.", status: "next", source_kind: "chat", source_id: "c1", source_item: null, by_label: "Coordinator", created_at: Date.now() - 7_200_000, updated_at: Date.now() - 7_200_000 },
  { id: "pk3", project_id: "p1", title: "Check netcode budget on 100 players", detail: "", status: "doing", source_kind: null, source_id: null, source_item: null, by_label: "You", created_at: Date.now() - 9_000_000, updated_at: Date.now() - 9_000_000 },
];
const indexMock: IndexTopic[] = [
  { id: "ix1", project_id: "p1", source_kind: "thread", source_id: "t1", item_id: null, title: "How loot rarity should roll per zone level", category: "Gameplay", tags: ["loot", "economy"], created_at: Date.now() - 600_000, updated_at: 0, source_label: "Project chat", project_name: "Hearthwood", open_as: "project_chat" },
  { id: "ix2", project_id: "p1", source_kind: "thread", source_id: "t2", item_id: null, title: "Water shader foam at shorelines looks banded", category: "Art", tags: ["shaders"], created_at: Date.now() - 3_600_000, updated_at: 0, source_label: "Thread 2: Write save-system docs", project_name: "Hearthwood", open_as: "thread" },
  { id: "ix3", project_id: null, source_kind: "chat", source_id: "c1", item_id: null, title: "Can Council transcribe meetings from another computer?", category: "Council", tags: ["voice"], created_at: Date.now() - 90_000_000, updated_at: 0, source_label: "Meeting ideas", project_name: null, open_as: "ask" },
  { id: "ix4", project_id: "p1", source_kind: "chat", source_id: "c2", item_id: null, title: "Boss-only legendary drops: good or frustrating?", category: "Gameplay", tags: ["loot"], created_at: Date.now() - 200_000_000, updated_at: 0, source_label: "Hearthwood: loot debate", project_name: "Hearthwood", open_as: "group" },
];
const chatItems = () => [
  { ...item("c0", "user", "You", "Fix the login bug and document the save system.", { created_at: Date.now() - 26 * 3_600_000 }), thread_id: "c1" },
  { ...item("c2", "tool", "mcp", "council.spawn_worker", { status: "ok", created_at: Date.now() - 26 * 3_600_000 + 40_000 }), thread_id: "c1" },
  { ...item("c3", "assistant", "Claude", "Started two workers: **Fix login bug** (Claude) and **Write save-system docs** (Codex). I'll report back when they finish.", { created_at: Date.now() - 26 * 3_600_000 + 60_000 }), thread_id: "c1" },
  { ...item("c3a", "assistant", "Claude", "**The login fix (T1) needs you:** open it and answer its request. The docs (T2) carry on, and threads 2 and 3 don't wait for it.", { created_at: Date.now() - 26 * 3_600_000 + 80_000 }), thread_id: "c1" },
  { ...item("c4", "note", "Council", "[Council] Thread 1 \"Fix login bug\" is waiting for the user: Run the full test suite"), thread_id: "c1" },
  { ...item("c4i", "image", "Coordinator", "The docs page with the new sidebar.", { data: { visual: "8a1c0000-0000-4000-8000-000000000003", kind: "final", mime: "image/png", before: null, worker: null } }), thread_id: "c1" },
  { ...item("c4p", "image", "Coordinator", "Bridge railing: cracked stone instead of plain.", { data: { visual: "8a1c0000-0000-4000-8000-000000000002", kind: "progress", mime: "image/png", before: "8a1c0000-0000-4000-8000-000000000001", worker: 2 } }), thread_id: "c1" },
];
const assistantItems = () => [
  { ...item("as0", "user", "You", "Why is Hearthwood ignoring my question about the bridge?", { created_at: Date.now() - 240_000 }), thread_id: "as" },
  { ...item("as1", "tool", "mcp", "council.council_overview", { status: "ok", created_at: Date.now() - 230_000 }), thread_id: "as" },
  { ...item("as2", "tool", "mcp", "council.list_workers", { status: "ok", created_at: Date.now() - 225_000 }), thread_id: "as" },
  { ...item("as3", "assistant", "Claude", "Hearthwood's coordinator has been in one long turn for 14 minutes, so it hasn't read your question yet.\n\nThe answer: the bridge isn't done. **Write save-system docs (T2)** is running, and no worker has started on the bridge.\n\nThe login fix (T1) in Hearthwood is waiting for your answer on a permission card. Shall I ask the coordinator to start the bridge next?", { created_at: Date.now() - 210_000 }), thread_id: "as" },
  { ...item("as4", "user", "You", "Yes, and remind me in an hour to look at it.", { created_at: Date.now() - 90_000 }), thread_id: "as" },
  { ...item("as5", "tool", "mcp", "council.message_coordinator", { status: "ok", created_at: Date.now() - 80_000 }), thread_id: "as" },
  { ...item("as6", "tool", "mcp", "council.schedule_followup", { status: "ok", created_at: Date.now() - 75_000 }), thread_id: "as" },
  { ...item("as7", "assistant", "Claude", "I passed it on. Hearthwood's coordinator gets it with its next step, or when its turn ends. I'll remind you about the bridge in an hour.", { created_at: Date.now() - 70_000 }), thread_id: "as" },
];
const wait = (ms: number) => new Promise((r) => setTimeout(r, ms));

type Values = Record<string, unknown>;
const APPEARANCE = ["theme", "theme_light", "theme_dark", "font", "text_size", "ui_zoom", "ui_preferences"];
const KEPT = ["remote_enabled", "remote_port", "remote_public_host", "backup_repo", "backup_hours", "backup_media", "sync", "device_name", "devices", "ui_preferences", "settings_version"];
const WITHOUT_BASE = ["theme", "theme_light", "theme_dark", "font", "text_size", "ui_zoom", "user_name", "notifications", "chunked_replies"];
const sorted = (v: unknown) => JSON.stringify(v, (_, x) => (x && typeof x === "object" && !Array.isArray(x) ? Object.fromEntries(Object.entries(x).sort(([a], [b]) => (a < b ? -1 : 1))) : x));
const sameJson = (a: unknown, b: unknown) => sorted(a) === sorted(b);
function patchPreferences(args: Values) {
  const [expected, changes, now] = [args.expected as Values, args.changes as Values, settings as unknown as Values];
  const keys = Object.keys(changes);
  const other = [...keys, ...Object.keys(expected)].find((k) => !APPEARANCE.includes(k));
  if (other) throw `"${other}" isn't an appearance setting`;
  if (!keys.length || !sameJson(keys.sort(), Object.keys(expected).sort())) throw "An appearance change needs the last known value of exactly the settings it changes";
  const applied = keys.every((k) => sameJson(expected[k], now[k]));
  if (applied) settings = { ...settings, ...JSON.parse(JSON.stringify(changes)) };
  return { applied, settings };
}
function saveEdits(args: Values) {
  const [sent, base, now] = [args.settings as Values, args.base as Values | undefined, settings as unknown as Values];
  const edits = Object.keys(sent).filter((k) => k in now && !KEPT.includes(k) && !sameJson(sent[k], now[k]) && !(base && k in base && sameJson(sent[k], base[k])));
  const refused = edits.filter((k) => (base ? !sameJson(base[k], now[k]) : !WITHOUT_BASE.includes(k))).map((k) => k.replaceAll("_", " ")).join(", ");
  if (refused) throw base ? `Nothing was saved, because these settings were changed elsewhere meanwhile: ${refused}. Discard your changes to see the current settings, then change them again` : `Nothing was saved. This page is from an older Council and may show old values of: ${refused}. Reload it, then change them again`;
  settings = { ...settings, ...JSON.parse(JSON.stringify(Object.fromEntries(edits.map((k) => [k, sent[k]])))) };
  if (edits.includes("command_allowlist")) settings.command_allowlist = settings.command_allowlist.map((c) => c.trim());
  return settings;
}

let signin: { id: string; kind: Account["kind"]; account?: Account; terminal?: boolean } | null = null;

export async function mockInvoke<T>(cmd: string, args: Record<string, unknown> = {}): Promise<T> {
  if (isDesign(cmd)) return await mockDesign(cmd, args ?? {}, project_id => fire("design-changed", { project_id }), project_id => fire("plan-changed", { project_id })) as T;
  await wait(150);
  function timeline(items: Item[]) {
    const limit = typeof args.limit === "number" ? args.limit : items.length;
    return {
      has_older: limit > 0 && items.length > limit,
      items: limit === 0 ? [] : items.filter((i, k) => k >= items.length - limit || (i.kind === "approval" && i.status === "open")),
    };
  }
  const r = ((): unknown => {
    if (cmd === "chat_delete" || cmd === "reply_stop") {
      const id = cmd === "chat_delete" ? args.id : messages.find(m => m.id === args.messageId)?.chat_id;
      const chat = chats.find(c => c.id === id);
      if (!chat || chat.project_id !== args.expectedProject || args.expectedGeneration !== chat.association_generation) throw new Error("The chat changed projects");
    }
    const entry = args.entry as KnowledgeEntry | undefined;
    const source = cmd === "knowledge_save" ? entry?.source_kind : cmd === "parked_add" ? args.sourceKind : null;
    if (source === "chat") {
      const chat = chats.find(c => c.id === (entry?.source_id ?? args.sourceId));
      if (!chat || chat.kind !== "group" || args.expectedGeneration !== chat.association_generation || chat.project_id !== (entry?.project_id ?? args.projectId)) throw new Error("Group project changed");
    }
    if (["group_stop", "group_post", "group_run", "group_summarize", "project_group_to_coordinator", "chat_set_project"].includes(cmd)) {
      const chat = chats.find(c => c.id === args.chatId);
      if (!chat || chat.kind !== "group" || chat.project_id !== args.expectedProject) throw new Error("Group project changed");
      if (args.expectedGeneration !== chat.association_generation) {
        throw new Error("The group chat changed projects");
      }
      if (cmd === "chat_set_project") {
        if (engines.has(chat.id)) throw new Error("Wait for the group chat to finish");
        if (chat.project_id !== args.projectId) chat.association_generation++;
        chat.project_id = args.projectId as string | null;
        fire("chat-relinked", { chat_id: chat.id, previous_project_id: args.expectedProject, project_id: chat.project_id, association_generation: chat.association_generation });
        return null;
      }
    }
    switch (cmd) {
      case "update_status": case "update_check": return { current: "0.1.0-dev", supported: true, auto: true, available: null, ready: "0.2.0", checked_at: Date.now(), error: null, installing: false };
      case "update_install": return null;
      case "app_info": return { version: "0.1.0-dev", data_dir: "~/.local/share/council", config_dir: "~/.config/council" };
      case "orchestration_holds": return { total: 0, holds: [], next: null };
      case "orchestration_hold_acknowledge": case "orchestration_subscription": throw new Error("Owner confirmation requires the local desktop");
      case "optimization_snapshot": return mockOverview(Date.now());
      case "orchestration_get":
      case "orchestration_set":
      case "orchestration_preview": {
        const input = args.input as OrchestrationInput;
        const key = JSON.stringify([input.scope, input.scope === "global" ? null : input.provider, input.scope === "agent" ? input.thread_id : input.scope === "project" ? input.project_id : null]);
        const policy = input.policy ?? policies.get(key) ?? {};
        if (cmd === "orchestration_preview") {
          return { status: "blocked", provider: input.provider ?? null, model: null, effort: null, speed: null, reason: "No CLI in dev preview" };
        }
        if (cmd === "orchestration_set") policies.set(key, policy);
        return { policy, models: [], usage: [], agents: [] };
      }
      // Copies, as over the real IPC. Both saves follow settings_patch.rs.
      case "settings_get": return JSON.parse(JSON.stringify(settings));
      // For tests: settings.toml as another Council or a hand edit left it, with nothing normalized.
      case "test_settings_file": settings = { ...settings, ...JSON.parse(JSON.stringify(args.changes)) }; return null;
      case "settings_set": case "preferences_patch": return JSON.parse(JSON.stringify(cmd === "settings_set" ? saveEdits(args) : patchPreferences(args)));
      case "accounts_list": return accounts;
      case "account_add": {
        const a = args.account as { kind: Account["kind"]; name: string; folder: string };
        const acc = { id: crypto.randomUUID(), kind: a.kind, name: a.name, folder: a.folder || null };
        accounts = [...accounts, acc];
        return acc;
      }
      case "account_rename": accounts = accounts.map((a) => (a.id === args.id ? { ...a, name: String(args.name) } : a)); return accounts.find((a) => a.id === args.id);
      case "account_remove": accounts = accounts.filter((a) => a.id !== args.id); return null;
      // A sign-in that somebody finishes in the browser after a moment.
      case "signin_start": signin = { id: String(args.attempt), kind: args.kind as Account["kind"], account: accounts.find((a) => a.id === args.accountId) }; return { state: "waiting" };
      case "signin_wait": {
        const id = args.attempt;
        const email = signin?.kind === "claude" ? "new@example.com" : null;
        return new Promise((done) => setTimeout(() => done(signin?.id === id && !signin?.terminal ? { state: "checked", check: { result: "fresh", email, previous_email: null, environment: [], same_as: null, folder: signin?.account ? null : `/home/user/.${signin?.kind}-council-1` } } : { state: "stopped" }), 4000));
      }
      case "signin_cancel": { const left = signin?.account ? { state: "kept" } : null; signin = null; return { gone: true, left }; }
      case "signin_terminal": if (signin) signin.terminal = true; return `env CLAUDE_CONFIG_DIR=/home/user/.claude-council-1 /home/user/.local/bin/claude auth login`;
      case "signin_check": return { result: signin?.account ? "unchanged" : "not_signed_in" };
      case "signin_save": {
        const acc = signin?.account ?? { id: crypto.randomUUID(), kind: signin!.kind, name: String(args.name), folder: `/home/user/.${signin!.kind}-council-1` };
        if (!signin?.account) accounts = [...accounts, acc];
        signin = null;
        return { state: "saved", account_id: acc.id };
      }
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
      case "chats_recent": return chats.filter(c => !c.project_id).sort((a, b) => b.updated_at - a.updated_at);
      case "chat_info":
      case "chat_get": {
        const chat = chats.find((c) => c.id === args.id);
        if (!chat) throw new Error("no chat with id " + args.id);
        if (cmd === "chat_info") return { ...chat };
        const all = messages.filter(m => m.chat_id === chat.id);
        const cursor = args.after ? all.findIndex(m => m.id === args.after) : -1;
        if (args.after && cursor < 0) throw Error("Invalid chat cursor");
        const n = Math.min(120, Math.max(1, Number(args.limit ?? 40)));
        const refresh = new Set((args.refresh as string[] | undefined)?.slice(0, n));
        const prior = all.slice(0, cursor + 1);
        const lower = args.runningAfter ? prior.findIndex(m => m.id === args.runningAfter) : -1;
        if (args.runningAfter && lower < 0) throw Error("Invalid running cursor");
        const running = prior.slice(lower + 1).filter(m => m.status === "running");
        for (const m of running.slice(0, n)) refresh.add(m.id);
        let start = Math.max(0, all.length - Math.max(1, Number(args.limit ?? all.length)));
        while (chat.kind === "ask" && start && all[start].exchange === all[start - 1].exchange) start--;
        return {
          chat: { ...chat }, seats: seats.filter(s => s.chat_id === chat.id), running_group: engines.has(chat.id),
          messages: (cursor < 0 ? all.filter((m, i) => i >= start || m.status === "running")
            : [...prior.filter(m => refresh.has(m.id)), ...all.slice(cursor + 1, cursor + 1 + n)]).map(m => ({ ...m })),
          running_after: running.length > n ? running[n - 1].id : null,
          has_newer: cursor >= 0 && cursor + 1 + n < all.length,
          has_older: cursor < 0 && start > 0, has_answer: all.some(m => m.speaker === "seat" && m.status === "done"),
          latest_summary: [...all].reverse().find(m => m.speaker === "summary" && m.status === "done" && m.text.trim())?.text ?? null,
        };
      }
      case "voice_status": return { ready: true, downloading: false, progress: 0, error: null, model_bytes: 3_095_033_483, loaded: false };
      case "voice_arm": case "voice_download": return null;
      case "voice_transcribe": return "This is dictated text from the mock.";
      case "parked_list": return parkedMock;
      case "parked_add": { const p = { id: crypto.randomUUID(), project_id: String(args.projectId), title: String(args.title), detail: String(args.detail), status: "parked", source_kind: args.sourceKind ?? null, source_id: args.sourceId ?? null, source_item: args.sourceItem ?? null, by_label: "You", created_at: Date.now(), updated_at: Date.now() } as Parked; parkedMock.unshift(p); return p; }
      case "parked_update": { const p = parkedMock.find((x) => x.id === args.id)!; Object.assign(p, { title: args.title, detail: args.detail, status: args.status, updated_at: Date.now() }); return { ...p }; }
      case "parked_delete": parkedMock.splice(parkedMock.findIndex((x) => x.id === args.id), 1); return null;
      case "parked_move_many": {
        const moved = parkedMock.filter((x) => (args.ids as string[]).includes(x.id) && x.project_id === args.projectId && x.status !== args.status);
        for (const p of moved) Object.assign(p, { status: args.status, updated_at: Date.now() });
        return moved.length;
      }
      case "parked_delete_many": {
        const before = parkedMock.length;
        const kept = parkedMock.filter((x) => !(args.ids as string[]).includes(x.id) || x.project_id !== args.projectId);
        parkedMock.splice(0, before, ...kept);
        return before - kept.length;
      }
      case "parked_scan": return 1;
      case "index_list": {
        const f = args.filter as { q: string; category?: string | null; tag?: string | null };
        const items = indexMock.filter((t) => (!f.category || t.category === f.category) && (!f.tag || t.tags.includes(f.tag)) && (t.title + " " + t.category + " " + t.tags.join(" ")).toLowerCase().includes((f.q || "").toLowerCase()));
        return { items, categories: [["Gameplay", 2], ["Art", 1], ["Council", 1]], tags: [["loot", 2], ["shaders", 1], ["economy", 1], ["voice", 1]], unindexed: 12 };
      }
      case "index_update": case "index_delete": return null;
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
      case "worktrees_look": {
        const row = (id: string, number: number, title: string, bytes: number, keep: WorktreeSurvey["rows"][number]["keep"] = null) => ({ id, number, title, project: "Hearthwood", done: id !== "w3", bytes, keep });
        mockWorktrees = { phase: "looked", done: 5, total: 5, unknown: 1, removed: 0, freed: 0, error: null, rows: [
          row("w1", 1201, "Terrain streaming: load distant chunks first", 3_420_000_000), row("w2", 1188, "Review: Terrain streaming", 910_000_000), row("w3", 1164, "Fix the torch flicker in caves", 264_000_000),
          row("w4", 1313, "Rain concept", 0, { key: "waiting", why: "something of it still waits for your answer" }),
          row("w5", 1290, "Loot tables per zone", 0, { key: "uncommitted", why: "it has uncommitted changes: data/loot.json" })] };
        return mockWorktrees;
      }
      case "worktrees_found": return mockWorktrees;
      case "worktrees_remove": {
        const ids = args.ids as string[], went = mockWorktrees.rows.filter(r => ids.includes(r.id));
        return mockWorktrees = { ...mockWorktrees, phase: "removed", removed: went.length, freed: went.reduce((n, r) => n + r.bytes, 0), rows: mockWorktrees.rows.filter(r => !ids.includes(r.id)) };
      }
      case "backup_status": return { state: { last_at: Date.now() - 3_600_000, last_commit: "4f9dbe88bde642fa", last_error: null, skipped: ["data/projects/p1/visuals/big.mp4 (240 MB)"], files: 312, bytes: 48_000_000, restored_from: null }, problem: null, running: false, repo: "Indenex/council-backup", hours: 24, media: true, sync: true, device: "desktop", device_name: "" };
      case "backup_configure": case "backup_restore": return null;
      case "backup_now": return { last_at: Date.now(), last_commit: "aa11bb22cc33", last_error: null, skipped: [], files: 312, bytes: 48_000_000, restored_from: null };
      case "backup_list": return [{ commit: "aa11bb22cc33dd44", at: Date.now() - 3_600_000, message: "Backup" }, { commit: "bb22cc33dd44ee55", at: Date.now() - 90_000_000, message: "Backup" }];
      case "backup_create_repo": return "Indenex/" + args.name;
      case "knowledge_overview": return { counts: kn.reduce((a, e) => { const f = a.find((x) => x[0] === e.kind); if (f) f[1]++; else a.push([e.kind, 1]); return a; }, [] as [string, number][]), recent: kn.filter((e) => e.kind !== "doc"), docs: [["docs/combat.md", 2], ["README.md", 1]] };
      case "knowledge_list": return args.file ? kn.filter((e) => e.source_id === args.file) : kn.filter((e) => !args.kind || e.kind === args.kind);
      case "knowledge_get": return kn.find((e) => e.id === args.id);
      case "knowledge_search": return kn.filter((e) => (e.title + e.body).toLowerCase().includes(String(args.query).toLowerCase())).map((e) => ({ source: "entry", id: e.id, kind: e.kind, title: e.title, snippet: e.body.slice(0, 80).replace(String(args.query), `⟦${args.query}⟧`), parent_id: null, at: e.updated_at }));
      case "knowledge_save": { const n = args.entry as KnowledgeEntry; const e = { ...knE(n.kind, n.title || n.body.split("\n")[0].slice(0, 80), n.body), tags: n.tags ?? [] }; kn.unshift(e); return e; }
      case "knowledge_update": { const e = kn.find((x) => x.id === args.id)!; Object.assign(e, { title: args.title, body: args.body, tags: args.tags, pinned: args.pinned, updated_at: Date.now() }); return { ...e }; }
      case "knowledge_delete": kn.splice(kn.findIndex((x) => x.id === args.id), 1); return null;
      case "knowledge_ask": return { answer: "Loot rarity rolls once per drop, weighted by zone level [1]. Legendaries need a boss kill [2].", sources: [{ n: 1, id: kn[0].id, kind: kn[0].kind, title: kn[0].title }, { n: 2, id: kn[1].id, kind: kn[1].kind, title: kn[1].title }], account: "Claude" };
      case "visuals_list": return [
        { id: "8a1c0000-0000-4000-8000-000000000001", project_id: "p1", thread_id: "t2", kind: "concept", caption: "Bridge concept: weathered stone, moss in the joints, one broken railing.", file: "a.png", mime: "image/png", by_label: "Thread 2: Write save-system docs", by_backend: "codex", status: "approved", feedback: null, created_at: Date.now() - 3600_000 },
        { id: "8a1c0000-0000-4000-8000-000000000002", project_id: "p1", thread_id: "t2", kind: "progress", caption: "Blockout in Godot from the camera's usual height.", file: "b.png", mime: "image/png", by_label: "Thread 2: Write save-system docs", by_backend: "codex", status: "new", feedback: null, created_at: Date.now() - 600_000, before_id: "8a1c0000-0000-4000-8000-000000000001" },
        { id: "8a1c0000-0000-4000-8000-000000000003", project_id: "p1", thread_id: null, kind: "final", caption: "Final pass with textures.", file: "c.png", mime: "image/png", by_label: "Coordinator", by_backend: "claude", status: "changes", feedback: "More cracks on the arches", created_at: Date.now() - 60_000 },
        { id: "8a1c0000-0000-4000-8000-000000000004", project_id: "p1", thread_id: "t6", kind: "final", caption: "Status page of the check runner", file: "d.png", mime: "image/png", by_label: "Thread 6: CI migration", by_backend: "claude", status: "new", feedback: null, created_at: Date.now() - 130_000 },
      ];
      case "visual_delete": return null;
      case "visual_get": return { id: args.id, project_id: "p1", thread_id: String(args.id).endsWith("4") ? "t6" : null, caption: "Status page of the check runner", mime: "image/png", before_id: String(args.id).endsWith("2") ? "8a1c0000-0000-4000-8000-000000000001" : null };
      case "visual_upload": return { id: crypto.randomUUID(), project_id: args.projectId, thread_id: null, kind: args.kind, caption: args.caption, file: "x", mime: "image/png", by_label: "You", by_backend: "user", status: "new", feedback: null, created_at: Date.now() };
      case "project_delete": {
        const groups = chats.filter(c => c.project_id === args.id).map(c => c.id);
        if (groups.some(id => engines.has(id) || messages.some(m => m.chat_id === id && m.status === "running"))) {
          throw new Error("Stop this project's running group replies first");
        }
        chats = chats.filter(c => c.project_id !== args.id);
        const index = mockProjects.findIndex(p => p.id === args.id);
        if (index >= 0) mockProjects.splice(index, 1);
        return { groups, threads: mockThreads.filter(t => t.project_id === args.id).map(t => t.id), cleanup_warning: null };
      }
      case "project_group_chats": return chats.filter((c) => c.project_id === args.projectId && c.kind === "group");
      case "project_group_start": {
        const id = crypto.randomUUID();
        chats.push({ id, association_generation: 1, project_id: args.projectId as string, kind: "group", title: "Hearthwood: Plan the bridge level", created_at: Date.now(), updated_at: Date.now() });
        seats.push({ id: crypto.randomUUID(), chat_id: id, account_id: "a1", backend: "claude", label: "Claude", session_id: null, role: "group" } as never, { id: crypto.randomUUID(), chat_id: id, account_id: "a3", backend: "codex", label: "ChatGPT", session_id: null, role: "group" } as never);
        messages.push({ id: crypto.randomUUID(), chat_id: id, seat_id: null, speaker: "user", label: "You", text: "Plan the bridge level", status: "done", exchange: 0, created_at: Date.now() } as never, { id: crypto.randomUUID(), chat_id: id, seat_id: null, speaker: "seat", label: "Coordinator", text: "Two workers: terrain and props.", status: "done", exchange: 0, created_at: Date.now() } as never, { id: crypto.randomUUID(), chat_id: id, seat_id: null, speaker: "system", label: "", text: "Group chat opened from the project chat, with its last 2 messages. Everyone sees the project's instructions and files.", status: "done", exchange: 0, created_at: Date.now() } as never);
        return id;
      }
      case "project_group_to_coordinator": return null;
      case "chat_delete": chats = chats.filter((c) => c.id !== args.id); return null;
      case "chat_rename": return null;
      case "account_limits": return [];
      case "artifacts_list": return arts.map(artView).sort((a, b) => b.updated_at - a.updated_at);
      case "artifact_create": {
        const r = args.req as { title: string; kind: Artifact["kind"]; lang: string | null; content: string; message_id: string | null };
        const m = messages.find((x) => x.id === r.message_id);
        const seat = seats.find((s) => s.id === m?.seat_id);
        const a = { id: crypto.randomUUID(), project_id: null, title: r.title, kind: r.kind, lang: r.lang, source_kind: m ? "message" : "user", source_id: r.message_id, chat_id: m?.chat_id ?? null, author_backend: seat?.backend ?? "user", author_label: m?.label ?? "You", created_at: Date.now(), updated_at: Date.now(), latest: 1, contents: [r.content] } as Artifact & { contents: string[] };
        arts.push(a);
        return artView(a);
      }
      case "artifact_get": {
        const a = arts.find((x) => x.id === args.id)!;
        return { artifact: artView(a), versions: a.contents.map((_, i) => ({ n: i + 1, note: i ? "Edited by hand" : "Created", author: "You", created_at: Date.now() })) };
      }
      case "artifact_read": return arts.find((x) => x.id === args.id)!.contents[Number(args.n) - 1];
      case "artifact_save": { const a = arts.find((x) => x.id === args.id)!; a.contents.push(String(args.content)); a.updated_at = Date.now(); return a.contents.length; }
      case "artifact_diff": { const a = arts.find((x) => x.id === args.id)!; const x = a.contents[Number(args.a) - 1].split("\n"), y = a.contents[Number(args.b) - 1].split("\n"); return [`--- v${args.a}`, `+++ v${args.b}`, "@@ mock @@", ...x.filter((l) => !y.includes(l)).map((l) => "-" + l), ...y.filter((l) => !x.includes(l)).map((l) => "+" + l)].join("\n"); }
      case "artifact_preview_url": { const a = arts.find((x) => x.id === args.id)!; const c = a.contents[Number(args.n) - 1]; return a.kind === "svg" ? "data:image/svg+xml;charset=utf-8," + encodeURIComponent(c) : "data:text/html;charset=utf-8," + encodeURIComponent(a.kind === "mermaid" ? "<pre>" + c + "</pre><p>(Mermaid renders in the real app)</p>" : c); }
      case "artifact_export": case "artifact_open_external": case "artifact_rename": case "pane_popout": return null;
      case "selftest_mode": return null;
      case "projects_list": return mockProjects;
      case "assistant_project": return mockAssistant;
      case "project_create": { const pr = { id: crypto.randomUUID(), ...(args.project as object), coordinator_backend: "claude", created_at: Date.now(), updated_at: Date.now() } as unknown as Project; mockProjects.push(pr); return pr; }
      case "project_update": return mockProjects[0];
      case "mcp_import_candidates": return [{ name: "blender", command: "/home/user/Apps/blender/uv", args: ["run", "blender-mcp"], env: {}, url: null, enabled: true }, { name: "cascadeur", command: null, args: [], env: {}, url: "http://127.0.0.1:8765/mcp", enabled: true }];
      case "decisions_open": return mockDecisions.filter((d) => !d.answer);
      case "decision_answer": { const d = mockDecisions.find((x) => x.id === args.id)!; d.answer = String(args.answer); fire("decision", { decision: d }); return null; }
      case "project_chat": return args.projectId === mockAssistant.id ? {
        coordinator: { ...mockThreads[0], project_id: mockAssistant.id, id: "as", kind: "coordinator", title: "Coordinator", status: "idle", number: 0 },
        reviewer: null, coordinator_running: true, reviewer_running: false, ...timeline(assistantItems()), decisions: [],
      } : args.projectId !== "p1" ? {
        coordinator: null, reviewer: null, coordinator_running: false, reviewer_running: false, ...timeline([]), decisions: [],
      } : {
        coordinator: { ...mockThreads[0], id: "c1", kind: "coordinator", title: "Coordinator", status: "idle", number: 0 },
        reviewer: { ...mockThreads[1], backend: "codex", account_id: "a3", id: "r1", kind: "reviewer", title: "Reviewer", status: "idle", number: 0 },
        coordinator_running: true, reviewer_running: false,
        ...timeline([
          ...chatItems(),
          ...mockItems.filter(i => i.thread_id === "c1"),
          { ...item("c5", "assistant", "ChatGPT", "Agree with the split. The docs worker should also cover the autosave timer."), thread_id: "r1" },
        ]),
        decisions: mockDecisions.filter(d => d.project_id === args.projectId && (!args.limit || !d.answer)),
      };
      case "chat_image_add": return crypto.randomUUID();
      case "project_chat_send":
      case "thread_send": {
        const thread_id = cmd === "project_chat_send" ? "c1" : String(args.id);
        const message = item(crypto.randomUUID(), "user", settings.user_name, String(args.text), { thread_id, data: { images: args.images,
          files: (args.files as { name: string; text: string }[] | undefined)?.map(f => ({ name: f.name, chars: f.text.length })),
          reply_to: args.replyTo && (reply => reply && { id: reply.id, from: reply.kind === "user" ? reply.label : "Coordinator", text: reply.text })([...chatItems(), ...mockItems].find(i => i.id === args.replyTo)) } });
        mockItems.push(message);
        fire("thread-event", { thread_id, kind: "item", item: message });
        return null;
      }
      case "seat_stop": case "seat_interrupt": return null;
      case "orchestration_dashboard": return mockDashboard(Date.now());
      case "project_delivery": return mockDelivery(mockPaused, Date.now());
      case "project_pause": mockPaused = true; return null;
      case "project_resume": mockPaused = false; return null;
      case "orchestration_stale": return [
        { id: "w10", number: 10, title: "Scoped permission profiles", stage: "unreviewed", reason: "Finished 40 h ago; it started before automatic handoffs were on", idle_ms: 144e6, branch: "codex/t10", pr_url: null, dependents: [] },
        { id: "w11", number: 11, title: "Research: queue design", stage: "finished", reason: "Read-only task finished 30 h ago; read-only tasks are not reviewed", idle_ms: 108e6, branch: null, pr_url: null, dependents: [5] },
      ];
      case "orchestration_archive": return { archived: args.ids, skipped: [] };
      case "orchestration_restore": return (args.ids as string[]).length;
      case "board_get": case "board_set_status": {
        if (cmd === "board_set_status") { const c = mockBoard.cards.find((x) => x.id === args.itemId); if (c) c.status = String(args.column); }
        return { ...mockBoard, fetched_at: Date.now() - 60000 };
      }
      case "github_issue": { const c = mockBoard.cards.find((x) => x.number === args.number)!; return { number: c.number, title: c.title, state: "OPEN", url: c.url, labels: c.labels, assignees: c.assignees, body: "Make the grip follow the haft for every race.\n\n- [ ] Dwarf\n- [ ] Elf", comments: [{ author: "Indenex", body: "Starting with dwarves.", created_at: new Date().toISOString() }], updated_at: null }; }
      case "github_issues": return mockBoard.cards.map((c) => ({ number: c.number, title: c.title, state: "OPEN", url: c.url, labels: c.labels, assignees: c.assignees, body: null, comments: [], updated_at: null }));
      case "github_issue_update": case "from_issue": case "open_claude_cloud": case "open_github": case "thread_release": return null;
      case "thread_pr_state": return null;
      case "repo_check": return "/home/user/Hearthwood · on main";
      case "thread_running": return mockThreads.some(t => t.id === args.id && ["working", "waiting_for_you"].includes(t.status));
      case "threads_list": return args.projectId === "p1" ? [{ ...mockThreads[0], id: "c1", kind: "coordinator", title: "Coordinator", status: "idle", number: 0, cloud: false }, ...mockThreads] : [];
      case "workers_list": return mockThreads.map((t) => ({ thread: t, project_name: "Hearthwood", account_name: accounts.find((a) => a.id === t.account_id)?.name ?? "", running: ["working", "waiting_for_you"].includes(t.status), review_of: ["t4", "t5"].includes(t.id) ? "t1" : t.id === "t8" ? "t6" : null }));
      case "thread_get": {
        const thread = mockThreads.find(t => t.id === args.id)!;
        const ids = Array.isArray(args.messageIds) ? args.messageIds : args.messageId ? [args.messageId] : null;
        return {
          decisions: mockDecisions.filter(d => !d.answer && d.thread_id === thread.id),
          thread, ...timeline(mockItems.filter(i => i.thread_id === thread.id)), ...(ids ? { items: mockItems.filter(i => i.thread_id === thread.id && i.kind === "assistant" && ids.includes(i.id)) } : {}), running: !thread.cloud,
          dirty: args.limit ? null : !thread.cloud, git_error: null,
          delivery: args.limit || thread.cloud ? null : { uncommitted: true, unpushed: 2, pushed: false, commits: 2 },
        };
      }
      case "thread_changes": return [{ path: "src/login.rs", status: "modified", added: 3, removed: 1, patch: "@@ -1,3 +1,5 @@\n fn login() {\n-    todo!()\n+    check_password()?;\n+    start_session()\n }" }, { path: "notes.md", status: "untracked", added: 1, removed: 0, patch: "new file notes.md\n+hi" }];
      case "thread_allow_site": throw new Error("No live website request in preview");
      case "thread_answer": { const it = mockItems.find((i) => i.id === args.itemId)!; it.status = args.allow ? (args.remember ? "approved_for_thread" : "approved") : "denied"; fire("thread-event", { thread_id: it.thread_id, kind: "item_updated", item: it }); return null; }
      case "files_list": return [{ name: "design.md", size: 2048, modified: Date.now(), kind: "markdown" }];
      case "file_read": return { kind: "markdown", content: "# Design\n\nThe plan.", truncated: false };
      case "thread_stop": case "thread_interrupt":
        if (!mockThreads.some(t => t.id === args.id && t.kind === "worker")) throw new Error("Use the project seat controls for this thread");
        return null;
      case "thread_cloud_recover": case "thread_resume": case "thread_mark_done": return null;
      case "ask_send": {
        let chat = chats.find((c) => c.id === args.chatId);
        if (!chat) {
          chat = { id: crypto.randomUUID(), association_generation: 0, project_id: null, kind: "ask", title: String(args.prompt).slice(0, 60), created_at: Date.now(), updated_at: Date.now() };
          chats.push(chat);
        }
        const ex = messages.filter((m) => m.chat_id === chat!.id && m.speaker === "user").length;
        addMsg({ chat_id: chat.id, speaker: "user", label: settings.user_name, text: String(args.prompt), images: args.images as string[] | undefined, exchange: ex });
        for (const id of args.accountIds as string[]) {
          const a = accounts.find((x) => x.id === id)!;
          let seat = seats.find((s) => s.chat_id === chat!.id && s.account_id === id && s.role === "ask");
          if (!seat) { seat = { id: crypto.randomUUID(), chat_id: chat.id, account_id: id, backend: a.kind, label: a.name, session_id: null, role: "ask" }; seats.push(seat); }
          stream(addMsg({ chat_id: chat.id, seat_id: seat.id, speaker: "seat", label: a.name, status: "running", exchange: ex }));
        }
        chat.updated_at = Date.now();
        return { chat_id: chat.id };
      }
      case "reply_stop": {
        const m = messages.find((x) => x.id === args.messageId)!;
        clearTimeout(timers.get(m.id));
        Object.assign(m, { status: "stopped", elapsed_ms: Date.now() - m.created_at });
        fire("chat-event", { kind: "finished", chat_id: m.chat_id, message_id: m.id });
        for (const [cid] of engines) engines.set(cid, false);
        return null;
      }
      case "reply_retry": {
        const m = messages.find((x) => x.id === args.messageId)!;
        Object.assign(m, { status: "running", text: "", error: null, created_at: Date.now() });
        stream(m);
        fire("chat-event", { kind: "changed", chat_id: m.chat_id });
        return null;
      }
      case "group_start": {
        const chat = chats.find((c) => c.id === args.chatId)!;
        for (const s of seats.filter((x) => x.chat_id === chat.id && x.role === "ask")) seats.push({ ...s, id: crypto.randomUUID(), role: "group", session_id: null });
        chat.kind = "group";
        addMsg({ chat_id: chat.id, speaker: "system", text: "Group chat started. Everyone now sees the whole conversation." });
        return null;
      }
      case "group_post": addMsg({ chat_id: String(args.chatId), speaker: "user", label: settings.user_name, text: String(args.text), images: args.images as string[] | undefined }); fire("chat-event", { kind: "changed", chat_id: args.chatId }); return null;
      case "group_run": runGroup(String(args.chatId), Number(args.rounds)); return null;
      case "group_stop": engines.set(String(args.chatId), false); for (const m of messages) if (m.chat_id === args.chatId && m.status === "running") { clearTimeout(timers.get(m.id)); m.status = "stopped"; fire("chat-event", { kind: "finished", chat_id: m.chat_id, message_id: m.id }); } engines.delete(String(args.chatId)); fire("group-state", { chat_id: args.chatId, running: false, round: 0, rounds: 0, speaker: null, error: null, trimmed: 0 }); return null;
      case "group_summarize": {
        const s = seats.find((x) => x.chat_id === args.chatId && x.account_id === args.accountId && x.role === "group")!;
        const m = addMsg({ chat_id: String(args.chatId), seat_id: s.id, speaker: "summary", label: s.label, status: "running" });
        fire("chat-event", { kind: "changed", chat_id: args.chatId });
        stream(m);
        return null;
      }
      default: throw new Error(`mock: unknown command ${cmd}`);
    }
  })();
  if (cmd === "project_chat" || cmd === "thread_get" || cmd === "chat_get") {
    const view = r as Record<string, unknown>;
    const rows = cmd === "chat_get" ? "messages" : "items";
    // Mock project rows are generated with a fresh timestamp on every call.
    const revision = JSON.stringify([cmd, args.id ?? args.projectId, args.limit, (view.chat as Chat | undefined)?.association_generation, view[rows]],
      (key, value) => cmd === "project_chat" && key === "created_at" ? undefined : value);
    const unchanged = args.known === revision;
    return { ...view, revision, unchanged, [rows]: unchanged ? [] : view[rows] } as T;
  }
  return r as T;
}
