// Projects, threads and workers, with live updates from running workers.
import { api, type Chat, onEvent, type Decision, type FileInfo, type Project, type ProjectChat, type Thread, type ThreadEvent, type ThreadView, type WorkerRow } from "./api.svelte";
import { ApprovalState } from "./approvalState";
import { Flash } from "./flash.svelte";

class ProjectStore {
  approvals = new ApprovalState();
  list = $state<Project[]>([]);
  threads = $state<Record<string, Thread[]>>({});
  groupChats = $state<Record<string, Chat[]>>({});
  /** Bumped when an image is shared or signed off, so the Visuals view reloads. */
  visualsTick = $state(0);
  /** Open parking-lot cards (parked + next) per project, for the sidebar. */
  parkedCount = $state<Record<string, number>>({});
  /** Bumped when a project's parking lot changes. */
  parkedTick = $state(0);

  async loadParked(projectId: string) {
    try {
      this.parkedCount[projectId] = (await api.parkedList(projectId)).filter((p) => p.status === "parked" || p.status === "next").length;
    } catch {}
  }

  async loadGroupChats(projectId: string) {
    try {
      this.groupChats[projectId] = await api.projectGroupChats(projectId);
    } catch {}
  }
  workers = $state<WorkerRow[]>([]);
  /** The open thread. */
  view = $state<ThreadView | null>(null);
  /** Streaming text of the open thread's current reply. */
  live = $state("");
  files = $state<Record<string, FileInfo[]>>({});
  /** File shown in the right pane. */
  openFile = $state<{ projectId: string; name: string } | null>(null);
  #err = new Flash();
  /** The last error; clears itself after a few seconds. */
  get error(): string | null {
    return this.#err.text;
  }
  set error(v: string | null) {
    this.#err.set(v);
  }
  /** The open project chat (coordinator + reviewer). */
  chat = $state<ProjectChat | null>(null);
  chatProject = $state<string | null>(null);
  /** Streaming text per seat thread. */
  chatLive = $state<Record<string, string>>({});
  openDecisions = $state<Decision[]>([]);
  private started = false;
  private chatTimer: number | null = null;
  private refreshTimer: number | null = null;

  async init() {
    if (this.started) return;
    this.started = true;
    await onEvent<ThreadEvent>("thread-event", (e) => this.onEvent(e));
    await onEvent<unknown>("projects-changed", () => void this.load());
    await onEvent<unknown>("settings-changed", async () => {
      const { app } = await import("./state.svelte");
      void app.load();
    });
    await onEvent<{ project_id: string }>("parked-changed", (p) => {
      this.parkedTick++;
      if (p?.project_id) void this.loadParked(p.project_id);
    });
    await onEvent<unknown>("visual", () => {
      this.visualsTick++;
    });
    await onEvent<{ decision: Decision }>("decision", () => {
      void this.loadDecisions();
      this.scheduleChat();
    });
    await this.load();
    await this.loadDecisions();
  }

  async load() {
    try {
      this.list = await api.projectsList();
      for (const p of this.list) void this.loadParked(p.id);
      await this.loadWorkers();
    } catch (e) {
      this.error = String(e);
    }
  }

  async loadWorkers() {
    this.workers = await api.workersList();
    const by: Record<string, Thread[]> = {};
    for (const w of this.workers) (by[w.thread.project_id] ??= []).push(w.thread);
    this.threads = by;
  }

  async loadDecisions() {
    try {
      this.openDecisions = await api.decisionsOpen();
    } catch {}
  }

  async openChat(projectId: string | null) {
    this.chatProject = projectId;
    this.chatLive = {};
    if (!projectId) {
      this.chat = null;
      return;
    }
    const chat = await api.projectChat(projectId);
    if (this.chatProject === projectId) this.replaceChat(chat);
  }

  private replaceChat(chat: ProjectChat) {
    this.approvals.reconcile(chat.items);
    this.chat = chat;
    if (this.view) this.approvals.reconcile(this.view.items);
  }

  private scheduleChat() {
    if (!this.chatProject || this.chatTimer !== null) return;
    this.chatTimer = window.setTimeout(async () => {
      this.chatTimer = null;
      if (!this.chatProject) return;
      const id = this.chatProject;
      const c = await api.projectChat(id);
      if (this.chatProject === id) this.replaceChat(c);
    }, 150);
  }

  async loadFiles(projectId: string) {
    this.files[projectId] = await api.filesList(projectId);
  }

  async openThread(id: string | null) {
    this.live = "";
    const view = id ? await api.threadGet(id) : null;
    if (view) this.approvals.reconcile(view.items);
    this.view = view;
    if (this.chat) this.approvals.reconcile(this.chat.items);
  }

  private onEvent(e: ThreadEvent) {
    if (e.kind === "item_updated") {
      this.approvals.reconcile([e.item]);
      // Patch mounted timelines immediately, before the debounced chat fetch.
      for (const items of [this.chat?.items, this.view?.items]) {
        if (!items) continue;
        const index = items.findIndex(i => i.id === e.item.id && i.thread_id === e.thread_id);
        if (index >= 0) items[index] = e.item;
      }
    }
    // Workers pane and sidebar: refresh soon, at most a few times a second.
    if (e.kind === "status" || e.kind === "activity") this.scheduleRefresh();
    // Project chat seats.
    const c = this.chat;
    if (c && (c.coordinator?.id === e.thread_id || c.reviewer?.id === e.thread_id)) {
      if (e.kind === "delta") this.chatLive[e.thread_id] = (this.chatLive[e.thread_id] ?? "") + e.text;
      else if (e.kind === "item" || e.kind === "item_updated" || e.kind === "status") {
        if (e.kind === "item" && e.item.kind === "assistant") this.chatLive[e.thread_id] = "";
        if (e.kind === "status" && !["working", "starting"].includes(e.status)) this.chatLive[e.thread_id] = "";
        this.scheduleChat();
      }
    }
    const v = this.view;
    if (!v || v.thread.id !== e.thread_id) return;
    switch (e.kind) {
      case "item":
        v.items.push(e.item);
        if (e.item.kind === "assistant") this.live = "";
        break;
      case "status":
        v.thread.status = e.status;
        v.thread.error = e.error ?? null;
        if (!["working", "starting", "waiting_for_you"].includes(e.status)) this.live = "";
        // Recover missed expiry events without replacing newer streamed items.
        void api.threadGet(v.thread.id).then((nv) => {
          this.approvals.reconcile(nv.items);
          if (this.chat) this.approvals.reconcile(this.chat.items);
          if (this.view?.thread.id === nv.thread.id) {
            this.approvals.reconcile(this.view.items);
            this.view.running = nv.running;
            this.view.delivery_paused = nv.delivery_paused;
            this.view.dirty = nv.dirty;
            this.view.thread = nv.thread;
          }
        });
        break;
      case "delta":
        this.live += e.text;
        break;
      case "activity":
        v.thread.last_activity = e.text;
        break;
      case "plan":
        v.thread.plan = e.plan;
        break;
    }
  }

  private scheduleRefresh() {
    if (this.refreshTimer !== null) return;
    this.refreshTimer = window.setTimeout(() => {
      this.refreshTimer = null;
      void this.loadWorkers();
    }, 300);
  }

  async run<T>(f: () => Promise<T>): Promise<T | undefined> {
    this.error = null;
    try {
      return await f();
    } catch (e) {
      this.error = String(e);
      return undefined;
    }
  }
}

export const projects = new ProjectStore();

export const statusInfo: Record<string, { label: string; dot: string }> = {
  queued: { label: "Queued", dot: "unknown" },
  starting: { label: "Starting", dot: "unknown" },
  working: { label: "Working", dot: "work" },
  waiting_for_you: { label: "Waiting for you", dot: "warn" },
  idle: { label: "Idle", dot: "ok" },
  done: { label: "Done", dot: "done" },
  failed: { label: "Failed", dot: "bad" },
  stopped: { label: "Stopped", dot: "unknown" },
  usage_limit: { label: "Usage limit", dot: "warn" },
};

export const profileLabel: Record<string, string> = {
  read_only: "Read only",
  edit_in_worktree: "Edit in worktree",
  edit_and_push: "Edit and push",
};

export function elapsed(from: number | null, now: number): string {
  if (!from) return "";
  const s = Math.max(0, Math.floor((now - from) / 1000));
  if (s < 60) return `${s}s`;
  if (s < 3600) return `${Math.floor(s / 60)}m`;
  return `${Math.floor(s / 3600)}h ${Math.floor((s % 3600) / 60)}m`;
}
