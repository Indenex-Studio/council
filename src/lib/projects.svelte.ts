// Projects, threads and workers, with live updates from running workers.
import { api, type Chat, type Item, onEvent, type Decision, type FileInfo, type Project, type ProjectChat, type Thread, type ThreadEvent, type ThreadView, type WorkerRow } from "./api.svelte";
import { Flash } from "./flash.svelte";

/** Only inspected cards can offer a positive decision. */
export function canApprove(item: Item): boolean {
  if (item.status !== "open" || item.data?.live !== true || item.data.tool !== item.label) return false;
  if (item.label === "permissions") return false;
  if (item.label === "fileChange") return item.data.fileChange?.verified === true && item.data.fileChange?.managed === true;
  const input = item.data.input;
  if (item.label === "commandExecution") return typeof input?.command === "string" && !!input.command.trim();
  return input != null;
}

class ProjectStore {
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
  private connected = true;
  private threadId: string | null = null;
  private threadVersion = 0;
  private chatVersion = 0;
  private chatTimer: number | null = null;
  private refreshTimer: number | null = null;

  async init() {
    if (this.started) return;
    this.started = true;
    await onEvent<ThreadEvent>("thread-event", (e) => this.onEvent(e));
    await onEvent<boolean>("remote-stream", (connected) => {
      this.connected = connected;
      ++this.threadVersion;
      ++this.chatVersion;
      if (connected) {
        if (this.threadId) void this.openThread(this.threadId);
        if (this.chatProject) void this.openChat(this.chatProject);
      } else {
        // No retirement events can arrive until the stream reconnects.
        for (const view of [this.view, this.chat]) {
          if (view) view.items = view.items.filter((i) => i.kind !== "approval");
        }
      }
    });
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
    this.chat = null;
    const version = ++this.chatVersion;
    if (projectId && this.connected) {
      const chat = await api.projectChat(projectId);
      if (version === this.chatVersion) this.chat = chat;
    }
  }

  private scheduleChat() {
    if (!this.chatProject || this.chatTimer !== null) return;
    this.chatTimer = window.setTimeout(async () => {
      this.chatTimer = null;
      if (!this.chatProject || !this.connected) return;
      const id = this.chatProject;
      const version = ++this.chatVersion;
      const c = await api.projectChat(id).catch(() => null);
      if (version === this.chatVersion) this.chat = c;
    }, 150);
  }

  async loadFiles(projectId: string) {
    this.files[projectId] = await api.filesList(projectId);
  }

  async openThread(id: string | null) {
    this.live = "";
    this.threadId = id;
    this.view = null;
    const version = ++this.threadVersion;
    if (id && this.connected) {
      const view = await api.threadGet(id);
      if (version === this.threadVersion) this.view = view;
    }
  }

  private onEvent(e: ThreadEvent) {
    // Broadcast cards are invalidations only. Drop the old decision immediately,
    // including when a thread or chat was still loading. An older response must
    // never restore a card that a more recent event retired.
    if (e.kind === "approval_retired" || e.kind === "status" ||
        ((e.kind === "item" || e.kind === "item_updated") && e.item.kind === "approval")) {
      const id = e.thread_id;
      const card = e.kind === "approval_retired" ? e.item_id : e.kind === "status" ? null : e.item.id;
      // On status transitions hide open decisions until a live read confirms them.
      const keep = (i: Item) => i.thread_id !== id || i.kind !== "approval" ||
        (card === null ? i.status !== "open" : i.id !== card);
      if (this.connected && this.threadId === id) {
        const version = ++this.threadVersion;
        if (this.view) this.view.items = this.view.items.filter(keep);
        void api.threadGet(id).then((fresh) => {
          if (version !== this.threadVersion || fresh.thread.id !== id) return;
          if (!this.view) this.view = fresh;
          else {
            if (e.kind === "status") {
              this.view.running = fresh.running;
              this.view.dirty = fresh.dirty;
              this.view.thread = fresh.thread;
            }
            const other = this.view.items.filter((i) => i.kind !== "approval");
            this.view.items = [...other, ...fresh.items.filter((i) => i.kind === "approval" && i.thread_id === id)]
              .sort((a, b) => a.created_at - b.created_at);
          }
        }).catch(() => { this.error = "Could not refresh permission requests."; });
      }
      if (this.chatProject && (!this.chat || this.chat.coordinator?.id === id || this.chat.reviewer?.id === id)) {
        ++this.chatVersion;
        if (this.chat) this.chat.items = this.chat.items.filter(keep);
        this.scheduleChat();
      }
      if (e.kind !== "status") return;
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
      case "item_updated": {
        const i = v.items.findIndex((x) => x.id === e.item.id);
        if (i >= 0) v.items[i] = e.item;
        break;
      }
      case "status":
        v.thread.status = e.status;
        v.thread.error = e.error ?? null;
        if (!["working", "starting", "waiting_for_you"].includes(e.status)) this.live = "";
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
