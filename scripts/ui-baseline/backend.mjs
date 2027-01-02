// Stands in for the Rust side of one app window. It keeps every call it was asked to make, answers from
// generated data with the paging and revision rules of chat_view and thread_view (src-tauri/src/projects),
// and can hold any answer back until a scenario releases it, so races are arranged and never waited for.
import { isDeepStrictEqual } from "node:util";
import { acts, classify } from "./commands.mjs";

/** Stands for the random id that the page gives each message, so that everything else can be named beforehand. */
export const SEND_ID = "a fresh id";
/** A call as [command, arguments], comparable with one that a scenario expects. */
export const plain = ({ cmd, args }) => [cmd, /^[0-9a-f]{32}$/.test(args?.sendId) ? { ...args, sendId: SEND_ID } : args];

const HELD = ["starting", "working", "waiting_for_you"];

export class Backend {
  calls = [];
  /** What a scenario did on purpose: [command, arguments], written down by the scenario and never copied from
   *  what the page sent. Each covers one call. */
  asked = [];
  failures = [];
  inFlight = 0;
  #holds = [];
  #idle = [];
  #revisions = new Map();
  #sent = 0;
  #images = 0;
  /** Set by the transport: (event name, payload) => Promise. */
  deliver = async () => {};

  constructor(data) { this.data = data; }

  // ---- what the page asked for ---------------------------------------------------------------

  async call(cmd, args = {}) {
    const entry = { cmd, args, class: classify(cmd), bytes: 0 };
    this.calls.push(entry);
    this.inFlight++;
    try {
      const hold = this.#holds.find(h => h.match(cmd, args));
      // The answer describes the moment of the read, as SQLite's does, however late it arrives.
      const answer = structuredClone(this.#answer(cmd, args));
      if (hold) await hold.wait(cmd, args);
      entry.bytes = Buffer.byteLength(JSON.stringify(answer ?? null));
      return { ok: answer ?? null };
    } catch (e) {
      entry.error = String(e.message ?? e);
      if (!e.expected) this.failures.push(`${cmd}: ${entry.error}`);
      return { error: entry.error };
    } finally {
      this.inFlight--;
      this.#wake();
    }
  }

  get held() { return this.#holds.reduce((n, h) => n + h.waiting.length, 0); }
  #wake() { if (this.inFlight <= this.held) for (const wake of this.#idle.splice(0)) wake(); }

  /** Resolves when every call that isn't held back has been answered. */
  async settled() {
    while (this.inFlight > this.held) await new Promise(done => this.#idle.push(done));
  }

  /** Hold back answers to matching calls. `reached(n)` resolves once n of them are waiting. */
  hold(match) {
    const waiting = [];
    let arrivals = [];
    const hold = {
      match, waiting,
      wait: (cmd, args) => new Promise(done => {
        waiting.push({ cmd, args, done });
        arrivals = arrivals.filter(a => waiting.length < a.n || a.done());
        this.#wake();
      }),
      reached: n => waiting.length >= n ? Promise.resolve() : new Promise(done => arrivals.push({ n, done })),
      release: (which = () => true) => {
        for (const w of waiting.filter(which)) {
          waiting.splice(waiting.indexOf(w), 1);
          w.done();
        }
      },
      end: () => {
        this.#holds = this.#holds.filter(h => h !== hold);
        hold.release();
      },
    };
    this.#holds.push(hold);
    return hold;
  }

  mark() { return this.calls.length; }
  since(mark) { return this.calls.slice(mark).filter(c => c.class !== "plumbing"); }
  actsSince(mark = 0) { return this.calls.slice(mark).filter(c => acts(c.cmd)); }
  /** Everything that acted without a scenario having asked for exactly that. */
  unasked(mark = 0) {
    const asked = [...this.asked];
    return this.actsSince(mark).filter(c => {
      const n = asked.findIndex(a => isDeepStrictEqual(a, plain(c)));
      if (n >= 0) asked.splice(n, 1);
      return n < 0;
    });
  }
  /** { command: times } for the calls after a mark. */
  counts(mark) {
    const out = {};
    for (const c of this.since(mark)) out[c.cmd] = (out[c.cmd] ?? 0) + 1;
    return Object.fromEntries(Object.entries(out).sort(([a], [b]) => a < b ? -1 : 1));
  }

  // ---- what happens on the other side --------------------------------------------------------

  thread(id) {
    const t = this.data.threads.find(t => t.id === id);
    if (!t) throw Object.assign(new Error("no thread with id " + id), { expected: true });
    return t;
  }
  #touch(id) { this.#revisions.set(id, (this.#revisions.get(id) ?? 0) + 1); }
  #event(id, e) {
    const t = this.thread(id);
    return this.deliver("thread-event", structuredClone({ generation: t.generation, project_id: t.project_id, account_id: t.account_id, thread_kind: t.kind, thread_id: id, ...e }));
  }
  delta(id, message_id, text) { return this.#event(id, { kind: "delta", turn_id: "turn-" + message_id, message_id, text }); }
  /** Rust saves first and sends the event after; so does this. */
  async item(id, item) {
    const row = { thread_id: id, label: "Test Claude", data: null, status: null, ref: null, created_at: this.data.now, ...item };
    this.data.items[id].push(row);
    this.#touch(id);
    await this.#event(id, { kind: "item", item: row });
  }
  async status(id, status, turn_id) {
    this.thread(id).status = status;
    await this.#event(id, { kind: "status", status, ...(turn_id ? { turn_id } : {}) });
  }

  // ---- answers -------------------------------------------------------------------------------

  #running = t => HELD.includes(t.status) || t.kind === "coordinator";

  #page(id, limit) {
    const all = this.data.items[id] ?? [];
    if (limit == null) return [all, false];
    const start = Math.max(0, all.length - limit);
    return [all.filter((i, n) => n >= start || (i.kind === "approval" && i.status === "open")), start > 0];
  }

  #projectChat({ projectId, limit, known }) {
    const [c, r] = ["-c", "-r"].map(s => this.thread(projectId + s));
    const revision = JSON.stringify([projectId, [c, r].map(t => [t.id, this.#revisions.get(t.id) ?? 0]), limit ?? null]);
    const unchanged = known === revision;
    const pages = unchanged ? [] : [c, r].map(t => this.#page(t.id, limit));
    let items = pages.flatMap(([rows]) => rows).sort((a, b) => a.created_at - b.created_at);
    let has_older = pages.some(([, more]) => more);
    if (limit != null) {
      const skip = Math.max(0, items.length - limit);
      has_older ||= skip > 0;
      items = items.filter((i, n) => n >= skip || (i.kind === "approval" && i.status === "open"));
    }
    return { revision, unchanged, has_older, items, coordinator: c, reviewer: r, coordinator_running: this.#running(c), reviewer_running: this.#running(r),
      decisions: this.data.decisions.filter(d => d.project_id === projectId && (limit == null || !d.answer)) };
  }

  #threadGet({ id, limit, known, messageId, messageIds }) {
    const thread = this.thread(id);
    const ids = messageIds ?? (messageId ? [messageId] : null);
    const revision = JSON.stringify([id, thread.session_id, limit ?? null, this.#revisions.get(id) ?? 0]);
    const unchanged = !ids && known === revision;
    const [items, has_older] = ids ? [this.data.items[id].filter(i => i.kind === "assistant" && ids.includes(i.id)), false]
      : unchanged || limit === 0 ? [[], false] : this.#page(id, limit);
    const metadata = !limit;
    const delivery = metadata && !thread.cloud && thread.kind === "worker" ? { uncommitted: false, unpushed: 0, pushed: true, commits: 1 } : null;
    return { revision, unchanged, items, has_older, thread, running: this.#running(thread), delivery, dirty: delivery && false, git_error: null,
      decisions: limit === 0 ? [] : this.data.decisions.filter(d => d.thread_id === id && !d.answer) };
  }

  #answer(cmd, args) {
    const d = this.data;
    const project = args.projectId;
    switch (cmd) {
      case "app_info": return { version: "0.0.0-test", data_dir: "/tmp/generated", config_dir: "/tmp/generated" };
      case "settings_get": return d.settings;
      case "accounts_list": return d.accounts;
      case "setup_status": return { clis: ["claude", "codex"].map(kind => ({ kind, path: "/tmp/generated/" + kind, version: "test", error: null, fix: null })),
        accounts: d.accounts.map(a => ({ id: a.id, signed_in: true, detail: "Generated account", email: null, expires_at: null, error: null, fix: null })) };
      case "account_limits": return [];
      case "chats_recent": return d.chats.filter(c => !c.project_id);
      case "chat_info": return this.#chat(args.id);
      case "chat_get": return { revision: "1", unchanged: args.known === "1", has_older: false, has_newer: false, running_after: null, latest_summary: null, has_answer: false,
        chat: this.#chat(args.id), seats: [], messages: [], running_group: false };
      case "selftest_mode": case "thread_pr_state": case "clipboard_image": return null;
      case "projects_list": return d.projects;
      case "project_get": return d.projects.find(p => p.id === args.id);
      case "project_chat": return this.#projectChat(args);
      case "design_plan": return { auto: false, problem: null, board: null, columns: [], lanes: { planned: null, progress: null, testing: null, done: null }, cards: [], docs: [], parts: [], log: [], fetched_at: d.now };
      case "design_plan_recent": return { since: d.now, until: d.now, items: [], problem: null };
      case "design_get": return { enabled: false };
      case "project_group_chats": return d.chats.filter(c => c.project_id === project);
      case "decisions_open": return d.decisions.filter(x => !x.answer);
      case "threads_list": return d.threads.filter(t => t.project_id === project && t.kind === "worker");
      case "thread_get": return this.#threadGet(args);
      case "thread_running": return this.#running(this.thread(args.id));
      case "thread_changes": return [];
      case "thread_instructions": return { instructions: "Generated rules", task: "Generated task", cloud: false };
      case "workers_list": return d.threads.filter(t => t.kind === "worker").map(t => ({ thread: t, project_name: d.projects.find(p => p.id === t.project_id).name,
        account_name: d.accounts.find(a => a.id === t.account_id).name, running: this.#running(t), archived: false, review_of: null }));
      case "artifacts_list": case "files_list": case "parked_list": case "github_issues": case "github_boards": case "mcp_import_candidates":
      case "runners_overview": case "backup_list": case "knowledge_list": case "knowledge_search": case "orchestration_stale": return [];
      case "visuals_list": return d.visuals.filter(v => v.project_id === project && (!args.threadId || v.thread_id === args.threadId));
      case "visual_get": return d.visuals.find(v => v.id === args.id);
      case "knowledge_overview": return { counts: [], recent: [], docs: [] };
      case "index_list": return { items: [], categories: [], tags: [], unindexed: 0 };
      case "backup_status": return { state: { last_at: null, last_commit: null, last_error: null, skipped: [], files: 0, bytes: 0, restored_from: null }, running: false, repo: "", hours: 24, media: false, sync: false, device: "test", device_name: "" };
      case "update_status": return { current: "0.0.0-test", supported: false, auto: false, available: null, ready: null, checked_at: null, error: null, installing: false };
      case "voice_status": return { ready: false, downloading: false, progress: 0, error: null, model_bytes: 0, loaded: false };
      case "remote_status": return { enabled: false, port: 1, listening: false, error: null, tailscale: { installed: false, running: false, state: "", dns_name: null, served: false },
        serve_command: "", url: null, devices: [], public_host: "", cloudflared: { installed: false, running: false } };
      case "worktrees_found": return { phase: "", done: 0, total: 0, rows: [], unknown: 0, removed: 0, freed: 0, error: null };
      case "runners_rule": return { rule: "", path: "" };
      case "orchestration_holds": return { total: 0, holds: [], next: null };
      case "orchestration_get": return { policy: {}, models: [], usage: [], agents: [] };
      case "orchestration_preview": return { status: "blocked", provider: args.input?.provider ?? null, model: null, effort: null, speed: null, reason: "Generated answer" };
      case "optimization_snapshot": return { generated_at: d.now, measured_from: null, projects: [], devices: [], accounts: [],
        computer: { supported: false, cpu_used_pct: null, memory_used_pct: null, memory_total_bytes: null, slots_used: 0, slots: 4, slot_use: null, idle_while_ready_ms: 0, builds: 0, builds_waiting: 0 } };
      case "orchestration_dashboard": return this.#dashboard(project);
      case "project_delivery": return { enabled: true, paused: null, deliverables: [] };
      case "board_get": return { owner: "example-owner", number: 1, title: "Generated board", url: "https://github.com/example-owner", project_id: "x", status_field_id: "f",
        columns: [{ id: "1", name: "Todo" }, { id: "2", name: "Done" }], cards: [], fetched_at: d.now };
      // Actions the scenarios take on purpose. Anything else that acts is refused and stays on the record.
      case "project_chat_send":
        this.thread(project + "-c");
        // The page may be gone by the time it would hear of it.
        this.item(project + "-c", { id: `sent-${++this.#sent}`, kind: "user", label: "Tester", text: args.text }).catch(() => {});
        return null;
      case "thread_send":
        this.thread(args.id);
        this.item(args.id, { id: `sent-${++this.#sent}`, kind: "user", label: "Tester", text: args.text }).catch(() => {});
        return null;
      case "chat_image_add": return `image-${++this.#images}`;
      case "thread_answer": {
        const row = d.items[args.id].find(i => i.id === args.itemId);
        row.status = args.allow ? "approved" : "denied";
        this.#touch(args.id);
        this.#event(args.id, { kind: "item_updated", item: row }).catch(() => {});
        return null;
      }
    }
    if (cmd.startsWith("plugin:")) return null;
    throw new Error("The test backend has no answer for this command");
  }

  #chat(id) {
    const chat = this.data.chats.find(c => c.id === id);
    if (!chat) throw Object.assign(new Error("no chat with id " + id), { expected: true });
    return chat;
  }

  #dashboard(id) {
    const tasks = this.data.threads.filter(t => t.project_id === id && t.kind === "worker").map(t => ({
      id: t.id, number: t.number, title: t.title, status: t.status, backend: t.backend, model: null, cloud: false, task_kind: null, priority: null,
      stage: { queued: "ready", working: "running", waiting_for_you: "needs_you", idle: "unreviewed", usage_limit: "limited" }[t.status] ?? t.status,
      review_of: null, dependencies: [], blocked_by: [], reviewers: [], queue_phase: null, attempts: 0, started_at: t.started_at, updated_at: t.updated_at,
      last_activity: t.last_activity, error: null, branch: t.branch, pr_url: null, latest_review: null, reviews_passed: 0, reviews_failed: 0,
      ready_since: null, archived: false, untracked: null,
    }));
    const stages = {};
    for (const t of tasks) stages[t.stage] = (stages[t.stage] ?? 0) + 1;
    return { project_id: id, generated_at: this.data.now, auto_approve: "all", tasks, edges: [], seats: [], actions: [],
      summary: { total: tasks.length, stages, running: stages.running ?? 0, local_running_all: 0, max_workers: 4, free_slots: 4, idle_ready: 0, oldest_ready_ms: null,
        reviews_passed: 0, reviews_failed: 0, awaiting_correction: 0, retries: 0, archived: 0 } };
  }
}
