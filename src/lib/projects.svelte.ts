// Projects, threads and workers, with live updates from running workers.
import { untrack } from "svelte";
import { api, type Chat, onEvent, type Decision, type FileInfo, type Project, type ProjectChat, type Thread, type ThreadEvent, type ThreadView, type WorkerRow } from "./api.svelte";
import { Flash } from "./flash.svelte";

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

  private chatVisit = 0;
  private chatRequest = 0;

  async openChat(projectId: string | null) {
    if (untrack(() => this.chatProject) !== projectId) {
      this.chatVisit++;
      this.chat = null;
      this.chatLive = {};
    }
    this.chatProject = projectId;
    if (projectId) await this.refreshChat(projectId);
  }

  private async refreshChat(id: string) {
    const request = ++this.chatRequest;
    try {
      const next = await api.projectChat(id);
      if (request === this.chatRequest && this.chatProject === id) this.chat = next;
    } catch (e) {
      if (request === this.chatRequest && this.chatProject === id && !this.error) this.error = String(e);
    }
  }

  // First use can create seats that the current view doesn't know to watch.
  // Refresh their receipts even when only part of the send was accepted.
  async sendChat(id: string, send: () => Promise<void>) {
    const visit = this.chatVisit;
    this.error = null;
    try {
      await send();
      return true;
    } catch (e) {
      if (visit === this.chatVisit && this.chatProject === id) this.error = String(e);
      return false;
    } finally {
      if (visit === this.chatVisit && this.chatProject === id) void this.refreshChat(id);
    }
  }

  private scheduleChat() {
    if (!this.chatProject || this.chatTimer !== null) return;
    this.chatTimer = window.setTimeout(() => {
      this.chatTimer = null;
      if (this.chatProject) void this.refreshChat(this.chatProject);
    }, 150);
  }

  async loadFiles(projectId: string) {
    this.files[projectId] = await api.filesList(projectId);
  }

  private threadRequest = 0;
  async openThread(id: string | null) {
    this.live = "";
    const request = ++this.threadRequest;
    const next = id ? await api.threadGet(id) : null;
    if (request === this.threadRequest) this.view = next;
  }

  private onEvent(e: ThreadEvent) {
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
        // Running state may have changed (process ended): reload the header data.
        void api.threadGet(v.thread.id).then((nv) => {
          if (this.view?.thread.id === nv.thread.id) {
            this.view.running = nv.running;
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
