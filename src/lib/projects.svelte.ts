// Projects, threads and workers, with live updates from running workers.
import { api, onEvent, type FileInfo, type Project, type Thread, type ThreadEvent, type ThreadView, type WorkerRow } from "./api";

class ProjectStore {
  list = $state<Project[]>([]);
  threads = $state<Record<string, Thread[]>>({});
  workers = $state<WorkerRow[]>([]);
  /** The open thread. */
  view = $state<ThreadView | null>(null);
  /** Streaming text of the open thread's current reply. */
  live = $state("");
  files = $state<Record<string, FileInfo[]>>({});
  /** File shown in the right pane. */
  openFile = $state<{ projectId: string; name: string } | null>(null);
  error = $state<string | null>(null);
  private started = false;
  private refreshTimer: number | null = null;

  async init() {
    if (this.started) return;
    this.started = true;
    await onEvent<ThreadEvent>("thread-event", (e) => this.onEvent(e));
    await this.load();
  }

  async load() {
    try {
      this.list = await api.projectsList();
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

  async loadFiles(projectId: string) {
    this.files[projectId] = await api.filesList(projectId);
  }

  async openThread(id: string | null) {
    this.live = "";
    this.view = id ? await api.threadGet(id) : null;
  }

  private onEvent(e: ThreadEvent) {
    // Workers pane and sidebar: refresh soon, at most a few times a second.
    if (e.kind === "status" || e.kind === "activity") this.scheduleRefresh();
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
